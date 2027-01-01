/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::{Cell, RefCell};

use ak::Utf16String;
use libgc_api::Trace;
use libsnapshot_rust::{Loader, Refusal, Snapshot, SnapshotField, Wire, Writer};

use crate::gc::class::{ExternalMemorySize, Finalize, GcCell, define_cell};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::{Must, ThrowCompletionOr};
use crate::runtime::intl::intl_object::{IntlObject, ResolutionOptionDescriptor};
use crate::runtime::object::MayInterfereWithIndexedPropertyAccess;
use crate::runtime::primitive_string::PrimitiveString;
use crate::runtime::property_key::PropertyKey;
use crate::runtime::realm::Realm;
use crate::unicode::intl::{self as unicode, Inclusive, SegmenterGranularity};
use crate::utf16::Utf16View;

/// 19 Segmenter Objects, https://tc39.es/ecma402/#segmenter-objects
#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "Intl.Segmenter")]
pub struct Segmenter {
    base: Object,
    #[gc(untraced)]
    #[snapshot("[[Locale]]")]
    locale: RefCell<Utf16String>, // [[Locale]]
    #[gc(untraced)]
    #[snapshot("[[SegmenterGranularity]]")]
    segmenter_granularity: Cell<SegmenterGranularity>, // [[SegmenterGranularity]]

    // Non-standard. Stores the ICU segmenter for the Intl object's segmentation options.
    #[gc(untraced)]
    #[snapshot("ICU segmenter")]
    segmenter: RefCell<Option<unicode::Segmenter>>,
}

define_cell!(
    Segmenter,
    Object,
    extends: [Object],
    finalize: finalize,
    external_memory_size: external_memory_size
);

impl Finalize for Segmenter {
    fn finalize(&self) {
        drop(self.segmenter.replace(None));
    }
}

impl ExternalMemorySize for Segmenter {
    fn external_memory_size(&self) -> usize {
        self.segmenter
            .borrow()
            .as_ref()
            .map_or(0, unicode::Segmenter::memory_size)
    }
}

/// What is enough to make an ICU segmenter again. Who has it gives it its text.
#[derive(Snapshot)]
struct LocaleAndGranularity {
    #[snapshot("locale")]
    locale: Utf16String,
    #[snapshot("granularity")]
    granularity: SegmenterGranularity,
}

impl SnapshotField for unicode::Segmenter {
    fn wire() -> Wire {
        LocaleAndGranularity::wire()
    }

    fn write(&self, writer: &mut Writer<'_>) {
        let (locale, granularity) = (self.locale().clone(), self.segmenter_granularity());
        LocaleAndGranularity { locale, granularity }.write(writer);
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        let LocaleAndGranularity { locale, granularity } = LocaleAndGranularity::read(loader)?;
        Ok(Self::create(locale, granularity))
    }
}

impl Segmenter {
    pub fn new(vm: &Vm, realm: Gc<Realm>, prototype: Gc<Object>) -> Segmenter {
        Segmenter {
            base: Object::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                Some(prototype),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
            locale: RefCell::default(),
            segmenter_granularity: Cell::new(SegmenterGranularity::Grapheme),
            segmenter: RefCell::new(None),
        }
    }

    pub fn locale(&self) -> Utf16String {
        self.locale.borrow().clone()
    }

    pub fn set_locale(&self, locale: Utf16String) {
        self.locale.replace(locale);
    }

    pub fn segmenter_granularity(&self) -> SegmenterGranularity {
        self.segmenter_granularity.get()
    }

    pub fn set_segmenter_granularity(&self, segmenter_granularity: Utf16View<'_>) {
        self.segmenter_granularity
            .set(unicode::segmenter_granularity_from_string(segmenter_granularity));
    }

    pub fn segmenter_granularity_string(&self) -> &'static str {
        unicode::segmenter_granularity_to_string(self.segmenter_granularity.get())
    }

    /// A copy of the ICU segmenter, as Unicode::Segmenter::clone() makes it.
    pub fn clone_segmenter(&self) -> unicode::Segmenter {
        self.segmenter
            .borrow()
            .as_ref()
            .expect("the Intl.Segmenter constructor creates the ICU segmenter")
            .clone_segmenter()
    }

    pub fn set_segmenter(&self, vm: &Vm, segmenter: unicode::Segmenter) {
        vm.heap().did_allocate_external_memory(segmenter.memory_size());
        // NB: LibGC keeps the external memory sizes of old cells until their cards get dirty.
        // SAFETY: The cell is live and of the heap of this thread.
        unsafe { libgc_api::member::remember(self) };
        self.segmenter.replace(Some(segmenter));
    }
}

