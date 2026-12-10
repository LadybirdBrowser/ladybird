/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The fields of a date and time input: an input element in the Date, Month, Week, Time or Local Date and Time state.
//!
//! NB: Date and time inputs show their value as a row of fields, one for each component of the value, in the order
//!     and with the separators the user's locale uses. Each field is edited on its own with the keyboard, and the
//!     value only becomes non-empty once every field holds a number.
//!
//! C++ makes the container of the fields as it builds the shadow tree of the input, and hands each mousedown event at
//! it to rust_html_input_date_time_fields_mousedown(). The fields are the span elements among the children of the
//! container, in order, each holding one text node, and the text nodes between them are the separators.

use core::cell::Cell;
use core::cell::OnceCell;
use core::cell::RefCell;

use crate::dom::attributes::set_an_attribute_value;
use crate::dom::element_core::INPUT_TYPE_STATE_DATE;
use crate::dom::element_core::INPUT_TYPE_STATE_LOCAL_DATE_AND_TIME;
use crate::dom::element_core::INPUT_TYPE_STATE_MONTH;
use crate::dom::element_core::INPUT_TYPE_STATE_TIME;
use crate::dom::element_core::INPUT_TYPE_STATE_WEEK;
use crate::dom::hooks;
use crate::dom::hooks::CreatedElementName;
use crate::dom::hooks::DATE_TIME_PATTERN_DAY;
use crate::dom::hooks::DATE_TIME_PATTERN_HOUR;
use crate::dom::hooks::DATE_TIME_PATTERN_MINUTE;
use crate::dom::hooks::DATE_TIME_PATTERN_MONTH;
use crate::dom::hooks::DATE_TIME_PATTERN_SECOND;
use crate::dom::hooks::DATE_TIME_PATTERN_YEAR;
use crate::dom::hooks::DateTimePartKind;
use crate::dom::hooks::InputStep;
use crate::dom::node::NodeCell;
use crate::dom::node_core::NodeMember;
use crate::dom::node_interface::replace_all_data;
use crate::dom::node_objects::create_text;
use crate::dom::node_ref::NodeRef;
use crate::dom::pre_insert::PreInsertValidity;
use crate::dom::pre_insert::pre_insert;
use crate::dom::rare_extras::ensure_rare_extras;
use crate::dom::rare_extras::rare_extras;
use crate::dom::remove::remove_all_children;
use crate::dom::strings::BorrowedString;
use crate::dom::strings::StringField;
use crate::dom::strings::units_equal;
use crate::dom::strings::units_equal_ascii;
use crate::html::dates::is_leap_year;
use crate::html::focus::focused_area;
use crate::html::input_state;
use crate::html::presentational_hints::attribute_in_no_namespace;
use crate::html::text_control::TEXT_CONTROL_DIRTY_VALUE;
use crate::html::text_control::TEXT_CONTROL_USER_VALIDITY;
use crate::html::text_control::relevant_value_was_changed;
use crate::html::text_control::text_control_core;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

const MAXIMUM_YEAR: i32 = 275760;

// NB: A moment whose components all differ from each other, which tells the formatter's parts apart.
const SAMPLE_EPOCH_MILLISECONDS: f64 = 1793454965000.0; // 2026-10-31T13:56:05Z

const FIELD_STYLE: &str = "font-variant-numeric: tabular-nums; border-radius: 2px;";
const ACTIVE_FIELD_STYLE: &str =
    "font-variant-numeric: tabular-nums; border-radius: 2px; background-color: AccentColor; color: AccentColorText;";

/// The component of the value of a date and time input that a field holds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FieldKind {
    Year,
    Month,
    Day,
    Week,
    Hour,
    Minute,
    Second,
    DayPeriod,
}

/// A field of a date and time input: the component of the value it holds, and the number it holds, if any.
#[derive(Clone, Copy)]
struct Field {
    kind: FieldKind,
    value: Option<i32>,
}

/// The fields of a date and time input. No borrow of a RefCell here lasts across a DOM mutation, a hook or script.
pub(crate) struct DateTimeFields {
    /// The element of the shadow tree of the input that holds the fields, which C++ makes.
    container: NodeMember,
    fields: RefCell<Vec<Field>>,
    /// The names of the two day periods, for a morning and an afternoon hour, which a 12-hour clock shows.
    day_period_names: RefCell<Vec<ak::Utf16String>>,
    /// The value the fields show, or none where they must show the value of the input again.
    shown_value: RefCell<Option<ak::Utf16String>>,
    active_field: Cell<usize>,
    typed_digits: Cell<u8>,
    show_seconds: Cell<bool>,
}

impl Default for DateTimeFields {
    fn default() -> Self {
        Self {
            container: NodeMember::null(),
            fields: RefCell::default(),
            day_period_names: RefCell::default(),
            shown_value: RefCell::default(),
            active_field: Cell::default(),
            typed_digits: Cell::default(),
            show_seconds: Cell::default(),
        }
    }
}

/// The fields of a date and time input, which an input that never showed any keeps none of.
#[derive(Default)]
pub(crate) struct DateTimeFieldsField(OnceCell<Box<DateTimeFields>>);

