//! Type resolution and coercion for the Cranelift codegen backend.
//!
//! Contains `turbo_ty_to_cl_type`, `coerce_value`, and `resolve_cl_type*`
//! helpers that translate Turbo-level types into Cranelift IR types and
//! insert narrowing/widening instructions when types need coercion.

use cranelift::prelude::*;
use cranelift_module::Module;
use std::collections::HashMap;
use turbo_ast::*;

use crate::layout::{LayoutError, LayoutId, PrimitiveArraySlot, SlotOwnership, TypeKnowledge};
use crate::turbo_types::*;
use crate::Ctx;

/// Only tags that cannot conceal erased generic storage enter this first slice.
/// `Int` is also the generic erasure tag, so leave it on the existing path.
pub(crate) fn primitive_array_slot(
    ty: &TurboTy,
    span: &Span,
) -> Result<Option<PrimitiveArraySlot>, CodegenError> {
    let knowledge = if matches!(ty, TurboTy::Int) {
        TypeKnowledge::Erased
    } else {
        TypeKnowledge::Concrete
    };
    if knowledge == TypeKnowledge::Erased {
        return Ok(None);
    }
    match PrimitiveArraySlot::new(ty.clone(), span.clone(), knowledge) {
        Ok(slot) => Ok(Some(slot)),
        Err(LayoutError::NonPrimitive) => Ok(None),
        Err(error) => Err(CodegenError {
            code: ErrorCode::E0400,
            message: format!(
                "invalid native array layout at bytes {}..{}: {error:?}",
                span.start, span.end
            ),
        }),
    }
}

pub(crate) fn primitive_array_element_address(
    builder: &mut FunctionBuilder<'_>,
    array: Value,
    index: Value,
    slot: &PrimitiveArraySlot,
) -> Result<Value, CodegenError> {
    let layout = slot.layout();
    debug_assert_eq!(layout.id(), LayoutId::NativeArraySlotsV1);
    let base_offset = layout.element_offset(0).map_err(|error| CodegenError {
        code: ErrorCode::E0400,
        message: format!(
            "invalid array element address at bytes {}..{}: {error:?}",
            slot.span().start,
            slot.span().end
        ),
    })?;
    let base = builder.ins().iadd_imm(array, base_offset);
    let offset = builder
        .ins()
        .ishl_imm(index, layout.stride().trailing_zeros() as i64);
    Ok(builder.ins().iadd(base, offset))
}

pub(crate) fn load_primitive_array_slot<M: Module>(
    cx: &mut Ctx<'_, M>,
    array: Value,
    index: Value,
    slot: &PrimitiveArraySlot,
) -> Result<(Value, TurboTy), CodegenError> {
    let pointer = primitive_array_element_address(&mut cx.builder, array, index, slot)?;
    let raw = cx
        .builder
        .ins()
        .load(types::I64, MemFlags::trusted(), pointer, 0);
    match slot.ownership() {
        SlotOwnership::ScalarCopy => Ok(crate::expr::slot_to_typed_value(cx, raw, slot.ty())),
    }
}

pub(crate) fn encode_primitive_array_slot<M: Module>(
    cx: &mut Ctx<'_, M>,
    value: Value,
    slot: &PrimitiveArraySlot,
) -> Value {
    match slot.ownership() {
        SlotOwnership::ScalarCopy => value_to_i64_slot(cx, value, slot.ty()),
    }
}

// ── TurboTy → Cranelift type conversion ───────────────────────────

