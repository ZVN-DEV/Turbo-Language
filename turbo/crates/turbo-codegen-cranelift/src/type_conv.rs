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
        SlotOwnership::ScalarCopy => Ok((value_from_slot(cx, raw, slot.ty()), slot.ty().clone())),
    }
}

pub(crate) fn encode_primitive_array_slot<M: Module>(
    cx: &mut Ctx<'_, M>,
    value: Value,
    slot: &PrimitiveArraySlot,
) -> Value {
    match slot.ownership() {
        SlotOwnership::ScalarCopy => value_to_slot(cx, value, slot.ty()),
    }
}

// ── TurboTy → Cranelift type conversion ───────────────────────────

/// Convert a TurboTy to a Cranelift types::Type
pub(crate) fn turbo_ty_to_cl_type(tty: &TurboTy, ptr_type: types::Type) -> types::Type {
    match tty {
        TurboTy::I8 | TurboTy::U8 => types::I8,
        TurboTy::I16 | TurboTy::U16 => types::I16,
        TurboTy::I32 | TurboTy::U32 => types::I32,
        TurboTy::Int | TurboTy::U64 => types::I64,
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

/// Convert between a typed register and an ABI or heap slot. Integer extension
/// is determined by the source value, independently of the destination width.
pub(crate) fn adapt_value<M: Module>(
    cx: &mut Ctx<'_, M>,
    val: Value,
    from: &TurboTy,
    target: types::Type,
) -> Value {
    let actual = cx.builder.func.dfg.value_type(val);
    if actual == target {
        val
    } else if actual.is_int() && target.is_int() {
        if actual.bits() > target.bits() {
            cx.builder.ins().ireduce(target, val)
        } else if from.is_unsigned() || *from == TurboTy::Bool {
            cx.builder.ins().uextend(target, val)
        } else {
            cx.builder.ins().sextend(target, val)
        }
    } else if actual.bits() == target.bits() {
        cx.builder.ins().bitcast(target, MemFlags::new(), val)
    } else if actual == types::F32 && target == types::I64 {
        let wide = cx.builder.ins().fpromote(types::F64, val);
        cx.builder.ins().bitcast(target, MemFlags::new(), wide)
    } else {
        val
    }
}

pub(crate) fn value_to_slot<M: Module>(cx: &mut Ctx<'_, M>, val: Value, tty: &TurboTy) -> Value {
    adapt_value(cx, val, tty, types::I64)
}

pub(crate) fn value_from_slot<M: Module>(cx: &mut Ctx<'_, M>, raw: Value, tty: &TurboTy) -> Value {
    adapt_value(cx, raw, tty, turbo_ty_to_cl_type(tty, cx.ptr_type))
}

/// Coerce an expression to its annotation or declared return type.
pub(crate) fn coerce_value<M: Module>(
    cx: &mut Ctx<'_, M>,
    val: Value,
    from: &TurboTy,
    to: &TurboTy,
) -> (Value, TurboTy) {
    if from.is_integer() && to.is_integer() {
        let cl_ty = turbo_ty_to_cl_type(to, cx.ptr_type);
        return (adapt_value(cx, val, from, cl_ty), to.clone());
    }
    match (from, to) {
        (from_ty, TurboTy::Optional(inner)) if from_ty == inner.as_ref() => {
            let slot = value_to_slot(cx, val, inner);
            let fid = cx.rt_fns["rt_option_some"];
            let fref = cx.module.declare_func_in_func(fid, cx.builder.func);
            let call = cx.builder.ins().call(fref, &[slot]);
            (
                cx.builder.inst_results(call)[0],
                TurboTy::Optional(inner.clone()),
            )
        }
        (TurboTy::Array(_), TurboTy::Array(_))
        | (TurboTy::Optional(_), TurboTy::Optional(_))
        | (TurboTy::Result(_, _), TurboTy::Result(_, _)) => (val, to.clone()),
        _ => (val, from.clone()),
    }
}

/// Lower an explicit numeric cast, using the source's signedness to widen and
/// the destination's signedness to convert from floating point.
pub(crate) fn numeric_cast<M: Module>(
    cx: &mut Ctx<'_, M>,
    val: Value,
    from: &TurboTy,
    to: &TurboTy,
) -> (Value, TurboTy) {
    let val = match (from, to) {
        (TurboTy::Float, TurboTy::Float) => val,
        (TurboTy::Float, _) => {
            let wide = if to.is_unsigned() {
                cx.builder.ins().fcvt_to_uint_sat(types::I64, val)
            } else {
                cx.builder.ins().fcvt_to_sint_sat(types::I64, val)
            };
            adapt_value(cx, wide, to, turbo_ty_to_cl_type(to, cx.ptr_type))
        }
        (_, TurboTy::Float) => {
            let wide = value_to_slot(cx, val, from);
            if from.is_unsigned() {
                cx.builder.ins().fcvt_from_uint(types::F64, wide)
            } else {
                cx.builder.ins().fcvt_from_sint(types::F64, wide)
            }
        }
        _ => return coerce_value(cx, val, from, to),
    };
    (val, to.clone())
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
                "u32" => Ok(types::I32),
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
        for ty in [TurboTy::U8, TurboTy::I32, TurboTy::U32] {
            let slot = primitive_array_slot(&ty, &(41..49)).unwrap().unwrap();
            assert_eq!(slot.ty(), &ty);
            assert_eq!(slot.span(), &(41..49));
            assert_eq!(slot.layout().id(), LayoutId::NativeArraySlotsV1);
            assert_eq!(slot.ownership(), SlotOwnership::ScalarCopy);
        }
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