// SAFETY: Visits the container in place, in memory that the input owns, which only this module writes while it lives,
//         never a finalizer or sweep callback.
unsafe impl libgc_api::Trace for DateTimeFieldsField {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        let Some(fields) = self.0.get() else {
            return;
        };
        // SAFETY: See above.
        unsafe { visitor.visit_owned_slots(&fields.container) };
    }
}

/// The fields of `input`, if it ever showed any.
fn state<'a>(input: NodeRef) -> Option<&'a DateTimeFields> {
    rare_extras(input)?
        .rarer()?
        .date_time_fields
        .0
        .get()
        .map(|fields| &**fields)
}

/// The container of the fields of `input`, if its shadow tree has one.
fn container(input: NodeRef) -> Option<NodeRef> {
    // SAFETY: The input keeps the container alive, see the Trace implementation above.
    state(input).and_then(|state| unsafe { NodeRef::from_member(&state.container) })
}

fn field_count(state: &DateTimeFields) -> usize {
    state.fields.borrow().len()
}

fn field(state: &DateTimeFields, index: usize) -> Field {
    state.fields.borrow()[index]
}

fn set_field_value(state: &DateTimeFields, index: usize, value: Option<i32>) {
    state.fields.borrow_mut()[index].value = value;
}

fn field_value(state: &DateTimeFields, kind: FieldKind) -> Option<i32> {
    state
        .fields
        .borrow()
        .iter()
        .find(|field| field.kind == kind)
        .and_then(|field| field.value)
}

fn has_field(state: &DateTimeFields, kind: FieldKind) -> bool {
    state.fields.borrow().iter().any(|field| field.kind == kind)
}

/// Whether `input` shows the fields of a date and time control.
pub(crate) fn has_fields(input: NodeRef) -> bool {
    state(input).is_some_and(|state| field_count(state) != 0)
}

fn current_year() -> i32 {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.as_secs());
    let mut days = seconds / 86400;
    let mut year = 1970;
    loop {
        let days_in_year = if is_leap_year(i64::from(year)) { 366 } else { 365 };
        if days < days_in_year {
            return year;
        }
        days -= days_in_year;
        year += 1;
    }
}

fn field_placeholder(kind: FieldKind) -> &'static str {
    match kind {
        FieldKind::Year => "yyyy",
        FieldKind::Month => "mm",
        FieldKind::Day => "dd",
        FieldKind::Week | FieldKind::Hour | FieldKind::Minute | FieldKind::Second | FieldKind::DayPeriod => "--",
    }
}

fn use_12_hour_clock(state: &DateTimeFields) -> bool {
    has_field(state, FieldKind::DayPeriod)
}

// NB: Fields the user filled in that do not make a value, because some are still empty or they name a day that does
//     not exist, describe input that cannot be converted to a valid string.
pub(crate) fn describe_bad_input(input: NodeRef) -> bool {
    let Some(state) = state(input) else {
        return false;
    };
    text_control_core(&input).value().is_empty() && state.fields.borrow().iter().any(|field| field.value.is_some())
}

fn field_minimum(state: &DateTimeFields, kind: FieldKind) -> i32 {
    match kind {
        FieldKind::Year | FieldKind::Month | FieldKind::Day | FieldKind::Week => 1,
        FieldKind::Hour => i32::from(use_12_hour_clock(state)),
        FieldKind::Minute | FieldKind::Second | FieldKind::DayPeriod => 0,
    }
}

fn field_maximum(state: &DateTimeFields, kind: FieldKind) -> i32 {
    match kind {
        FieldKind::Year => MAXIMUM_YEAR,
        FieldKind::Month => 12,
        // NB: A day the month does not have leaves the value empty, as the user may change the month next.
        FieldKind::Day => 31,
        FieldKind::Week => 53,
        FieldKind::Hour => {
            if use_12_hour_clock(state) {
                12
            } else {
                23
            }
        }
        FieldKind::Minute | FieldKind::Second => 59,
        FieldKind::DayPeriod => 1,
    }
}

fn is_ascii_whitespace_unit(unit: u16) -> bool {
    matches!(unit, 0x20 | 0x09 | 0x0A | 0x0B | 0x0C | 0x0D)
}

fn trim_ascii_whitespace(units: &[u16]) -> &[u16] {
    let start = units
        .iter()
        .position(|&unit| !is_ascii_whitespace_unit(unit))
        .unwrap_or(units.len());
    let end = units
        .iter()
        .rposition(|&unit| !is_ascii_whitespace_unit(unit))
        .map_or(start, |end| end + 1);
    &units[start..end]
}

/// The integer that all of `units` but leading and trailing ASCII whitespace spell, as AK's to_number<i32>() parses
/// it.
fn parse_integer(units: &[u16]) -> Option<i32> {
    let units = trim_ascii_whitespace(units);
    let (negative, digits) = match units.first() {
        Some(&unit) if unit == u16::from(b'-') => (true, &units[1..]),
        Some(&unit) if unit == u16::from(b'+') => (false, &units[1..]),
        _ => (false, units),
    };
    if digits.is_empty() {
        return None;
    }
    let mut value: i64 = 0;
    for &unit in digits {
        if !(u16::from(b'0')..=u16::from(b'9')).contains(&unit) {
            return None;
        }
        value = value * 10 + i64::from(unit - u16::from(b'0'));
        if value > i64::from(i32::MAX) + 1 {
            return None;
        }
    }
    i32::try_from(if negative { -value } else { value }).ok()
}

