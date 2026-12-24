/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::sync::Arc;

use ak::Utf16FlyString;
use libgc_api::Trace;

use crate::bytecode::executable_data::EnvironmentLayout;
use crate::gc::class::{GcCell, define_cell};
use crate::gc::visitor::{EdgeStores, Visitor};
use crate::interpreter::vm::Vm;
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::environment::BINDING_FLAG_INITIALIZED_TO_UNDEFINED;
pub use crate::layout::environment::EnvironmentShape;
use crate::runtime::declarative_environment::INLINE_BINDING_CAPACITIES;
use crate::u32_from_usize;

pub type EnvironmentShapeStorage = Arc<EnvironmentLayout>;

define_cell!(EnvironmentShape, Other);

// SAFETY: The immutable layout holds names and flags, and no cells.
unsafe impl Trace for EnvironmentShape {
    fn trace(&self, _: &mut Visitor) {}

    fn edge_stores() -> EdgeStores {
        // SAFETY: See above.
        unsafe { EdgeStores::assume_no_edges() }
    }
}

impl EnvironmentShape {
    pub fn create(vm: &Vm, layout: &Arc<EnvironmentLayout>) -> Gc<Self> {
        assert_eq!(layout.names.len(), layout.flags.len());
        let mut inline_undefined_mask = 0;
        const MAX_INLINE: usize = INLINE_BINDING_CAPACITIES[INLINE_BINDING_CAPACITIES.len() - 1] as usize;
        const { assert!(MAX_INLINE < u32::BITS as usize) };
        if layout.flags.len() <= MAX_INLINE {
            for (index, flags) in layout.flags.iter().enumerate() {
                if flags & BINDING_FLAG_INITIALIZED_TO_UNDEFINED != 0 {
                    inline_undefined_mask |= 1 << index;
                }
            }
        }
        vm.heap().allocate(|_| Self {
            inline_undefined_mask,
            header: CellHeader::for_class(Self::CLASS),
            binding_count: u32_from_usize(layout.flags.len()),
            storage: layout.clone(),
        })
    }

    pub fn size(&self) -> usize {
        self.binding_count as usize
    }

    pub fn is_catch_environment(&self) -> bool {
        self.storage.is_catch_environment
    }

    pub fn binding_name(&self, index: usize) -> &Utf16FlyString {
        &self.storage.names[index]
    }

    pub fn binding_flags(&self, index: usize) -> u8 {
        self.storage.flags[index]
    }

    pub fn find_binding(&self, name: &Utf16FlyString) -> Option<usize> {
        self.storage.names.get_index_of(name)
    }
}