/// Convert a TurboTy to a Cranelift types::Type
pub(crate) fn turbo_ty_to_cl_type(tty: &TurboTy, ptr_type: types::Type) -> types::Type {
    match tty {
        TurboTy::I8 | TurboTy::U8 => types::I8,
        TurboTy::I16 | TurboTy::U16 => types::I16,
        TurboTy::Int | TurboTy::U32 | TurboTy::U64 => types::I64,
        TurboTy::Float => types::F64,
        TurboTy::Bool => types::I8,
        TurboTy::Str => ptr_type,
        TurboTy::Unit => types::I64,   // should not happen, but fallback
        TurboTy::Fn(_, _) => ptr_type, // function pointers are pointers
        TurboTy::Array(_) | TurboTy::Buffer | TurboTy::View | TurboTy::MutView => ptr_type,
        TurboTy::Struct(_) => ptr_type,
        TurboTy::Enum(_) => types::I64, // both unit (tag) and data (ptr) enums fit in I64
        TurboTy::Result(_, _) => ptr_type,
        TurboTy::Optional(_) => ptr_type,
        TurboTy::Future(_) => ptr_type,     // thread handle pointer
        TurboTy::HashMap(_, _) => ptr_type, // opaque map handle pointer
    }
}

/// Coerce a value from one TurboTy to another, inserting narrowing or widening
/// instructions as needed. Returns the coerced value and the target type.
pub(crate) fn coerce_value<M: Module>(
    cx: &mut Ctx<'_, M>,
    val: Value,
    from: &TurboTy,
    to: &TurboTy,
) -> (Value, TurboTy) {
    if from == to {
        return (val, from.clone());
    }
    match (from, to) {
        (from_ty, TurboTy::Optional(inner)) if from_ty == inner.as_ref() => {
            let slot = value_to_i64_slot(cx, val, inner);
            let fid = cx.rt_fns["rt_option_some"];
            let fref = cx.module.declare_func_in_func(fid, cx.builder.func);
            let call = cx.builder.ins().call(fref, &[slot]);
            (
                cx.builder.inst_results(call)[0],
                TurboTy::Optional(inner.clone()),
            )
        }
        // Narrowing from Int (i64) to smaller types
        (TurboTy::Int, TurboTy::I8) | (TurboTy::Int, TurboTy::U8) => {
            (cx.builder.ins().ireduce(types::I8, val), to.clone())
        }
        (TurboTy::Int, TurboTy::I16) | (TurboTy::Int, TurboTy::U16) => {
            (cx.builder.ins().ireduce(types::I16, val), to.clone())
        }
        (TurboTy::Int, TurboTy::U32) => {
            let narrowed = cx.builder.ins().ireduce(types::I32, val);
            (cx.builder.ins().uextend(types::I64, narrowed), to.clone())
        }
        (TurboTy::Int, TurboTy::U64) => (val, to.clone()),
        (TurboTy::U32, TurboTy::U64) | (TurboTy::U32, TurboTy::Int) => (val, to.clone()),
        (TurboTy::U64, TurboTy::Int) | (TurboTy::U64, TurboTy::U32) => {
            if matches!(to, TurboTy::U32) {
                let narrowed = cx.builder.ins().ireduce(types::I32, val);
                (cx.builder.ins().uextend(types::I64, narrowed), to.clone())
            } else {
                (val, to.clone())
            }
        }
        (TurboTy::U32 | TurboTy::U64, TurboTy::I8 | TurboTy::U8) => {
            (cx.builder.ins().ireduce(types::I8, val), to.clone())
        }
        (TurboTy::U32 | TurboTy::U64, TurboTy::I16 | TurboTy::U16) => {
            (cx.builder.ins().ireduce(types::I16, val), to.clone())
        }
        // Widening from smaller types to Int (i64) - sign-extend for signed
        (TurboTy::I8, TurboTy::Int) | (TurboTy::I16, TurboTy::Int) => {
            (cx.builder.ins().sextend(types::I64, val), TurboTy::Int)
        }
        // Widening from smaller types to Int (i64) - zero-extend for unsigned
        (TurboTy::U8, TurboTy::Int) | (TurboTy::U16, TurboTy::Int) => {
            (cx.builder.ins().uextend(types::I64, val), TurboTy::Int)
        }
        (TurboTy::I8 | TurboTy::I16, TurboTy::U32 | TurboTy::U64) => {
            (cx.builder.ins().sextend(types::I64, val), to.clone())
        }
        (TurboTy::U8 | TurboTy::U16, TurboTy::U32 | TurboTy::U64) => {
            (cx.builder.ins().uextend(types::I64, val), to.clone())
        }
        // Array-to-Array: runtime representation is identical (pointer to a
        // length-prefixed heap block of 8-byte slots). Trust the declared
        // element type from the annotation. In practice this path only fires
        // when the value is an empty `ArrayLit([])` whose element type
        // codegen couldn't infer — sema catches any real element-type
        // mismatches before we get here. See ISSUES.md Issue #1.
        (TurboTy::Array(_), TurboTy::Array(_)) => (val, to.clone()),
        // No coercion available / same size
        _ => (val, from.clone()),
    }
}