impl IntlObject for Segmenter {
    // 19.2.3 Internal slots, https://tc39.es/ecma402/#sec-intl.segmenter-internal-slots
    fn relevant_extension_keys(&self) -> &'static [&'static str] {
        // The value of the [[RelevantExtensionKeys]] internal slot is « ».
        &[]
    }

    // 19.2.3 Internal slots, https://tc39.es/ecma402/#sec-intl.segmenter-internal-slots
    fn resolution_option_descriptors(&self) -> Vec<ResolutionOptionDescriptor> {
        // The value of the [[ResolutionOptionDescriptors]] internal slot is « ».
        Vec::new()
    }
}

// 19.7.1 CreateSegmentDataObject ( segmenter, string, startIndex, endIndex ), https://tc39.es/ecma402/#sec-createsegmentdataobject
/// `segmenter` is the ICU segmenter of the Segments object or Segment Iterator, which is only borrowed between the
/// allocations this makes.
pub fn create_segment_data_object(
    vm: &Vm,
    segmenter: &RefCell<Option<unicode::Segmenter>>,
    string: Gc<PrimitiveString>,
    start_index: usize,
    end_index: usize,
) -> ThrowCompletionOr<Gc<Object>> {
    let realm = vm.current_realm().expect("CreateSegmentDataObject runs in a realm");
    let names = &NAMES;

    // 1. Let len be the length of string.
    let length = string.length_in_utf16_code_units();

    // 2. Assert: startIndex ≥ 0.
    // NOTE: This is always true because the type is size_t.

    // 3. Assert: endIndex ≤ len.
    assert!(end_index <= length);

    // 4. Assert: startIndex < endIndex.
    assert!(start_index < end_index);

    // 5. Let result be OrdinaryObjectCreate(%Object.prototype%).
    let result = Object::create(vm, realm, Some(realm.object_prototype()));
    let create_data_property = |property: &PropertyKey, value: Value| {
        result.create_data_property_or_throw(vm, property, value).must();
    };

    // 6. Let segment be the substring of string from startIndex to endIndex.

    // 7. Perform ! CreateDataPropertyOrThrow(result, "segment", segment).
    let segment = PrimitiveString::create_from_substring(vm, string, start_index, end_index - start_index);
    create_data_property(&names.segment, Value::from_string(segment));

    // 8. Perform ! CreateDataPropertyOrThrow(result, "index", 𝔽(startIndex)).
    create_data_property(&names.index, Value::from_f64(start_index as f64));

    // 9. Perform ! CreateDataPropertyOrThrow(result, "input", string).
    create_data_property(&names.input, Value::from_string(string));

    // 10. Let granularity be segmenter.[[SegmenterGranularity]].
    let (granularity, is_current_boundary_word_like) = {
        let segmenter = segmenter.borrow();
        let segmenter = segmenter
            .as_ref()
            .expect("a Segments object and a Segment Iterator have an ICU segmenter");
        (
            segmenter.segmenter_granularity(),
            segmenter.is_current_boundary_word_like(),
        )
    };

    // 11. If granularity is "word", then
    if granularity == SegmenterGranularity::Word {
        // a. Let isWordLike be a Boolean value indicating whether the segment in string is "word-like" according to locale segmenter.[[Locale]].
        let is_word_like = is_current_boundary_word_like;

        // b. Perform ! CreateDataPropertyOrThrow(result, "isWordLike", isWordLike).
        create_data_property(&names.isWordLike, Value::from_bool(is_word_like));
    }

    // 12. Return result.
    Ok(result)
}

/// The direction FindBoundary searches in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Before,
    After,
}

// 19.8.1 FindBoundary ( segmenter, string, startIndex, direction ), https://tc39.es/ecma402/#sec-findboundary
pub fn find_boundary(
    segmenter: &mut unicode::Segmenter,
    string: Gc<PrimitiveString>,
    start_index: usize,
    direction: Direction,
) -> usize {
    // 1. Let len be the length of string.
    let length = string.length_in_utf16_code_units();

    // 2. Assert: startIndex < len.
    assert!(start_index < length);

    // 3. Let locale be segmenter.[[Locale]].
    // 4. Let granularity be segmenter.[[SegmenterGranularity]].

    // 5. If direction is before, then
    if direction == Direction::Before {
        // a. Search string for the last segmentation boundary that is preceded by at most startIndex code units from
        //    the beginning, using locale locale and text element granularity granularity.
        let boundary = segmenter.previous_boundary(start_index, Inclusive::Yes);

        // b. If a boundary is found, return the count of code units in string preceding it.
        // c. Return 0.
        return boundary.unwrap_or(0);
    }

    // 6. Assert: direction is after.
    // 7. Search string for the first segmentation boundary that follows the code unit at index startIndex, using locale
    //    locale and text element granularity granularity.
    let boundary = segmenter.next_boundary(start_index, Inclusive::No);

    // 8. If a boundary is found, return the count of code units in string preceding it.
    // 9. Return len.
    boundary.unwrap_or(length)
}
