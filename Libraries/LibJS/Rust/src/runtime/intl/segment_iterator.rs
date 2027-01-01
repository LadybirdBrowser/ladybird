/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::{Cell, RefCell};

use libgc_api::Trace;
use libsnapshot_rust::{Loader, Snapshot};

use crate::gc::class::{ExternalMemorySize, Finalize, GcCell, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::member::RecordedCell;
use crate::layout::object::Object;
use crate::runtime::object::MayInterfereWithIndexedPropertyAccess;
use crate::runtime::primitive_string::PrimitiveString;
use crate::runtime::realm::Realm;
use crate::unicode::intl as unicode;

/// 19.6 Segment Iterator Objects, https://tc39.es/ecma402/#sec-segment-iterator-objects
#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "Intl.SegmentIterator", after = SegmentIterator::set_loaded_text)]
pub struct SegmentIterator {
    base: Object,
    #[gc(untraced)]
    #[snapshot("[[IteratingSegmenter]]")]
    iterating_segmenter: RefCell<Option<unicode::Segmenter>>, // [[IteratingSegmenter]]
    #[snapshot("[[IteratedString]]")]
    iterated_string: RecordedCell<Gc<PrimitiveString>>, // [[IteratedString]]
    #[gc(untraced)]
    #[snapshot("[[IteratedStringNextSegmentCodeUnitIndex]]")]
    iterated_string_next_segment_code_unit_index: Cell<usize>, // [[IteratedStringNextSegmentCodeUnitIndex]]
}

define_cell!(
    SegmentIterator,
    Object,
    extends: [Object],
    finalize: finalize,
    external_memory_size: external_memory_size
);

impl Finalize for SegmentIterator {
    fn finalize(&self) {
        drop(self.iterating_segmenter.replace(None));
    }
}

impl ExternalMemorySize for SegmentIterator {
    fn external_memory_size(&self) -> usize {
        self.iterating_segmenter
            .borrow()
            .as_ref()
            .map_or(0, unicode::Segmenter::memory_size)
    }
}

impl SegmentIterator {
    fn set_loaded_text(&self, _: &mut Loader<'_>) {
        if let Some(segmenter) = self.iterating_segmenter.borrow_mut().as_mut() {
            segmenter.set_segmented_text(self.iterated_string.get().resolved_utf16_string_view());
        }
    }

    // 19.6.1 CreateSegmentIterator ( segmenter, string ), https://tc39.es/ecma402/#sec-createsegmentiterator
    /// `segmenter` is a copy of the ICU segmenter of the Segments object, which the Segment Iterator owns.
    pub fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        mut segmenter: unicode::Segmenter,
        string: Gc<PrimitiveString>,
    ) -> Gc<SegmentIterator> {
        // 1. Let internalSlotsList be « [[IteratingSegmenter]], [[IteratedString]], [[IteratedStringNextSegmentCodeUnitIndex]] ».
        // 2. Let iterator be OrdinaryObjectCreate(%IntlSegmentIteratorPrototype%, internalSlotsList).
        // 3. Set iterator.[[IteratingSegmenter]] to segmenter.
        // 4. Set iterator.[[IteratedString]] to string.
        // 5. Set iterator.[[IteratedStringNextSegmentCodeUnitIndex]] to 0.
        // 6. Return iterator.
        segmenter.set_segmented_text(string.resolved_utf16_string_view());
        vm.heap().did_allocate_external_memory(segmenter.memory_size());
        realm.create_object(vm, |_| SegmentIterator {
            base: Object::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                Some(realm.intrinsics().intl_segment_iterator_prototype()),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
            iterating_segmenter: RefCell::new(Some(segmenter)),
            iterated_string: RecordedCell::new(string),
            iterated_string_next_segment_code_unit_index: Cell::new(0),
        })
    }

    pub fn iterating_segmenter(&self) -> &RefCell<Option<unicode::Segmenter>> {
        &self.iterating_segmenter
    }

    pub fn iterated_string(&self) -> Gc<PrimitiveString> {
        self.iterated_string.get()
    }

    pub fn iterated_string_next_segment_code_unit_index(&self) -> usize {
        self.iterated_string_next_segment_code_unit_index.get()
    }

    pub fn set_iterated_string_next_segment_code_unit_index(&self, index: usize) {
        self.iterated_string_next_segment_code_unit_index.set(index);
    }
}