/// Whether a `TurboTy` is one of the scalar numeric tags an `as` cast operates
/// on. (`Bool` is *not* numeric here — sema rejects `bool as int`.)
pub(crate) fn is_numeric_tty(tty: &TurboTy) -> bool {
    matches!(
        tty,
        TurboTy::I8
            | TurboTy::I16
            | TurboTy::U8
            | TurboTy::U16
            | TurboTy::U32
            | TurboTy::U64
            | TurboTy::Int
            | TurboTy::Float
    )
}

pub(crate) fn is_unsigned_int_tty(tty: &TurboTy) -> bool {
    matches!(
        tty,
        TurboTy::U8 | TurboTy::U16 | TurboTy::U32 | TurboTy::U64
    )
}

/// Whether a target type expression names an unsigned integer. Used to pick the
/// signed vs unsigned float→int conversion: `i32`/`i64` and the `Int` tag default
/// to signed, while `u8…u64`/`usize` use the unsigned conversion. This matters
/// only for `float as u32`/`u64`, since those widths ride the uniform 64-bit
/// `Int` slot and so can't be told apart by `TurboTy` alone.
pub(crate) fn type_expr_is_unsigned(te: &TypeExpr) -> bool {
    matches!(
        te,
        TypeExpr::Named(name)
            if matches!(name.as_str(), "u8" | "u16" | "u32" | "u64" | "usize")
    )
}

/// Lower a numeric `as` cast value from `from` to `to`. Both are expected to be
/// numeric `TurboTy`s (sema rejects everything else). Semantics:
///
/// * **int → int**: normalise the source to a 64-bit value (sign/zero-extending
///   per the source's signedness) then narrow to the target. Narrowing to
///   `i8`/`i16`/`u8`/`u16` wraps via `ireduce` (two's-complement truncation, so
///   `300 as u8 == 44`). `u32` is kept in a 64-bit ABI slot but normalized
///   through 32 bits, while `u64` preserves all 64 bits and carries an unsigned
///   tag for later operations.
/// * **int → float**: widen to i64 then use signed or unsigned conversion from
///   the source tag, so high-bit `u64` values convert as unsigned.
/// * **float → int**: saturating `fcvt_to_{s,u}int_sat` (NaN → 0, out-of-range
///   clamps) then narrow to the target width. Truncates toward zero, so
///   `3.9 as i64 == 3`.
/// * **float → float**: identity — `f32` and `f64` share one F64 slot
///   internally (BL-3), so `as f32` is a no-op except at the C FFI boundary.
pub(crate) fn numeric_cast<M: Module>(
    cx: &mut Ctx<'_, M>,
    val: Value,
    from: &TurboTy,
    to: &TurboTy,
    to_unsigned: bool,
) -> (Value, TurboTy) {
    let from_is_float = matches!(from, TurboTy::Float);
    let to_is_float = matches!(to, TurboTy::Float);
    match (from_is_float, to_is_float) {
        (false, false) => {
            // int -> int: widen to i64, then narrow to the target width.
            let i64v = value_to_i64_slot(cx, val, from);
            coerce_value(cx, i64v, &TurboTy::Int, to)
        }
        (false, true) => {
            // int -> float
            let i64v = value_to_i64_slot(cx, val, from);
            let f = if is_unsigned_int_tty(from) {
                cx.builder.ins().fcvt_from_uint(types::F64, i64v)
            } else {
                cx.builder.ins().fcvt_from_sint(types::F64, i64v)
            };
            (f, TurboTy::Float)
        }
        (true, false) => {
            // float -> int (saturating), then narrow to the target width.
            let i64v = if to_unsigned {
                cx.builder.ins().fcvt_to_uint_sat(types::I64, val)
            } else {
                cx.builder.ins().fcvt_to_sint_sat(types::I64, val)
            };
            coerce_value(cx, i64v, &TurboTy::Int, to)
        }
        (true, true) => (val, TurboTy::Float),
    }
}

