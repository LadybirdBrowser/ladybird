/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;

use libgc_api::Trace;
use libsnapshot_rust::{Refusal, Snapshot};

use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::member::RecordedCell;
use crate::layout::value::Value;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::primitive_string::PrimitiveString;
use crate::runtime::regexp_constructor::RegExpConstructor;
use crate::runtime::value::same_value;
use crate::snapshot::expect;

const PAREN_COUNT: usize = 9;

/// The captured ranges of a match that the legacy static properties record: those of $1 through $9, and that of the
/// last capture group, which can be past $9.
#[derive(Clone, Copy)]
pub struct LegacyCaptureSlots {
    starts: [i32; PAREN_COUNT],
    ends: [i32; PAREN_COUNT],
    last_paren: (i32, i32),
}

impl LegacyCaptureSlots {
    /// `slot(2 * group)` and `slot(2 * group + 1)` are the start and end of each of the `group_count` capture groups, or
    /// -1 for a group that did not participate.
    pub fn new(group_count: usize, slot: impl Fn(usize) -> i32) -> Self {
        let mut captures = Self {
            starts: [-1; PAREN_COUNT],
            ends: [-1; PAREN_COUNT],
            last_paren: (-1, -1),
        };
        for index in 0..group_count.min(PAREN_COUNT) {
            captures.starts[index] = slot((index + 1) * 2);
            captures.ends[index] = slot((index + 1) * 2 + 1);
        }
        if group_count > 0 {
            captures.last_paren = (slot(group_count * 2), slot(group_count * 2 + 1));
        }
        captures
    }
}

// https://github.com/tc39/proposal-regexp-legacy-features#regexp
// The %RegExp% intrinsic object, which is the builtin RegExp constructor, has the following additional internal slots:
// [[RegExpInput]]
// [[RegExpLastMatch]]
// [[RegExpLastParen]]
// [[RegExpLeftContext]]
// [[RegExpRightContext]]
// [[RegExpParen1]] ... [[RegExpParen9]]
// NB: Every match updates these, and few pages read them. So the slots after [[RegExpInput]] are kept as ranges of the
//     string that was matched, and each read makes its string.
#[derive(Trace)]
pub struct RegExpLegacyStaticProperties {
    input: RecordedCell<Option<Gc<PrimitiveString>>>,
    /// The string that was matched, or None if the slots kept as ranges of it are empty.
    match_source: RecordedCell<Option<Gc<PrimitiveString>>>,
    #[gc(untraced)]
    last_match_start: Cell<usize>,
    #[gc(untraced)]
    last_match_end: Cell<usize>,
    #[gc(untraced)]
    captures: Cell<LegacyCaptureSlots>,
}

/// The slots in a page that is saved.
#[derive(Snapshot)]
pub struct SavedLegacyStaticProperties {
    #[snapshot("[[RegExpInput]]")]
    input: Option<Gc<PrimitiveString>>,
    #[snapshot("string that was matched")]
    match_source: Option<Gc<PrimitiveString>>,
    #[snapshot("range of [[RegExpLastMatch]]")]
    last_match: (usize, usize),
    /// Those of $1 through $9, and the last one.
    #[snapshot("ranges of captures")]
    captures: Vec<(i32, i32)>,
}

/// One of the getters of RegExpLegacyStaticProperties.
pub type LegacyStaticPropertyGetter = fn(&RegExpLegacyStaticProperties, &Vm) -> Option<Gc<PrimitiveString>>;

/// One of the setters of RegExpLegacyStaticProperties.
pub type LegacyStaticPropertySetter = fn(&RegExpLegacyStaticProperties, Gc<PrimitiveString>);

impl Default for RegExpLegacyStaticProperties {
    fn default() -> Self {
        Self {
            input: RecordedCell::new(None),
            match_source: RecordedCell::new(None),
            last_match_start: Cell::new(0),
            last_match_end: Cell::new(0),
            captures: Cell::new(LegacyCaptureSlots::new(0, |_| -1)),
        }
    }
}

impl RegExpLegacyStaticProperties {
    pub fn input(&self, _vm: &Vm) -> Option<Gc<PrimitiveString>> {
        self.input.get()
    }

    pub fn dollar_1(&self, vm: &Vm) -> Option<Gc<PrimitiveString>> {
        self.paren(vm, 0)
    }

    pub fn dollar_2(&self, vm: &Vm) -> Option<Gc<PrimitiveString>> {
        self.paren(vm, 1)
    }

