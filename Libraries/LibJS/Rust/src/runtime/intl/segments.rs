/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::RefCell;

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

/// 19.5 Segments Objects, https://tc39.es/ecma402/#sec-segments-objects
#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "Intl.Segments", after = Segments::set_loaded_text)]
pub struct Segments {
    base: Object,
    #[gc(untraced)]
    #[snapshot("[[SegmentsSegmenter]]")]
    segments_segmenter: RefCell<Option<unicode::Segmenter>>, // [[SegmentsSegmenter]]
    #[snapshot("[[SegmentsString]]")]
    segments_string: RecordedCell<Gc<PrimitiveString>>, // [[SegmentsString]]
}

define_cell!(
    Segments,
    Object,
    extends: [Object],
    finalize: finalize,
    external_memory_size: external_memory_size
);

impl Finalize for Segments {
    fn finalize(&self) {
        drop(self.segments_segmenter.replace(None));
    }
}

impl ExternalMemorySize for Segments {
    fn external_memory_size(&self) -> usize {
        self.segments_segmenter
            .borrow()
            .as_ref()
            .map_or(0, unicode::Segmenter::memory_size)
    }
}

impl Segments {
    fn set_loaded_text(&self, _: &mut Loader<'_>) {
        if let Some(segmenter) = self.segments_segmenter.borrow_mut().as_mut() {
            segmenter.set_segmented_text(self.segments_string.get().resolved_utf16_string_view());
        }
    }

    // 19.5.1 CreateSegmentsObject ( segmenter, string ), https://tc39.es/ecma402/#sec-createsegmentsobject
    /// `segmenter` is a copy of the ICU segmenter of the Intl.Segmenter, which the Segments object owns.
    pub fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        mut segmenter: unicode::Segmenter,
        string: Gc<PrimitiveString>,
    ) -> Gc<Segments> {
        // 1. Let internalSlotsList be « [[SegmentsSegmenter]], [[SegmentsString]] ».
        // 2. Let segments be OrdinaryObjectCreate(%IntlSegmentsPrototype%, internalSlotsList).
        // 3. Set segments.[[SegmentsSegmenter]] to segmenter.
        // 4. Set segments.[[SegmentsString]] to string.
        // 5. Return segments.
        segmenter.set_segmented_text(string.resolved_utf16_string_view());
        vm.heap().did_allocate_external_memory(segmenter.memory_size());
        realm.create_object(vm, |_| Segments {
            base: Object::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                Some(realm.intrinsics().intl_segments_prototype()),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
            segments_segmenter: RefCell::new(Some(segmenter)),
            segments_string: RecordedCell::new(string),
        })
    }

    pub fn segments_segmenter(&self) -> &RefCell<Option<unicode::Segmenter>> {
        &self.segments_segmenter
    }

    /// A copy of the ICU segmenter, as Unicode::Segmenter::clone() makes it.
    pub fn clone_segments_segmenter(&self) -> unicode::Segmenter {
        self.segments_segmenter
            .borrow()
            .as_ref()
            .expect("a Segments object has an ICU segmenter")
            .clone_segmenter()
    }

    pub fn segments_string(&self) -> Gc<PrimitiveString> {
        self.segments_string.get()
    }
}