/// Encode a typed value in the uniform 64-bit storage/call slot. Preserve the
/// source's signedness before changing its tag or crossing a numeric boundary.
pub(crate) fn value_to_i64_slot<M: Module>(
    cx: &mut Ctx<'_, M>,
    val: Value,
    tty: &TurboTy,
) -> Value {
    let actual = cx.builder.func.dfg.value_type(val);
    if actual.is_float() {
        let val = if actual.bits() == 32 {
            cx.builder.ins().fpromote(types::F64, val)
        } else {
            val
        };
        cx.builder.ins().bitcast(types::I64, MemFlags::new(), val)
    } else if actual.is_int() && actual.bits() < 64 {
        if is_unsigned_int_tty(tty) || matches!(tty, TurboTy::Bool) {
            cx.builder.ins().uextend(types::I64, val)
        } else {
            cx.builder.ins().sextend(types::I64, val)
        }
    } else {
        val
    }
}

// ── TypeExpr → Cranelift type resolution ──────────────────────────

/// Resolve a Turbo `TypeExpr` to the Cranelift IR type used for *internal*
/// Turbo function signatures (regular fns, methods, closures, spawn thunks).
///
/// Note on `f32`: internally TurboLang represents every float — `f32` and
/// `f64`/`float` alike — as a single 64-bit `Float` slot (`turbo_ty_to_cl_type`
/// maps the `Float` tag to `types::F64`). Resolving `f32` to `types::F64` here
/// keeps the variable-declaration type, the block-param type, and the value
/// that flows through it in agreement. Mapping `f32 -> types::F32` (a real
/// 32-bit register class) while the rest of codegen moves the value as F64 is
/// exactly what made scalar `f32` params panic Cranelift ("declared type of
/// variable doesn't match type of value") and miscompile across the
/// spawn/closure ABI. For the C FFI boundary, where `f32` genuinely means a
/// 32-bit C `float`, use [`resolve_cl_type_ffi`] instead.
pub(crate) fn resolve_cl_type(
    ty: &TypeExpr,
    ptr_type: types::Type,
    enum_variants: &HashMap<String, Vec<String>>,
    type_params: &[String],
) -> Result<types::Type, CodegenError> {
    resolve_cl_type_inner(
        ty,
        ptr_type,
        enum_variants,
        type_params,
        &HashMap::new(),
        false,
    )
}

/// Like [`resolve_cl_type`], but for the C FFI boundary (`extern` declarations),
/// where `f32` must map to a real 32-bit `types::F32` to match the platform C
/// ABI for `float`.
pub(crate) fn resolve_cl_type_ffi(
    ty: &TypeExpr,
    ptr_type: types::Type,
    enum_variants: &HashMap<String, Vec<String>>,
    type_params: &[String],
) -> Result<types::Type, CodegenError> {
    resolve_cl_type_inner(
        ty,
        ptr_type,
        enum_variants,
        type_params,
        &HashMap::new(),
        true,
    )
}