    pub fn dollar_3(&self, vm: &Vm) -> Option<Gc<PrimitiveString>> {
        self.paren(vm, 2)
    }

    pub fn dollar_4(&self, vm: &Vm) -> Option<Gc<PrimitiveString>> {
        self.paren(vm, 3)
    }

    pub fn dollar_5(&self, vm: &Vm) -> Option<Gc<PrimitiveString>> {
        self.paren(vm, 4)
    }

    pub fn dollar_6(&self, vm: &Vm) -> Option<Gc<PrimitiveString>> {
        self.paren(vm, 5)
    }

    pub fn dollar_7(&self, vm: &Vm) -> Option<Gc<PrimitiveString>> {
        self.paren(vm, 6)
    }

    pub fn dollar_8(&self, vm: &Vm) -> Option<Gc<PrimitiveString>> {
        self.paren(vm, 7)
    }

    pub fn dollar_9(&self, vm: &Vm) -> Option<Gc<PrimitiveString>> {
        self.paren(vm, 8)
    }

    pub fn set_input(&self, input: Gc<PrimitiveString>) {
        self.input.set(Some(input));
    }

    pub fn invalidate(&self) {
        self.input.set(None);
        self.match_source.set(None);
    }

    /// What to save of the slots, unless they are as they are in a new realm.
    pub fn saved(&self) -> Option<SavedLegacyStaticProperties> {
        let (input, match_source) = (self.input.get(), self.match_source.get());
        // NB: Once the slots are invalidated, the ranges are still those of the match before that.
        let of_no_match = Self::default();
        let ranges = if match_source.is_some() { self } else { &of_no_match };
        let LegacyCaptureSlots {
            starts,
            ends,
            last_paren,
        } = ranges.captures.get();
        (input.is_some() || match_source.is_some()).then(|| SavedLegacyStaticProperties {
            input,
            match_source,
            last_match: (ranges.last_match_start.get(), ranges.last_match_end.get()),
            captures: starts.into_iter().zip(ends).chain([last_paren]).collect(),
        })
    }

    pub fn load(&self, saved: SavedLegacyStaticProperties) -> Result<(), Refusal> {
        let length = saved
            .match_source
            .map_or(0, |source| source.length_in_utf16_code_units());
        let (start, end) = saved.last_match;
        let is_within_string = |&(start, end): &(i32, i32)| {
            (start, end) == (-1, -1) || (0 <= start && start <= end && end as usize <= length)
        };
        expect(
            start <= end && end <= length && saved.captures.iter().all(is_within_string),
            "a match is out of the bounds of its string",
        )?;
        expect(saved.captures.len() == PAREN_COUNT + 1, "a match has too few captures")?;
        self.input.set(saved.input);
        self.match_source.set(saved.match_source);
        self.last_match_start.set(start);
        self.last_match_end.set(end);
        self.captures.set(LegacyCaptureSlots {
            starts: core::array::from_fn(|index| saved.captures[index].0),
            ends: core::array::from_fn(|index| saved.captures[index].1),
            last_paren: saved.captures[PAREN_COUNT],
        });
        Ok(())
    }

    pub fn last_match(&self, vm: &Vm) -> Option<Gc<PrimitiveString>> {
        let match_source = self.match_source.get()?;
        let (start, end) = (self.last_match_start.get(), self.last_match_end.get());
        Some(PrimitiveString::create_from_substring(
            vm,
            match_source,
            start,
            end - start,
        ))
    }

    pub fn last_paren(&self, vm: &Vm) -> Option<Gc<PrimitiveString>> {
        self.capture(vm, self.captures.get().last_paren)
    }

    pub fn left_context(&self, vm: &Vm) -> Option<Gc<PrimitiveString>> {
        let match_source = self.match_source.get()?;
        let end = self.last_match_start.get();
        Some(PrimitiveString::create_from_substring(vm, match_source, 0, end))
    }

    pub fn right_context(&self, vm: &Vm) -> Option<Gc<PrimitiveString>> {
        let match_source = self.match_source.get()?;
        let start = self.last_match_end.get();
        let length = match_source.length_in_utf16_code_units() - start;
        Some(PrimitiveString::create_from_substring(vm, match_source, start, length))
    }

    fn paren(&self, vm: &Vm, index: usize) -> Option<Gc<PrimitiveString>> {
        let captures = self.captures.get();
        self.capture(vm, (captures.starts[index], captures.ends[index]))
    }

