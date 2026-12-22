/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::compute::WrittenValueChecks;
use crate::css::declaration_block::DeclarationBlockHeader;
use crate::css::style_value::RetainedStyleValueData;

/// What the cascade reads of a declaration block beside its entries and values, in one
/// allocation the block holds: whether any declaration may move layout geometry, then the checks
/// of each longhand's written value, parallel to the block's values. It depends on the block's
/// content alone, so every engine publishing the block shares it.
#[repr(C)]
pub struct BlockCascadeData {
    length: u32,
    may_affect_layout_geometry: bool,
}

impl BlockCascadeData {
    #[inline]
    pub fn may_affect_layout_geometry(&self) -> bool {
        self.may_affect_layout_geometry
    }
}

/// Compile-time layout matching [`BlockCascadeData`] followed by `N` [`WrittenValueChecks`].
#[repr(C)]
pub struct StaticBlockCascadeData<const N: usize> {
    pub header: BlockCascadeData,
    #[allow(dead_code, reason = "read through the header, which the checks follow")]
    checks: [WrittenValueChecks; N],
}

impl<const N: usize> StaticBlockCascadeData<N> {
    pub const fn new(may_affect_layout_geometry: bool, checks: [WrittenValueChecks; N]) -> Self {
        assert!(N <= u32::MAX as usize);
        Self {
            header: BlockCascadeData {
                length: N as u32,
                may_affect_layout_geometry,
            },
            checks,
        }
    }
}

const _: () = assert!(size_of::<BlockCascadeData>() == 8);
const _: () = assert!(align_of::<WrittenValueChecks>() <= align_of::<BlockCascadeData>());
const _: () = assert!(size_of::<BlockCascadeData>().is_multiple_of(align_of::<WrittenValueChecks>()));

impl BlockCascadeData {
    fn layout(length: usize) -> std::alloc::Layout {
        let too_many = "block declares too many properties";
        let bytes = length
            .checked_mul(size_of::<WrittenValueChecks>())
            .and_then(|bytes| bytes.checked_add(size_of::<Self>()))
            .expect(too_many);
        std::alloc::Layout::from_size_align(bytes, align_of::<Self>()).expect(too_many)
    }

    /// What the cascade reads of `block`.
    pub(crate) fn new(block: &DeclarationBlockHeader) -> std::ptr::NonNull<Self> {
        let properties = block.properties();
        let length = properties.values().len();
        let may_affect_layout_geometry = !block.custom_properties().is_empty()
            || properties
                .entries()
                .iter()
                .any(|entry| crate::css::property_metadata::property_may_affect_layout_geometry(entry.property()));
        let layout = Self::layout(length);
        // SAFETY: The layout is nonzero, and the header and each check are written once.
        unsafe {
            let base = std::alloc::alloc(layout);
            if base.is_null() {
                std::alloc::handle_alloc_error(layout);
            }
            base.cast::<Self>().write(Self {
                length: u32::try_from(length).expect("block declares too many properties"),
                may_affect_layout_geometry,
            });
            let checks = base.add(size_of::<Self>()).cast::<WrittenValueChecks>();
            let written = RetainedStyleValueData::slice_from_shared(properties.values());
            for (index, (entry, value)) in properties.entries().iter().zip(written).enumerate() {
                checks
                    .add(index)
                    .write(WrittenValueChecks::prepare(entry.property(), value));
            }
            std::ptr::NonNull::new_unchecked(base.cast())
        }
    }

    /// The checks of each longhand's written value.
    #[inline]
    pub fn checks(&self) -> &[WrittenValueChecks] {
        // SAFETY: The allocation holds `length` checks after the header.
        unsafe {
            ak::slice_from_raw_parts(
                std::ptr::from_ref(self)
                    .cast::<u8>()
                    .add(size_of::<Self>())
                    .cast::<WrittenValueChecks>(),
                self.length as usize,
            )
        }
    }

    pub fn heap_bytes(&self) -> usize {
        Self::layout(self.length as usize).size()
    }

    /// Frees the data `data` points at.
    ///
    /// # Safety
    /// `data` must come from `new` and be freed once.
    pub(crate) unsafe fn free(data: std::ptr::NonNull<Self>) {
        // SAFETY: The data is live until here, and holds nothing that needs dropping.
        unsafe {
            let layout = Self::layout(data.as_ref().length as usize);
            std::alloc::dealloc(data.as_ptr().cast(), layout);
        }
    }
}
