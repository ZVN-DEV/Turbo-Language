//! Checked native storage descriptions.
//!
//! Ordinary arrays and records retain their eight-byte-slot ABI. Explicit byte
//! buffers have a separate compact layout. Managed and erased array elements
//! remain outside the primitive typed-access contract.

use crate::turbo_types::TurboTy;
use turbo_ast::Span;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LayoutError {
    Stride,
    Alignment,
    Overflow,
    Field,
    NonPrimitive,
    Erased,
}

impl From<LayoutError> for crate::turbo_types::CodegenError {
    fn from(error: LayoutError) -> Self {
        Self {
            code: turbo_ast::ErrorCode::E0400,
            message: format!("invalid native slot layout: {error:?}"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LayoutId {
    NativeArraySlotsV1,
}

/// Compact native bytes keep ARC's header but do not use array element slots.
/// The returned pointer addresses the live length; bytes begin eight bytes later.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ByteBufferLayout;

impl ByteBufferLayout {
    pub(crate) const STRIDE: usize = 1;
    pub(crate) const ALIGNMENT: usize = 8;
    pub(crate) const CAPACITY_OFFSET: i32 = -16;
    pub(crate) const REFCOUNT_OFFSET: i32 = -8;
    pub(crate) const LENGTH_OFFSET: i32 = 0;
    pub(crate) const DATA_OFFSET: usize = 8;

    pub(crate) fn allocation_layout(capacity: usize) -> Result<std::alloc::Layout, LayoutError> {
        let payload = capacity
            .checked_mul(Self::STRIDE)
            .and_then(|bytes| bytes.checked_add(Self::DATA_OFFSET))
            .ok_or(LayoutError::Overflow)?;
        let total = payload
            .checked_add((-Self::CAPACITY_OFFSET) as usize)
            .ok_or(LayoutError::Overflow)?;
        std::alloc::Layout::from_size_align(total, Self::ALIGNMENT)
            .map_err(|_| LayoutError::Overflow)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TypeKnowledge {
    Concrete,
    Erased,
}

/// A primitive slot is an independent copied scalar; no retain/drop is owed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SlotOwnership {
    ScalarCopy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ArrayLayout {
    stride: usize,
    alignment: usize,
}

impl ArrayLayout {
    pub(crate) fn new(stride: usize, alignment: usize) -> Result<Self, LayoutError> {
        if stride != 8 {
            return Err(LayoutError::Stride);
        }
        if alignment != 8 {
            return Err(LayoutError::Alignment);
        }
        Ok(Self { stride, alignment })
    }

    pub(crate) fn id(self) -> LayoutId {
        LayoutId::NativeArraySlotsV1
    }

    pub(crate) fn stride(self) -> usize {
        self.stride
    }

    // The runtime returns the payload pointer, not the allocation base.
    pub(crate) fn capacity_offset(self) -> i32 {
        -(2 * self.stride as i32)
    }

    pub(crate) fn refcount_offset(self) -> i32 {
        -(self.stride as i32)
    }

    pub(crate) fn length_offset(self) -> i32 {
        0
    }

    pub(crate) fn element_offset(self, index: usize) -> Result<i64, LayoutError> {
        index
            .checked_add(1)
            .and_then(|slots| slots.checked_mul(self.stride))
            .and_then(|bytes| i64::try_from(bytes).ok())
            .ok_or(LayoutError::Overflow)
    }

    pub(crate) fn allocation_bytes(self, capacity: usize) -> Result<usize, LayoutError> {
        let payload =
            usize::try_from(self.element_offset(capacity)?).map_err(|_| LayoutError::Overflow)?;
        let header = (-self.capacity_offset()) as usize;
        let bytes = header.checked_add(payload).ok_or(LayoutError::Overflow)?;
        std::alloc::Layout::from_size_align(bytes, self.alignment)
            .map_err(|_| LayoutError::Overflow)?;
        Ok(bytes)
    }
}

/// Records, Fn objects and tagged unions all use fixed eight-byte slots.
/// Fn payloads are [code, environment, release_environment] (24 bytes).
/// Option/Result payloads are [tag, value] (16 bytes), with Some=1/None=0
/// versus Ok=0/Err=1. An empty record still reserves eight payload bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FixedSlots {
    fields: usize,
    payload_bytes: usize,
}

impl FixedSlots {
    pub(crate) fn new(fields: usize) -> Result<Self, LayoutError> {
        let payload_bytes = fields.checked_mul(8).ok_or(LayoutError::Overflow)?.max(8);
        let allocation = payload_bytes.checked_add(16).ok_or(LayoutError::Overflow)?;
        std::alloc::Layout::from_size_align(allocation, 8).map_err(|_| LayoutError::Overflow)?;
        Ok(Self {
            fields,
            payload_bytes,
        })
    }

    pub(crate) fn payload_bytes(self) -> usize {
        self.payload_bytes
    }

    pub(crate) fn field_offset(self, index: usize) -> Result<i32, LayoutError> {
        if index >= self.fields {
            return Err(LayoutError::Field);
        }
        let bytes = index.checked_mul(8).ok_or(LayoutError::Overflow)?;
        i32::try_from(bytes).map_err(|_| LayoutError::Overflow)
    }
}

/// A small typed boundary object, not an alternate frontend/IR. Its constructor
/// proves that an eight-byte array slot contains a concrete non-managed scalar.
#[derive(Clone, Debug)]
pub(crate) struct PrimitiveArraySlot {
    ty: TurboTy,
    span: Span,
    layout: ArrayLayout,
    ownership: SlotOwnership,
}

impl PrimitiveArraySlot {
    pub(crate) fn new(
        ty: TurboTy,
        span: Span,
        knowledge: TypeKnowledge,
    ) -> Result<Self, LayoutError> {
        if knowledge == TypeKnowledge::Erased {
            return Err(LayoutError::Erased);
        }
        if !matches!(
            ty,
            TurboTy::I8
                | TurboTy::I16
                | TurboTy::Int
                | TurboTy::U8
                | TurboTy::U16
                | TurboTy::U32
                | TurboTy::U64
                | TurboTy::Float
                | TurboTy::Bool
        ) {
            return Err(LayoutError::NonPrimitive);
        }
        let layout = ArrayLayout::new(8, 8)?;
        layout.allocation_bytes(0)?;
        Ok(Self {
            ty,
            span,
            layout,
            ownership: SlotOwnership::ScalarCopy,
        })
    }

    pub(crate) fn ty(&self) -> &TurboTy {
        &self.ty
    }
    pub(crate) fn span(&self) -> &Span {
        &self.span
    }
    pub(crate) fn layout(&self) -> ArrayLayout {
        self.layout
    }
    pub(crate) fn ownership(&self) -> SlotOwnership {
        self.ownership
    }
}

#[cfg(test)]
mod byte_buffer_tests {
    use super::*;

    #[test]
    fn compact_byte_layout_is_distinct_and_checked() {
        assert_eq!(ArrayLayout::new(1, 8), Err(LayoutError::Stride));
        assert_eq!(ByteBufferLayout::STRIDE, 1);
        assert_eq!(ByteBufferLayout::CAPACITY_OFFSET, -16);
        assert_eq!(ByteBufferLayout::REFCOUNT_OFFSET, -8);
        assert_eq!(ByteBufferLayout::LENGTH_OFFSET, 0);
        assert_eq!(ByteBufferLayout::DATA_OFFSET, 8);
        for capacity in [0, 1, 7, 8, 255, 33_554_432] {
            let layout = ByteBufferLayout::allocation_layout(capacity).unwrap();
            assert_eq!(layout.align(), 8);
            assert_eq!(layout.size(), 24 + capacity);
        }
        assert_eq!(
            ByteBufferLayout::allocation_layout(usize::MAX),
            Err(LayoutError::Overflow)
        );
        assert_eq!(
            ByteBufferLayout::allocation_layout(isize::MAX as usize),
            Err(LayoutError::Overflow)
        );
    }
}