/// The floating-point number that all of `units` but leading and trailing ASCII whitespace spell, as AK's
/// to_number<double>() parses it: decimal, with an optional sign and exponent, and no infinity or NaN.
fn parse_double<T: Copy + Into<u16>>(units: &[T]) -> Option<f64> {
    let start = units
        .iter()
        .position(|&unit| !is_ascii_whitespace_unit(unit.into()))
        .unwrap_or(units.len());
    let end = units
        .iter()
        .rposition(|&unit| !is_ascii_whitespace_unit(unit.into()))
        .map_or(start, |end| end + 1);
    let units = &units[start..end];

    // OPTIMIZATION: A number short enough for the buffer, as a step is, is parsed without allocating.
    let mut buffer = [0u8; 32];
    let mut long_text = String::new();
    for (index, &unit) in units.iter().enumerate() {
        let byte = u8::try_from(unit.into())
            .ok()
            .filter(|byte| b"0123456789+-.eE".contains(byte))?;
        if let Some(slot) = buffer.get_mut(index) {
            *slot = byte;
        } else {
            if long_text.is_empty() {
                long_text.reserve(units.len());
                long_text.extend(buffer.iter().map(|&byte| char::from(byte)));
            }
            long_text.push(char::from(byte));
        }
    }
    if !long_text.is_empty() {
        return long_text.parse::<f64>().ok();
    }
    // NB: Every byte is ASCII, so the bytes are UTF-8.
    core::str::from_utf8(&buffer[..units.len()]).ok()?.parse::<f64>().ok()
}

fn want_seconds(main_thread: &MainThread<'_>, input: NodeRef) -> bool {
    let type_state = input_state::type_state(input);
    if type_state != INPUT_TYPE_STATE_TIME && type_state != INPUT_TYPE_STATE_LOCAL_DATE_AND_TIME {
        return false;
    }

    // NB: The value carries seconds when its time has more than hours and minutes.
    fn time_length<T: Copy + Into<u16>>(units: &[T]) -> usize {
        match units.iter().position(|&unit| unit.into() == u16::from(b'T')) {
            Some(separator) => units.len() - separator - 1,
            None => units.len(),
        }
    }
    let value = text_control_core(&input).value();
    let time_length = match value.as_units() {
        ak::Utf16StringUnits::Ascii(units) | ak::Utf16StringUnits::Latin1(units) => time_length(units),
        ak::Utf16StringUnits::Utf16(units) => time_length(units),
    };
    if time_length > 5 {
        return true;
    }

    // NB: A step that is not a whole number of minutes lets the user pick seconds.
    let element = input
        .read(main_thread)
        .as_element()
        .expect("an input element is an element");
    if let Some(step) = attribute_in_no_namespace(element, "step") {
        let parsed = match step.units() {
            ak::Utf16StringUnits::Ascii(units) | ak::Utf16StringUnits::Latin1(units) => parse_double(units),
            ak::Utf16StringUnits::Utf16(units) => parse_double(units),
        };
        if let Some(parsed) = parsed
            && parsed > 0.0
            && parsed % 60.0 != 0.0
        {
            return true;
        }
    }
    false
}

/// The parts of `units` between the occurrences of `separator`, without the empty ones, as AK's split_view() with
/// SplitBehavior::Nothing makes them.
fn split_dropping_empty<'a>(units: &'a [u16], separator: &[u16]) -> Vec<&'a [u16]> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut index = 0;
    while index + separator.len() <= units.len() {
        if &units[index..index + separator.len()] == separator {
            if index > start {
                parts.push(&units[start..index]);
            }
            index += separator.len();
            start = index;
        } else {
            index += 1;
        }
    }
    if units.len() > start {
        parts.push(&units[start..]);
    }
    parts
}

/// Appends `child`, a node no tree holds, to `parent`, a node of the shadow tree of an input.
fn append(main_thread: &mut MainThread<'_>, parent: NodeRef, child: NodeRef) {
    let validity = pre_insert(main_thread, child, parent, None, &[child]);
    debug_assert!(validity == PreInsertValidity::Valid, "the shadow tree takes the node");
}

/// A part of the row of fields: a field, or a separator.
enum Part {
    Field(FieldKind),
    Literal(ak::Utf16String),
}

fn field_kind_for_part(kind: DateTimePartKind) -> Option<FieldKind> {
    match kind {
        DateTimePartKind::Literal => None,
        DateTimePartKind::Year => Some(FieldKind::Year),
        DateTimePartKind::Month => Some(FieldKind::Month),
        DateTimePartKind::Day => Some(FieldKind::Day),
        DateTimePartKind::Hour => Some(FieldKind::Hour),
        DateTimePartKind::Minute => Some(FieldKind::Minute),
        DateTimePartKind::Second => Some(FieldKind::Second),
        DateTimePartKind::DayPeriod => Some(FieldKind::DayPeriod),
    }
}

