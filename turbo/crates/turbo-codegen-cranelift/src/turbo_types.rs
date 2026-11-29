//! Turbo-level type definitions used across the codegen crate.
//!
//! Contains `TurboTy`, `CodegenError`, type aliases, and conversion functions.

use cranelift::prelude::Value;
use std::collections::HashMap;
use turbo_ast::*;

#[derive(Debug)]
pub struct CodegenError {
    pub code: ErrorCode,
    pub message: String,
}

impl std::fmt::Display for CodegenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "codegen error: {}", self.message)
    }
}

impl std::error::Error for CodegenError {}

/// Turbo-level type tag — needed because on ARM64 ptr_type == I64,
/// so Cranelift IR types alone can't distinguish strings from ints.
#[derive(Debug, Clone, PartialEq)]
#[allow(dead_code)]
pub(crate) enum TurboTy {
    I8,
    I16,
    I32,
    Int,
    U8,
    U16,
    U32,
    U64,
    Float,
    Bool,
    Str,
    Unit,
    Array(Box<TurboTy>),
    Buffer,
    /// Pointer to immutable two-word stack metadata, not an ARC allocation.
    View,
    MutView,
    Struct(String),
    /// Enum type: name of the enum. Unit-only enums are i64 tags; data enums are heap pointers.
    Enum(String),
    /// Function pointer: param types and return type
    Fn(Vec<TurboTy>, Box<TurboTy>),
    /// Result type (heap-allocated tagged union): ok_type, err_type
    Result(Box<TurboTy>, Box<TurboTy>),
    /// Optional type (heap-allocated tagged union): inner_type
    Optional(Box<TurboTy>),
    /// Future type: a spawned thread handle (pointer to JoinHandle)
    Future(Box<TurboTy>),
    /// Typed hash map `HashMap<K, V>` — an opaque runtime handle (pointer/i64)
    /// carrying its key and value types so codegen can pick key-kind hashing
    /// and retain/release the values.
    HashMap(Box<TurboTy>, Box<TurboTy>),
}

impl TurboTy {
    pub(crate) fn is_unsigned(&self) -> bool {
        matches!(self, Self::U8 | Self::U16 | Self::U32 | Self::U64)
    }

    pub(crate) fn is_integer(&self) -> bool {
        matches!(self, Self::I8 | Self::I16 | Self::I32 | Self::Int) || self.is_unsigned()
    }
}

pub(crate) fn turbo_ty_from_type_expr(
    te: &TypeExpr,
    enum_variants: &HashMap<String, Vec<String>>,
) -> TurboTy {
    turbo_ty_from_type_expr_with_params(te, enum_variants, &[])
}

pub(crate) fn turbo_ty_from_type_expr_with_params(
    te: &TypeExpr,
    enum_variants: &HashMap<String, Vec<String>>,
    type_params: &[String],
) -> TurboTy {
    match te {
        TypeExpr::Named(name) => {
            // Type parameters use Int representation (I64/ptr sized)
            if type_params.contains(name) {
                return TurboTy::Int;
            }
            match name.as_str() {
                "i8" => TurboTy::I8,
                "i16" => TurboTy::I16,
                "u8" => TurboTy::U8,
                "u16" => TurboTy::U16,
                "i32" => TurboTy::I32,
                "u32" => TurboTy::U32,
                "u64" | "usize" => TurboTy::U64,
                "int" | "i64" => TurboTy::Int,
                "float" | "f32" | "f64" => TurboTy::Float,
                "bool" => TurboTy::Bool,
                "str" => TurboTy::Str,
                _ => {
                    if enum_variants.contains_key(name.as_str()) {
                        TurboTy::Enum(name.clone())
                    } else {
                        TurboTy::Struct(name.clone())
                    }
                }
            }
        }
        TypeExpr::Unit => TurboTy::Unit,
        TypeExpr::Buffer(_) => TurboTy::Buffer,
        TypeExpr::View(_) => TurboTy::View,
        TypeExpr::MutView(_) => TurboTy::MutView,
        TypeExpr::Array(inner) => {
            // Thread type_params so the element of a generic array like `[T]`
            // resolves to `Int` (the uniform type-param representation) rather
            // than being misread as `Struct("T")`. Getting this wrong makes
            // indexing return an integer typed as a struct pointer, which the
            // refcount/retain path then dereferences — a segfault.
            let inner_tty =
                turbo_ty_from_type_expr_with_params(&inner.node, enum_variants, type_params);
            TurboTy::Array(Box::new(inner_tty))
        }
        TypeExpr::FnType { params, ret } => {
            let param_tys: Vec<TurboTy> = params
                .iter()
                .map(|p| turbo_ty_from_type_expr_with_params(&p.node, enum_variants, type_params))
                .collect();
            let ret_ty = turbo_ty_from_type_expr_with_params(&ret.node, enum_variants, type_params);
            TurboTy::Fn(param_tys, Box::new(ret_ty))
        }
        TypeExpr::Result { ok_type, err_type } => {
            let ok_tty =
                turbo_ty_from_type_expr_with_params(&ok_type.node, enum_variants, type_params);
            let err_tty =
                turbo_ty_from_type_expr_with_params(&err_type.node, enum_variants, type_params);
            TurboTy::Result(Box::new(ok_tty), Box::new(err_tty))
        }
        TypeExpr::Optional(inner) => {
            let inner_tty =
                turbo_ty_from_type_expr_with_params(&inner.node, enum_variants, type_params);
            TurboTy::Optional(Box::new(inner_tty))
        }
        // Future<T> is a thread handle pointer (underlying value is i64/ptr)
        TypeExpr::Future(inner) => {
            let inner_tty =
                turbo_ty_from_type_expr_with_params(&inner.node, enum_variants, type_params);
            TurboTy::Future(Box::new(inner_tty))
        }
        TypeExpr::HashMap(k, v) => {
            let k_tty = turbo_ty_from_type_expr_with_params(&k.node, enum_variants, type_params);
            let v_tty = turbo_ty_from_type_expr_with_params(&v.node, enum_variants, type_params);
            TurboTy::HashMap(Box::new(k_tty), Box::new(v_tty))
        }
        #[allow(unreachable_patterns)]
        _ => TurboTy::Int,
    }
}

