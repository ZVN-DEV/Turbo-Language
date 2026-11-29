//! Type resolution and coercion for the Cranelift codegen backend.
//!
//! Contains `turbo_ty_to_cl_type`, `coerce_value`, and `resolve_cl_type*`
//! helpers that translate Turbo-level types into Cranelift IR types and
//! insert narrowing/widening instructions when types need coercion.

use cranelift::prelude::*;
use cranelift_module::Module;
use std::collections::HashMap;
use turbo_ast::*;

use crate::turbo_types::*;
use crate::Ctx;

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
        TurboTy::Array(_) => ptr_type,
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