/// Builds the fields of `input` in its container again, for its type and its value.
fn create(main_thread: &mut MainThread<'_>, input: NodeRef) {
    let state = state(input).expect("an input with a container of date and time fields keeps them");
    let container = container(input).expect("an input building date and time fields has a container for them");
    remove_all_children(main_thread, container, false);
    state.fields.borrow_mut().clear();
    state.day_period_names.borrow_mut().clear();
    state.active_field.set(0);
    state.typed_digits.set(0);
    state.show_seconds.set(want_seconds(main_thread, input));

    let mut parts = Vec::new();

    let type_state = input_state::type_state(input);
    if type_state == INPUT_TYPE_STATE_WEEK {
        parts.push(Part::Literal(ak::Utf16String::from_ascii(b"Week ")));
        parts.push(Part::Field(FieldKind::Week));
        parts.push(Part::Literal(ak::Utf16String::from_ascii(b", ")));
        parts.push(Part::Field(FieldKind::Year));
    } else {
        let mut pattern = 0;
        if type_state != INPUT_TYPE_STATE_TIME {
            pattern |= DATE_TIME_PATTERN_YEAR | DATE_TIME_PATTERN_MONTH;
            if type_state != INPUT_TYPE_STATE_MONTH {
                pattern |= DATE_TIME_PATTERN_DAY;
            }
        }
        if type_state == INPUT_TYPE_STATE_TIME || type_state == INPUT_TYPE_STATE_LOCAL_DATE_AND_TIME {
            pattern |= DATE_TIME_PATTERN_HOUR | DATE_TIME_PATTERN_MINUTE;
            if state.show_seconds.get() {
                pattern |= DATE_TIME_PATTERN_SECOND;
            }
        }

        // NB: The names of the two day periods, as the formatter writes them for a morning and an afternoon hour.
        let samples: &[f64] = if pattern & DATE_TIME_PATTERN_HOUR != 0 {
            &[SAMPLE_EPOCH_MILLISECONDS, 3600000.0, 13.0 * 3600000.0]
        } else {
            &[SAMPLE_EPOCH_MILLISECONDS]
        };
        for (sample, kind, value) in hooks::format_date_time_parts(main_thread, pattern, samples) {
            if sample != 0 {
                if kind == DateTimePartKind::DayPeriod {
                    state.day_period_names.borrow_mut().push(value);
                }
                continue;
            }
            match field_kind_for_part(kind) {
                Some(kind) => parts.push(Part::Field(kind)),
                None => parts.push(Part::Literal(value)),
            }
        }
    }

    let document = input.document();
    let has_day_period_names = state.day_period_names.borrow().len() == 2;
    for part in parts {
        let kind = match part {
            Part::Literal(literal) => {
                let text = create_text(main_thread, document, literal);
                append(main_thread, container, text);
                continue;
            }
            Part::Field(kind) => kind,
        };
        if kind == FieldKind::DayPeriod && !has_day_period_names {
            continue;
        }

        let element = hooks::create_html_element(main_thread, document, CreatedElementName::Span);
        let text = create_text(main_thread, document, ak::Utf16String::default());
        append(main_thread, element, text);
        append(main_thread, container, element);
        state.fields.borrow_mut().push(Field { kind, value: None });
    }

    *state.shown_value.borrow_mut() = None;
    update(main_thread, input);
}