    /// The string of a capture group, which is the empty string for a group that did not participate.
    fn capture(&self, vm: &Vm, (start, end): (i32, i32)) -> Option<Gc<PrimitiveString>> {
        let match_source = self.match_source.get()?;
        if start < 0 || end < 0 {
            return Some(vm.empty_string());
        }
        Some(PrimitiveString::create_from_substring(
            vm,
            match_source,
            start as usize,
            (end - start) as usize,
        ))
    }
}

// GetLegacyRegExpStaticProperty( C, thisValue, internalSlotName ), https://github.com/tc39/proposal-regexp-legacy-features#getlegacyregexpstaticproperty-c-thisvalue-internalslotname-
pub fn get_legacy_regexp_static_property(
    vm: &Vm,
    constructor: Gc<RegExpConstructor>,
    this_value: Value,
    property_getter: LegacyStaticPropertyGetter,
) -> ThrowCompletionOr<Value> {
    // 1. Assert C is an object that has an internal slot named internalSlotName.

    // 2. If SameValue(C, thisValue) is false, throw a TypeError exception.
    if !same_value(Value::from_object(constructor), this_value) {
        return vm.throw_completion(
            ErrorKind::TypeError,
            ErrorType::GetLegacyRegExpStaticPropertyThisValueMismatch,
            &[],
        );
    }

    // 3. Let val be the value of the internal slot of C named internalSlotName.
    let value = property_getter(constructor.legacy_static_properties(), vm);

    // 4. If val is empty, throw a TypeError exception.
    // NOTE: The spec says to throw here, but all major browsers return "" instead.
    let Some(value) = value else {
        return Ok(Value::from_string(vm.empty_string()));
    };

    // 5. Return val.
    Ok(Value::from_string(value))
}

// SetLegacyRegExpStaticProperty( C, thisValue, internalSlotName, val ), https://github.com/tc39/proposal-regexp-legacy-features#setlegacyregexpstaticproperty-c-thisvalue-internalslotname-val-
pub fn set_legacy_regexp_static_property(
    vm: &Vm,
    constructor: Gc<RegExpConstructor>,
    this_value: Value,
    property_setter: LegacyStaticPropertySetter,
    value: Value,
) -> ThrowCompletionOr<()> {
    // 1. Assert C is an object that has an internal slot named internalSlotName.

    // 2. If SameValue(C, thisValue) is false, throw a TypeError exception.
    if !same_value(Value::from_object(constructor), this_value) {
        return vm.throw_completion(
            ErrorKind::TypeError,
            ErrorType::SetLegacyRegExpStaticPropertyThisValueMismatch,
            &[],
        );
    }

    // 3. Let strVal be ? ToString(val).
    let string_value = value.to_utf16_string(vm)?;

    // 4. Set the value of the internal slot of C named internalSlotName to strVal.
    property_setter(
        constructor.legacy_static_properties(),
        PrimitiveString::create(vm, string_value),
    );

    Ok(())
}

// UpdateLegacyRegExpStaticProperties ( C, S, startIndex, endIndex, capturedValues ), https://github.com/tc39/proposal-regexp-legacy-features#updatelegacyregexpstaticproperties--c-s-startindex-endindex-capturedvalues-

pub fn update_legacy_regexp_static_properties(
    constructor: Gc<RegExpConstructor>,
    string: Gc<PrimitiveString>,
    start_index: usize,
    end_index: usize,
    captures: &LegacyCaptureSlots,
) {
    assert!(start_index <= end_index);
    assert!(end_index <= string.length_in_utf16_code_units());

    let legacy_static_properties = constructor.legacy_static_properties();
    legacy_static_properties.input.set(Some(string));
    legacy_static_properties.match_source.set(Some(string));
    legacy_static_properties.last_match_start.set(start_index);
    legacy_static_properties.last_match_end.set(end_index);
    legacy_static_properties.captures.set(*captures);
}

// InvalidateLegacyRegExpStaticProperties ( C ), https://github.com/tc39/proposal-regexp-legacy-features#invalidatelegacyregexpstaticproperties--c
pub fn invalidate_legacy_regexp_static_properties(constructor: Gc<RegExpConstructor>) {
    // 1. Assert: C is an Object that has a [[RegExpInput]] internal slot.

    // 2. Set the value of the following internal slots of C to empty:
    constructor.legacy_static_properties().invalidate();
}