fn resolve_cl_type_inner(
    ty: &TypeExpr,
    ptr_type: types::Type,
    enum_variants: &HashMap<String, Vec<String>>,
    type_params: &[String],
    enum_max_slots: &HashMap<String, usize>,
    ffi: bool,
) -> Result<types::Type, CodegenError> {
    if crate::buffer_contract::ty_uses_view(ty) {
        return Err(CodegenError {
            code: ErrorCode::E0403,
            message: "View is local-only and has no function ABI representation".into(),
        });
    }
    match ty {
        TypeExpr::Named(name) => {
            // Type parameters are represented as I64 (same size as ptr on 64-bit)
            if type_params.contains(name) {
                return Ok(types::I64);
            }
            match name.as_str() {
                "i8" => Ok(types::I8),
                "i16" => Ok(types::I16),
                "i32" => Ok(types::I32),
                "int" | "i64" => Ok(types::I64),
                "u8" => Ok(types::I8),
                "u16" => Ok(types::I16),
                "u32" => Ok(if ffi { types::I32 } else { types::I64 }),
                "u64" | "usize" => Ok(types::I64),
                // Internally `f32` rides the uniform 64-bit float slot; only the
                // C FFI boundary needs a real 32-bit register class.
                "f32" => Ok(if ffi { types::F32 } else { types::F64 }),
                "float" | "f64" => Ok(types::F64),
                "bool" => Ok(types::I8),
                "str" => Ok(ptr_type),
                _ => {
                    if enum_variants.contains_key(name.as_str()) {
                        // Data-carrying enums are heap-allocated pointers
                        if enum_max_slots.contains_key(name.as_str()) {
                            Ok(ptr_type)
                        } else {
                            Ok(types::I64) // unit-only enums are i64 tags
                        }
                    } else {
                        Ok(ptr_type) // Struct types are represented as pointers at runtime
                    }
                }
            }
        }
        TypeExpr::Unit => Err(CodegenError {
            code: ErrorCode::E0400,
            message: "unit type has no runtime representation".to_string(),
        }),
        TypeExpr::Array(_) => Ok(ptr_type), // Arrays are represented as pointers at runtime
        TypeExpr::FnType { .. } => Ok(ptr_type), // Function pointers are pointers
        TypeExpr::Result { .. } => Ok(ptr_type), // Result types are heap-allocated tagged unions
        TypeExpr::Optional(_) => Ok(ptr_type), // Optional types are heap-allocated tagged unions
        TypeExpr::HashMap(_, _) => Ok(ptr_type), // maps are opaque handle pointers
        // Sprint 9: Future<T> compiles identically to T
        TypeExpr::Future(inner) => resolve_cl_type_inner(
            &inner.node,
            ptr_type,
            enum_variants,
            type_params,
            enum_max_slots,
            ffi,
        ),
        #[allow(unreachable_patterns)]
        _ => Ok(types::I64),
    }
}

#[cfg(test)]
mod typed_array_tests {
    use super::*;
    use cranelift_jit::{JITBuilder, JITModule};
    use cranelift_module::{default_libcall_names, Linkage};

    #[test]
    fn lexical_views_have_no_raw_function_or_ffi_abi() {
        let view = TypeExpr::View(Box::new(Spanned::new(TypeExpr::Named("u8".into()), 0..0)));
        for ty in [
            view.clone(),
            TypeExpr::Array(Box::new(Spanned::new(view, 0..0))),
        ] {
            for ffi in [false, true] {
                let error = resolve_cl_type_inner(
                    &ty,
                    types::I64,
                    &HashMap::new(),
                    &[],
                    &HashMap::new(),
                    ffi,
                )
                .unwrap_err();
                assert_eq!(error.code, ErrorCode::E0403);
            }
        }
        assert!(!crate::expr::is_rc_heap_type(&TurboTy::View));
    }