/// Has the fields of `input` show its value, where it changed since they last showed it.
fn update(main_thread: &mut MainThread<'_>, input: NodeRef) {
    let Some(state) = state(input) else {
        return;
    };
    if state.container.get().is_none() {
        return;
    }

    // NB: Script and the picker change the value; the fields then show it. Fields the user is still filling in keep
    //     their numbers while the value stays empty.
    let value = text_control_core(&input).value();
    let shows_value = state
        .shown_value
        .borrow()
        .as_ref()
        .is_some_and(|shown_value| *shown_value == value);
    if !shows_value {
        // NB: Only a value from outside the fields decides whether they show seconds, so that clearing a field the
        //     user is editing does not build the fields again and lose what they typed into the others.
        if want_seconds(main_thread, input) != state.show_seconds.get() {
            create(main_thread, input);
            return;
        }

        *state.shown_value.borrow_mut() = Some(value.clone());
        state.typed_digits.set(0);
        let use_12_hour_clock = use_12_hour_clock(state);
        let mut fields = state.fields.borrow_mut();
        for field in fields.iter_mut() {
            field.value = None;
        }

        let mut set = |kind: FieldKind, value: Option<i32>| {
            for field in fields.iter_mut() {
                if field.kind == kind {
                    field.value = value;
                }
            }
        };

        // NB: The value is sanitized, so its components are where its type puts them.
        let units = value.to_utf16();
        let type_state = input_state::type_state(input);
        let (date_part, time_part): (&[u16], &[u16]) = match type_state {
            INPUT_TYPE_STATE_DATE | INPUT_TYPE_STATE_MONTH | INPUT_TYPE_STATE_WEEK => (&units, &[]),
            INPUT_TYPE_STATE_TIME => (&[], &units),
            INPUT_TYPE_STATE_LOCAL_DATE_AND_TIME => match units.iter().position(|&unit| unit == u16::from(b'T')) {
                Some(separator) => (&units[..separator], &units[separator + 1..]),
                None => (&[], &[]),
            },
            _ => unreachable!("only a date and time input shows date and time fields"),
        };

        if !date_part.is_empty() {
            if type_state == INPUT_TYPE_STATE_WEEK {
                let components = split_dropping_empty(date_part, &[u16::from(b'-'), u16::from(b'W')]);
                if components.len() == 2 {
                    set(FieldKind::Year, parse_integer(components[0]));
                    set(FieldKind::Week, parse_integer(components[1]));
                }
            } else {
                let components = split_dropping_empty(date_part, &[u16::from(b'-')]);
                if components.len() >= 2 {
                    set(FieldKind::Year, parse_integer(components[0]));
                    set(FieldKind::Month, parse_integer(components[1]));
                }
                if components.len() >= 3 {
                    set(FieldKind::Day, parse_integer(components[2]));
                }
            }
        }

        if !time_part.is_empty() {
            let components = split_dropping_empty(time_part, &[u16::from(b':')]);
            if components.len() >= 2 {
                let mut hour = parse_integer(components[0]);
                if let Some(value) = hour
                    && use_12_hour_clock
                {
                    set(FieldKind::DayPeriod, Some(i32::from(value >= 12)));
                    hour = Some(if value % 12 == 0 { 12 } else { value % 12 });
                }
                set(FieldKind::Hour, hour);
                set(FieldKind::Minute, parse_integer(components[1]));
            }
            if components.len() >= 3 {
                let seconds = components[2];
                set(FieldKind::Second, parse_integer(&seconds[..seconds.len().min(2)]));
            }
        }
    }

    update_elements(main_thread, input);
}

/// Has the elements of the fields of `input` show the numbers the fields hold, and which field is active.
fn update_elements(main_thread: &mut MainThread<'_>, input: NodeRef) {
    let Some(state) = state(input) else {
        return;
    };
    let Some(container) = container(input) else {
        return;
    };

    let is_focused = focused_area(main_thread, input.document()) == Some(input);
    let mut index = 0;
    let mut child = container.first_child();
    while let Some(element) = child {
        child = element.next_sibling();
        if !element.is_element() {
            continue;
        }
        if index >= field_count(state) {
            break;
        }
        let field = field(state, index);

        let text = match field.value {
            None => ak::Utf16String::from_ascii(field_placeholder(field.kind).as_bytes()),
            Some(value) if field.kind == FieldKind::DayPeriod => {
                state.day_period_names.borrow()[usize::try_from(value).expect("a day period is 0 or 1")].clone()
            }
            Some(value) if field.kind == FieldKind::Year => ak::Utf16String::from_utf8(&format!("{value:04}")),
            Some(value) => ak::Utf16String::from_utf8(&format!("{value:02}")),
        };

        let text_node = element.first_child().expect("a date and time field holds a text node");
        if !units_equal(text_node.read(main_thread).data().units(), text.as_units()) {
            // SAFETY: The string lives for the call.
            replace_all_data(main_thread, text_node, unsafe {
                BorrowedString::from_raw(text.raw_identity())
            });
        }

        let is_active = is_focused && index == state.active_field.get();
        let style = if is_active { ACTIVE_FIELD_STYLE } else { FIELD_STYLE };
        let has_style = attribute_in_no_namespace(
            element
                .read(main_thread)
                .as_element()
                .expect("a date and time field is an element"),
            "style",
        )
        .is_some_and(|value: &StringField| units_equal_ascii(value.units(), style));
        if !has_style {
            let local_name = ak::Utf16FlyString::from_utf8("style");
            set_an_attribute_value(
                main_thread,
                element,
                local_name.raw_identity(),
                ak::Utf16String::from_ascii(style.as_bytes()),
                0,
                0,
            );
        }
        index += 1;
    }
}

fn set_active_field(main_thread: &mut MainThread<'_>, input: NodeRef, index: usize) {
    let state = state(input).expect("an input with date and time fields keeps them");
    assert!(index < field_count(state));
    state.active_field.set(index);
    state.typed_digits.set(0);
    update_elements(main_thread, input);
}

// NB: Moving focus backwards into the input lands on its last field, so that the fields are reached in reverse.
pub(crate) fn activate_last_field(main_thread: &mut MainThread<'_>, input: NodeRef) {
    if let Some(state) = state(input) {
        let count = field_count(state);
        if count != 0 {
            set_active_field(main_thread, input, count - 1);
        }
    }
}

