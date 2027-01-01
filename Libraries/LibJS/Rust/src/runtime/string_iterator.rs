/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;

use ak::Utf16String;
use ak::unicode_utils::encode_utf16_surrogate_pair;
use libgc_api::Trace;
use libsnapshot_rust::{Loader, Refusal, Snapshot};

use crate::gc::class::{GcCell, define_cell};
use crate::gc::defer_gc::DeferGc;
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::member::Member;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::object::{MayInterfereWithIndexedPropertyAccess, NewElements};
use crate::runtime::primitive_string::PrimitiveString;
use crate::runtime::realm::Realm;
use crate::runtime::string_prototype::primitive_string_code_point_at;
use crate::snapshot::expect;
use crate::utf16::Utf16View;

/// The iterator String.prototype[@@iterator] returns, which steps through the code points of `string`. `position` is
/// the code unit offset of the next code point.
#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "StringIterator", after = StringIterator::check_loaded)]
pub struct StringIterator {
    base: Object,
    #[snapshot("string")]
    pub(crate) string: Member<PrimitiveString>,
    #[snapshot("position")]
    pub(crate) position: Cell<u32>,
}

define_cell!(StringIterator, Object, extends: [Object]);

impl StringIterator {
    fn check_loaded(&self, _: &mut Loader<'_>) -> Result<(), Refusal> {
        let length = self.string.get().length_in_utf16_code_units();
        expect(
            self.position.get() as usize <= length,
            "a string iterator is behind the end of its string",
        )
    }

    pub fn create(vm: &Vm, realm: Gc<Realm>, string: Gc<PrimitiveString>) -> Gc<StringIterator> {
        realm.create_object(vm, |_| StringIterator {
            base: Object::new_with_prototype(
                vm,
                Self::CLASS,
                realm,
                Some(realm.intrinsics().string_iterator_prototype()),
                MayInterfereWithIndexedPropertyAccess::No,
            ),
            string: Member::new(string),
            position: Cell::new(0),
        })
    }

    /// The remaining code units and the number of array elements they will produce.
    #[inline]
    fn remaining(string: &PrimitiveString, start: usize) -> (Utf16View<'_>, usize) {
        let view = string
            .utf16_string_view()
            .substring_view(start, string.length_in_utf16_code_units() - start);
        (view, view.as_ak_view().length_in_code_points())
    }

    /// Collect all remaining code points of an unobservable iteration into
    /// an empty array. No getters or iterator methods can run while filling it.
    pub(crate) fn fill_array(vm: &Vm, array: &Object, string: Gc<PrimitiveString>, start: usize) {
        debug_assert_eq!(array.indexed_array_like_size(), 0);
        DeferGc::scope(vm, |defer_gc| {
            array.replace_indexed_elements(Self::elements(vm, defer_gc, string, start));
        });
    }

    /// Append to a nonempty packed array without making an intermediate
    /// array. The caller has checked that its new size will fit in u32.
    pub(crate) fn append_to_array(vm: &Vm, array: &Object, string: Gc<PrimitiveString>) {
        let start = array.indexed_array_like_size();
        DeferGc::scope(vm, |_| {
            let (view, count) = Self::remaining(&string, 0);
            if count == view.length_in_code_units() {
                let characters = view
                    .code_units()
                    .map(|unit| Value::from_string(PrimitiveString::create_from_code_unit(vm, unit)));
                array.splice_indexed_elements(start, 0, characters);
            } else {
                array.splice_indexed_elements(start, 0, Self::characters(vm, string, 0, count));
            }
        });
    }

    /// The count lets us fill a new packed buffer before exposing it to
    /// the collector, without checking each character for a write barrier.
    pub(crate) fn elements(vm: &Vm, defer_gc: &DeferGc<'_>, string: Gc<PrimitiveString>, start: usize) -> NewElements {
        let (view, count) = Self::remaining(&string, start);
        if count == view.length_in_code_units() {
            return NewElements::from_code_units(vm, defer_gc, view);
        }
        NewElements::from_values(vm, defer_gc, Self::characters(vm, string, start, count))
    }

    fn characters(
        vm: &Vm,
        string: Gc<PrimitiveString>,
        start: usize,
        count: usize,
    ) -> impl ExactSizeIterator<Item = Value> {
        let mut position = start as u32;
        (0..count).map(move |_| {
            let (character, next) = Self::step_at(vm, string, position).expect("one step per code point");
            position = next;
            character
        })
    }

    /// The next code point or None at the end. Since the string cannot grow, an
    /// iterator at the end stays exhausted.
    pub fn step(&self, vm: &Vm) -> Option<Value> {
        let (value, position) = Self::step_at(vm, self.string.get(), self.position.get())?;
        self.position.set(position);
        Some(value)
    }

    /// The value and next code unit offset for an iterator kept in
    /// registers or in a StringIterator object.
    pub(crate) fn step_at(vm: &Vm, string: Gc<PrimitiveString>, position: u32) -> Option<(Value, u32)> {
        let length = string.length_in_utf16_code_units() as u32;
        if position == length {
            return None;
        }

        let point = primitive_string_code_point_at(&string, position as usize);
        if let Ok(unit) = u16::try_from(point) {
            let value = Value::from_string(PrimitiveString::create_from_code_unit(vm, unit));
            return Some((value, position + 1));
        }
        let (lead, trail) = encode_utf16_surrogate_pair(point);
        let value = Value::from_utf16_string(vm, Utf16String::from_utf16(&[lead, trail]));
        Some((value, position + 2))
    }
}
