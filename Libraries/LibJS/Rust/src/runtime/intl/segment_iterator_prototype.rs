/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::intl::segment_iterator::SegmentIterator;
use crate::runtime::intl::segmenter::{Direction, create_segment_data_object, find_boundary};
use crate::runtime::iterator::create_iterator_result_object;
use crate::runtime::native_function::raw_native;
use crate::runtime::object::define_prototype;
use crate::runtime::prototype_object::typed_this_object;
use crate::runtime::realm::Realm;
use crate::runtime::static_properties::{method, static_property_table, string};
use crate::utf16::Utf16View;

// 19.6.2 The %IntlSegmentIteratorPrototype% Object, https://tc39.es/ecma402/#sec-%intlsegmentiteratorprototype%-object
define_prototype!(SegmentIteratorPrototype, prototype: |vm, realm| realm.intrinsics().iterator_prototype(vm));

impl SegmentIteratorPrototype {
    fn initialize(object: &Object, vm: &Vm, _realm: Gc<Realm>) {
        object.define_static_properties(
            vm,
            static_property_table!([
                // 19.6.2.2 %IntlSegmentIteratorPrototype% [ %Symbol.toStringTag% ], https://tc39.es/ecma402/#sec-%intlsegmentiteratorprototype%.%symbol.tostringtag%
                string("@@toStringTag", "Segmenter String Iterator"),
                method("next", raw_native!(SegmentIteratorPrototype::next), 0),
            ]),
        );
    }

    // 19.6.2.1 %IntlSegmentIteratorPrototype%.next ( ), https://tc39.es/ecma402/#sec-%intlsegmentiteratorprototype%.next
    fn next(vm: &Vm) -> ThrowCompletionOr<Value> {
        let realm = vm.current_realm().expect("a built-in function runs in a realm");

        // 1. Let iterator be the this value.
        // 2. Perform ? RequireInternalSlot(iterator, [[IteratingSegmenter]]).
        let iterator = typed_this_object::<SegmentIterator>(vm, "SegmentIterator")?;

        // 3. Let segmenter be iterator.[[IteratingSegmenter]].
        let segmenter = iterator.iterating_segmenter();

        // 4. Let string be iterator.[[IteratedString]].
        let string = iterator.iterated_string();
        let string_view = Utf16View::of_string(&string);

        // 5. Let startIndex be iterator.[[IteratedStringNextSegmentCodeUnitIndex]].
        let start_index = iterator.iterated_string_next_segment_code_unit_index();

        // 6. Let len be the length of string.
        let length = string_view.length_in_code_units();

        // 7. If startIndex ≥ len, then
        if start_index >= length {
            // a. Return CreateIterResultObject(undefined, true).
            return Ok(Value::from_object(create_iterator_result_object(
                vm,
                realm,
                Value::UNDEFINED,
                true,
            )));
        }

        // 8. Let endIndex be FindBoundary(segmenter, string, startIndex, after).
        let end_index = find_boundary(
            segmenter
                .borrow_mut()
                .as_mut()
                .expect("a Segment Iterator has an ICU segmenter"),
            string_view,
            start_index,
            Direction::After,
        );

        // 9. Set iterator.[[IteratedStringNextSegmentCodeUnitIndex]] to endIndex.
        // NOTE: This is already handled by LibUnicode.

        // 10. Let segmentData be CreateSegmentDataObject(segmenter, string, startIndex, endIndex).
        let segment_data = create_segment_data_object(
            vm,
            segmenter,
            iterator.segments().segments_primitive_string(),
            string_view,
            start_index,
            end_index,
        )?;

        // 11. Return CreateIterResultObject(segmentData, false).
        Ok(Value::from_object(create_iterator_result_object(
            vm,
            realm,
            Value::from_object(segment_data),
            false,
        )))
    }
}