fn did_change(main_thread: &mut MainThread<'_>, input: NodeRef) {
    let state = state(input).expect("an input with date and time fields keeps them");
    let mut new_value = ak::Utf16String::default();

    let all_fields_filled = state.fields.borrow().iter().all(|field| field.value.is_some());
    if all_fields_filled && field_count(state) != 0 {
        let value_of = |kind: FieldKind| field_value(state, kind).unwrap_or(0);

        let mut hour = value_of(FieldKind::Hour);
        if use_12_hour_clock(state) {
            hour = (hour % 12) + if value_of(FieldKind::DayPeriod) == 1 { 12 } else { 0 };
        }
        let time = if has_field(state, FieldKind::Second) {
            format!(
                "{:02}:{:02}:{:02}",
                hour,
                value_of(FieldKind::Minute),
                value_of(FieldKind::Second)
            )
        } else {
            format!("{:02}:{:02}", hour, value_of(FieldKind::Minute))
        };

        let value = match input_state::type_state(input) {
            INPUT_TYPE_STATE_DATE => format!(
                "{:04}-{:02}-{:02}",
                value_of(FieldKind::Year),
                value_of(FieldKind::Month),
                value_of(FieldKind::Day)
            ),
            INPUT_TYPE_STATE_MONTH => format!("{:04}-{:02}", value_of(FieldKind::Year), value_of(FieldKind::Month)),
            INPUT_TYPE_STATE_WEEK => format!("{:04}-W{:02}", value_of(FieldKind::Year), value_of(FieldKind::Week)),
            INPUT_TYPE_STATE_TIME => time,
            INPUT_TYPE_STATE_LOCAL_DATE_AND_TIME => format!(
                "{:04}-{:02}-{:02}T{}",
                value_of(FieldKind::Year),
                value_of(FieldKind::Month),
                value_of(FieldKind::Day),
                time
            ),
            _ => unreachable!("only a date and time input shows date and time fields"),
        };

        // NB: Fields that do not make a valid value together, such as the 31st of a 30-day month, leave the value
        //     empty.
        new_value = input_state::sanitize_value(main_thread, input, ak::Utf16String::from_utf8(&value));
    }

    // NB: The fields already show the value they make, so it must not be parsed back into them.
    *state.shown_value.borrow_mut() = Some(new_value.clone());
    update_elements(main_thread, input);
    // AD-HOC: Whether the fields describe bad input changes which validity pseudo-classes match, even when the
    //         value stays empty.
    hooks::invalidate_style_after_validity_change(main_thread, input);
    commit_value(main_thread, input, new_value);
}

/// Sets the value of `input`, a date and time input, to `new_value`, which the user picked or typed, and fires the
/// events that a change the user commits fires.
///
/// Runs script, which can change `input` again.
fn commit_value(main_thread: &mut MainThread<'_>, input: NodeRef, new_value: ak::Utf16String) {
    let core = text_control_core(&input);
    if new_value == core.value() {
        return;
    }

    // then when the user changes the element's value
    core.set(TEXT_CONTROL_DIRTY_VALUE, true);
    core.replace_value(new_value);
    relevant_value_was_changed(main_thread, input);
    hooks::input_step(main_thread, input, InputStep::UpdateShadowTree, false);

    // the user agent must queue an element task on the user interaction task source
    hooks::input_step(main_thread, input, InputStep::UserInteractionDidChangeValue, false);

    // https://html.spec.whatwg.org/multipage/input.html#common-input-element-events
    // [...] any time the user commits the change, [...] set its user validity to true
    core.set(TEXT_CONTROL_USER_VALIDITY, true);
    hooks::invalidate_style_after_validity_change(main_thread, input);

    // and fire an event named change at the input element, with the bubbles attribute initialized to true.
    hooks::input_step(main_thread, input, InputStep::FireChangeEvent, false);
}

/// A key that edits the fields of a focused date and time input, as C++ maps the key code of a keydown event to it.
#[expect(dead_code, reason = "C++ constructs the variants")]
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DateTimeFieldKey {
    Tab,
    Left,
    Right,
    Home,
    End,
    Up,
    Down,
    Backspace,
    Delete,
    /// Any other key, which may type `code_point`.
    Other,
}

fn is_mutable(main_thread: &MainThread<'_>, input: NodeRef) -> bool {
    input_state::is_mutable(main_thread, input, input_state::facts(input_state::type_state(input)))
}