/// Compiled value with its Turbo type.
pub(crate) type Typed = (Value, TurboTy);
/// Optional compiled value (None = unit).
pub(crate) type MaybeTyped = Option<Typed>;

#[cfg(test)]
mod layout_contract_tests {
    use super::*;
    use crate::layout::{ArrayLayout, FixedSlots, LayoutError, PrimitiveArraySlot, TypeKnowledge};

    #[test]
    fn layout_rejects_wrong_stride_alignment_and_overflow() {
        assert_eq!(ArrayLayout::new(1, 8), Err(LayoutError::Stride));
        assert_eq!(ArrayLayout::new(8, 4), Err(LayoutError::Alignment));
        let layout = ArrayLayout::new(8, 8).unwrap();
        assert_eq!(
            layout.element_offset(usize::MAX),
            Err(LayoutError::Overflow)
        );
        assert_eq!(
            layout.allocation_bytes(usize::MAX / 8),
            Err(LayoutError::Overflow)
        );
        assert_eq!(FixedSlots::new(usize::MAX), Err(LayoutError::Overflow));
        assert_eq!(
            FixedSlots::new(2).unwrap().field_offset(2),
            Err(LayoutError::Field)
        );
        let large = FixedSlots::new(i32::MAX as usize / 8 + 2).unwrap();
        assert_eq!(
            large.field_offset(i32::MAX as usize / 8 + 1),
            Err(LayoutError::Overflow)
        );
    }

    #[test]
    fn layout_offsets_match_actual_runtime_storage() {
        let layout = ArrayLayout::new(8, 8).unwrap();
        assert_eq!(layout.element_offset(3).unwrap(), 32);
        assert_eq!(layout.allocation_bytes(3).unwrap(), 48);
        let array = crate::runtime::rt_array_alloc(3);
        unsafe {
            assert_eq!(
                *(array.offset(layout.capacity_offset() as isize) as *const i64),
                3
            );
            assert_eq!(
                *(array.offset(layout.refcount_offset() as isize) as *const i64),
                1
            );
            assert_eq!(
                *(array.offset(layout.length_offset() as isize) as *const i64),
                3
            );
            *(array.add(layout.element_offset(2).unwrap() as usize) as *mut i64) = 73;
        }
        assert_eq!(crate::runtime::rt_array_get(array, 2), 73);
        crate::runtime::rt_retain(array);
        let private = crate::runtime::rt_array_set(array, 2, 74);
        assert_ne!(private, array);
        assert_eq!(crate::runtime::rt_array_get(array, 2), 73);
        assert_eq!(crate::runtime::rt_array_get(private, 2), 74);
        crate::runtime::rt_release(private);
        crate::runtime::rt_release(array);
        assert_eq!(FixedSlots::new(0).unwrap().payload_bytes(), 8);
        assert_eq!(FixedSlots::new(3).unwrap().payload_bytes(), 24);
        assert_eq!(FixedSlots::new(3).unwrap().field_offset(2).unwrap(), 16);
    }

    #[test]
    fn typed_slots_reject_managed_nested_and_erased_elements() {
        for ty in [
            TurboTy::Str,
            TurboTy::Array(Box::new(TurboTy::U8)),
            TurboTy::Struct("Recursive".into()),
            TurboTy::Fn(vec![], Box::new(TurboTy::Unit)),
        ] {
            assert!(PrimitiveArraySlot::new(ty, 12..18, TypeKnowledge::Concrete).is_err());
        }
        assert!(matches!(
            PrimitiveArraySlot::new(TurboTy::Int, 12..18, TypeKnowledge::Erased),
            Err(LayoutError::Erased)
        ));
        let slot = PrimitiveArraySlot::new(TurboTy::U8, 12..18, TypeKnowledge::Concrete).unwrap();
        assert_eq!(slot.ty(), &TurboTy::U8);
        assert_eq!(slot.span(), &(12..18));
    }

    #[test]
    fn tagged_objects_keep_distinct_option_and_result_tag_meanings() {
        let layout = FixedSlots::new(2).unwrap();
        for (value, tag, payload) in [
            (crate::runtime::rt_option_none(), 0, 0),
            (crate::runtime::rt_option_some(41), 1, 41),
            (crate::runtime::rt_result_ok(42), 0, 42),
            (crate::runtime::rt_result_err(43), 1, 43),
        ] {
            unsafe {
                assert_eq!(
                    *(value.add(layout.field_offset(0).unwrap() as usize) as *const i64),
                    tag
                );
                assert_eq!(
                    *(value.add(layout.field_offset(1).unwrap() as usize) as *const i64),
                    payload
                );
            }
            crate::runtime::rt_release(value);
        }
    }
}