    #[test]
    fn typed_boundary_preserves_type_span_and_erased_fallback() {
        let slot = primitive_array_slot(&TurboTy::U8, &(41..49))
            .unwrap()
            .unwrap();
        assert_eq!(slot.ty(), &TurboTy::U8);
        assert_eq!(slot.span(), &(41..49));
        assert_eq!(slot.layout().id(), LayoutId::NativeArraySlotsV1);
        assert_eq!(slot.ownership(), SlotOwnership::ScalarCopy);
        assert!(primitive_array_slot(&TurboTy::Int, &(0..1))
            .unwrap()
            .is_none());
        assert!(
            primitive_array_slot(&TurboTy::Array(Box::new(TurboTy::U8)), &(0..1))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn descriptor_address_load_store_matches_previous_ir_and_raw_bit_oracle() {
        let mut flags = settings::builder();
        flags.set("is_pic", "false").unwrap();
        flags.set("use_colocated_libcalls", "false").unwrap();
        let isa = cranelift_native::builder()
            .unwrap()
            .finish(settings::Flags::new(flags))
            .unwrap();
        let mut module = JITModule::new(JITBuilder::with_isa(isa, default_libcall_names()));
        let slot =
            PrimitiveArraySlot::new(TurboTy::Float, 10..20, TypeKnowledge::Concrete).unwrap();
        let mut functions = Vec::new();
        for old in [true, false] {
            let mut context = module.make_context();
            context
                .func
                .signature
                .params
                .extend([AbiParam::new(types::I64); 3]);
            context
                .func
                .signature
                .returns
                .push(AbiParam::new(types::I64));
            let id = module
                .declare_function(
                    if old { "old" } else { "typed" },
                    Linkage::Local,
                    &context.func.signature,
                )
                .unwrap();
            let mut fbc = FunctionBuilderContext::new();
            let mut builder = FunctionBuilder::new(&mut context.func, &mut fbc);
            let entry = builder.create_block();
            builder.append_block_params_for_function_params(entry);
            builder.switch_to_block(entry);
            builder.seal_block(entry);
            let params = builder.block_params(entry).to_vec();
            let pointer = if old {
                let base = builder.ins().iadd_imm(params[0], 8);
                let offset = builder.ins().ishl_imm(params[1], 3);
                builder.ins().iadd(base, offset)
            } else {
                primitive_array_element_address(&mut builder, params[0], params[1], &slot).unwrap()
            };
            let previous = builder.ins().load(types::I64, MemFlags::new(), pointer, 0);
            builder.ins().store(MemFlags::new(), params[2], pointer, 0);
            builder.ins().return_(&[previous]);
            builder.finalize();
            module.define_function(id, &mut context).unwrap();
            functions.push(id);
        }
        module.finalize_definitions().unwrap();
        type Boundary = unsafe extern "C" fn(*mut u64, i64, u64) -> u64;
        let old: Boundary =
            unsafe { std::mem::transmute(module.get_finalized_function(functions[0])) };
        let typed: Boundary =
            unsafe { std::mem::transmute(module.get_finalized_function(functions[1])) };
        for index in 0..8 {
            for bits in [
                0,
                u64::MAX,
                0x8000000000000000,
                0x7ff8000000000042,
                0x3ff4000000000000,
            ] {
                let mut old_data = [8, 11, 12, 13, 14, 15, 16, 17, 18];
                let mut typed_data = old_data;
                let previous = unsafe { old(old_data.as_mut_ptr(), index, bits) };
                assert_eq!(
                    unsafe { typed(typed_data.as_mut_ptr(), index, bits) },
                    previous
                );
                assert_eq!(typed_data, old_data);
                assert_eq!(typed_data[index as usize + 1], bits);
                assert_eq!(typed_data[0], 8);
            }
        }
        // No finalized pointers escape this test; free only after every call.
        unsafe {
            module.free_memory();
        }
    }
}