/// Edits the fields of `input`, which has the focus, for a press of `key`, which types `code_point`, and answers
/// whether the fields handled the key.
fn handle_key(
    main_thread: &mut MainThread<'_>,
    input: NodeRef,
    key: DateTimeFieldKey,
    has_command_modifier: bool,
    shift: bool,
    code_point: u32,
) -> bool {
    if !has_fields(input) {
        return false;
    }
    if has_command_modifier {
        return false;
    }

    let state = state(input).expect("an input with date and time fields keeps them");
    let field_count = field_count(state);
    let active = state.active_field.get();
    let move_to = |main_thread: &mut MainThread<'_>, index: usize| {
        set_active_field(main_thread, input, index);
        true
    };

    // NB: Tab moves between the fields before it moves focus away from the input.
    match key {
        DateTimeFieldKey::Tab => {
            if shift {
                if active > 0 {
                    return move_to(main_thread, active - 1);
                }
            } else if active + 1 < field_count {
                return move_to(main_thread, active + 1);
            }
            return false;
        }
        DateTimeFieldKey::Left => return move_to(main_thread, active.saturating_sub(1)),
        DateTimeFieldKey::Right => return move_to(main_thread, (active + 1).min(field_count - 1)),
        DateTimeFieldKey::Home => return move_to(main_thread, 0),
        DateTimeFieldKey::End => return move_to(main_thread, field_count - 1),
        _ => {}
    }

    let field = field(state, active);
    let minimum = field_minimum(state, field.kind);
    let maximum = field_maximum(state, field.kind);

    if key == DateTimeFieldKey::Up || key == DateTimeFieldKey::Down {
        if !is_mutable(main_thread, input) {
            return true;
        }
        let up = key == DateTimeFieldKey::Up;
        let value = match field.value {
            // NB: An empty year starts at the current one; other fields start at the end of their range.
            None if field.kind == FieldKind::Year => current_year(),
            None if up => minimum,
            None => maximum,
            Some(value) if up => {
                if value >= maximum {
                    minimum
                } else {
                    value + 1
                }
            }
            Some(value) => {
                if value <= minimum {
                    maximum
                } else {
                    value - 1
                }
            }
        };
        set_field_value(state, active, Some(value));
        state.typed_digits.set(0);
        did_change(main_thread, input);
        return true;
    }

    if key == DateTimeFieldKey::Backspace || key == DateTimeFieldKey::Delete {
        if !is_mutable(main_thread, input) {
            return true;
        }
        set_field_value(state, active, None);
        state.typed_digits.set(0);
        did_change(main_thread, input);
        return true;
    }

    if code_point == 0 || code_point < u32::from(b' ') {
        return false;
    }

    if !is_mutable(main_thread, input) {
        return true;
    }

    if field.kind == FieldKind::DayPeriod {
        // NB: A day period is chosen by the first letter of its name.
        let to_ascii_lowercase = |code_point: u32| {
            if (u32::from(b'A')..=u32::from(b'Z')).contains(&code_point) {
                code_point + 0x20
            } else {
                code_point
            }
        };
        let names = state.day_period_names.borrow().clone();
        for (index, name) in names.iter().enumerate() {
            let units = name.to_utf16();
            let Some(&first_unit) = units.first() else {
                continue;
            };
            let first = char::decode_utf16(units.iter().copied())
                .next()
                .and_then(Result::ok)
                .map_or(u32::from(first_unit), u32::from);
            if to_ascii_lowercase(first) == to_ascii_lowercase(code_point) {
                set_field_value(
                    state,
                    active,
                    Some(i32::try_from(index).expect("there are two day periods")),
                );
                did_change(main_thread, input);
                // NB: The change event can change the type of the input, which builds other fields or none.
                let active = state.active_field.get();
                if active + 1 < field_count_of(input) {
                    set_active_field(main_thread, input, active + 1);
                }
                return true;
            }
        }
        return true;
    }

    if (u32::from(b'0')..=u32::from(b'9')).contains(&code_point) {
        let digit = i32::try_from(code_point - u32::from(b'0')).expect("a digit fits");
        let maximum_digits = if field.kind == FieldKind::Year { 4 } else { 2 };

        let mut typed = digit;
        if state.typed_digits.get() > 0
            && let Some(value) = field.value
        {
            typed = value * 10 + digit;
        }
        if typed > maximum {
            // NB: A digit that would overflow the field starts the field over.
            typed = digit;
            state.typed_digits.set(0);
        }
        state.typed_digits.set(state.typed_digits.get() + 1);

        // NB: The field is done once no further digit could keep it in range.
        let is_complete = state.typed_digits.get() >= maximum_digits || i64::from(typed) * 10 > i64::from(maximum);
        set_field_value(
            state,
            active,
            Some(if is_complete { typed.max(minimum) } else { typed }),
        );

        if is_complete {
            state.typed_digits.set(0);
            if active + 1 < field_count {
                state.active_field.set(active + 1);
            }
        }
        did_change(main_thread, input);
        return true;
    }

    // NB: A separator ends the field being typed into.
    if state.typed_digits.get() > 0 {
        if let Some(value) = field.value {
            set_field_value(state, active, Some(value.max(minimum)));
        }
        state.typed_digits.set(0);
        if active + 1 < field_count {
            state.active_field.set(active + 1);
        }
        did_change(main_thread, input);
    }
    true
}

fn field_count_of(input: NodeRef) -> usize {
    state(input).map_or(0, field_count)
}

/// Has `input` show its date and time fields in `container`, a new element of its shadow tree, for C++, which builds
/// the shadow tree.
///
/// # Safety
///
/// The nodes must be live, the input a date and time input, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_create_date_time_fields(input: &NodeCell, container: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The nodes are live.
    let (input, container) = unsafe {
        (
            NodeRef::from_cell(input, &main_thread),
            NodeRef::from_cell(container, &main_thread),
        )
    };
    let rarer = ensure_rare_extras(&mut main_thread, input).ensure_rarer();
    let state = rarer.date_time_fields.0.get_or_init(Box::default);
    state.container.set(Some(container.pointer()));
    create(&mut main_thread, input);
}

/// Forgets the date and time fields of `input`, whose shadow tree is gone, for C++.
///
/// # Safety
///
/// The input must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_forget_date_time_fields(input: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The input is live.
    let input = unsafe { NodeRef::from_cell(input, &main_thread) };
    if let Some(state) = state(input) {
        state.container.set(None);
        state.fields.borrow_mut().clear();
    }
}

/// The container of the date and time fields of `input`, if its shadow tree has one, for C++.
///
/// # Safety
///
/// The input must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_date_time_fields_container(input: &NodeCell) -> Option<&NodeCell> {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The input is live.
    let this = unsafe { NodeRef::from_cell(input, &main_thread) };
    // SAFETY: The input keeps the container alive, for as long as the caller makes no call into C++.
    container(this).map(|container| unsafe { &*core::ptr::from_ref(container.cell()) })
}

/// Has the date and time fields of `input` show its value, for C++, which updates its shadow tree.
///
/// # Safety
///
/// The input must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_update_date_time_fields(input: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The input is live.
    let input = unsafe { NodeRef::from_cell(input, &main_thread) };
    update(&mut main_thread, input);
}

/// Builds the date and time fields of `input` again where its step attribute changed whether they show seconds.
///
/// NB: A step that is not a whole number of minutes adds a seconds field to a time input, and one that is takes it
///     away.
///
/// # Safety
///
/// The input must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_update_date_time_fields_for_step(input: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The input is live.
    let input = unsafe { NodeRef::from_cell(input, &main_thread) };
    if let Some(state) = state(input)
        && state.container.get().is_some()
        && want_seconds(&main_thread, input) != state.show_seconds.get()
    {
        create(&mut main_thread, input);
    }
}

/// Has the date and time fields of `input` show that it received the focus, or lost it where `focused` is false. A
/// focus that lands on the input starts at its first field, unless `keep_active_field` says that a click picked the
/// field it lands on.
///
/// # Safety
///
/// The input must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_date_time_fields_focus_changed(
    input: &NodeCell,
    focused: bool,
    keep_active_field: bool,
) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The input is live.
    let input = unsafe { NodeRef::from_cell(input, &main_thread) };
    if !has_fields(input) {
        return;
    }
    let state = state(input).expect("an input with date and time fields keeps them");
    // NB: Focus starts at the first field, unless a click picked the field it lands on.
    if focused && !keep_active_field {
        state.active_field.set(0);
    }
    state.typed_digits.set(0);
    update_elements(&mut main_thread, input);
}

/// Edits the date and time fields of `input`, which has the focus, for a press of `key`, which types `code_point`,
/// with a modifier key held where `has_command_modifier` (Ctrl, Alt or Super) and `shift` say so, and answers whether
/// the fields handled the key, for C++.
///
/// # Safety
///
/// The input must be live, and the call must be made on the main thread. Runs script.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_handle_date_time_field_key(
    input: &NodeCell,
    key: DateTimeFieldKey,
    has_command_modifier: bool,
    shift: bool,
    code_point: u32,
) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The input is live.
    let input = unsafe { NodeRef::from_cell(input, &main_thread) };
    handle_key(&mut main_thread, input, key, has_command_modifier, shift, code_point)
}

/// Activates the date and time field of `input` that a mousedown event at `target`, a node of the container of its
/// fields, pressed, for C++.
///
/// # Safety
///
/// The nodes must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_date_time_fields_mousedown(input: &NodeCell, target: Option<&NodeCell>) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The input is live.
    let input = unsafe { NodeRef::from_cell(input, &main_thread) };
    let Some(target) = target else {
        return;
    };
    // SAFETY: The target is live.
    let target = unsafe { NodeRef::from_cell(target, &main_thread) };
    let Some(container) = container(input) else {
        return;
    };

    // NB: A field is an element child of the container, and the event targets it or its text.
    let field_element = if target.parent() == Some(container) {
        target
    } else if target.parent().and_then(NodeRef::parent) == Some(container) {
        target.parent().expect("the target has a parent")
    } else {
        return;
    };
    if !field_element.is_element() {
        return;
    }

    let mut index = 0;
    let mut child = container.first_child();
    while let Some(node) = child {
        if node == field_element {
            break;
        }
        if node.is_element() {
            index += 1;
        }
        child = node.next_sibling();
    }
    if index < field_count_of(input) {
        set_active_field(&mut main_thread, input, index);
    }
}

/// Sets the value of `input`, a date and time input, to the string whose raw word is `value`, a reference that passes
/// to the callee, which the user picked in the date picker and the value sanitization algorithm sanitized, as a change
/// the user commits, for C++.
///
/// # Safety
///
/// The input must be live, the word must be that of a live string, and the call must be made on the main thread. Runs
/// script.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_input_commit_date_time_value(input: &NodeCell, value: usize) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The input is live.
    let input = unsafe { NodeRef::from_cell(input, &main_thread) };
    // SAFETY: Guaranteed by the caller.
    let value = unsafe { ak::Utf16String::from_raw_owned(value) };
    commit_value(&mut main_thread, input, value);
}

/// Has the date and time fields of `input` show its value again, as setting or resetting the value does, which
/// replaces what the user typed into them, even where the value stays the same.
pub(crate) fn forget_shown_value(input: NodeRef) {
    if let Some(state) = state(input) {
        *state.shown_value.borrow_mut() = None;
    }
}
