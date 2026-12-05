/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The completion of what a developer types into a console: the names that complete a global of a realm, or a property
//! of the object that a chain of names and periods before it leads to. LibWeb's C++ asks for it through the export at
//! the end of the module, for WebContent's console and for Internals.

use core::ffi::c_void;
use std::collections::HashSet;

use ak::Utf16FlyString;
use libjs_rust::api::{
    Gc, NativeFunction, Object, PropertyKey, Realm, StringObject, Utf16View, Value, Vm, call, utf16_from_wtf8,
    wrappable_of,
};

use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;
use crate::bindings::interface::with_temporary_execution_context;

unsafe extern "C" {
    /// Whether the implementation object of LibWeb's C++, given as its Bindings::Wrappable, is a NodeList or an
    /// HTMLCollection.
    fn web_html_wrappable_is_node_list_or_html_collection(wrappable: *mut c_void) -> bool;
}

// Enough for any list someone reads through, and a bound on the work for an object with a huge number of properties.
const MAX_MATCHES: usize = 1500;
const MAX_PROPERTIES_EXAMINED: usize = 100_000;

// https://tc39.es/ecma262/#prod-ReservedWord
const RESERVED_WORDS: [&str; 38] = [
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "debugger",
    "default",
    "delete",
    "do",
    "else",
    "enum",
    "export",
    "extends",
    "false",
    "finally",
    "for",
    "function",
    "if",
    "import",
    "in",
    "instanceof",
    "new",
    "null",
    "return",
    "super",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "var",
    "void",
    "while",
    "with",
    "yield",
];

fn is_identifier_code_point(code_point: char) -> bool {
    code_point.is_ascii_alphanumeric() || code_point == '_' || code_point == '$' || u32::from(code_point) >= 0x80
}

/// Whether the input ends inside a string, a template, or a comment, where what's typed isn't a name.
fn ends_inside_literal_or_comment(code_points: &[char]) -> bool {
    #[derive(PartialEq, Eq)]
    enum State {
        Code,
        SingleQuotedString,
        DoubleQuotedString,
        Template,
        LineComment,
        BlockComment,
    }

    let mut state = State::Code;
    let mut i = 0;
    while i < code_points.len() {
        let code_point = code_points[i];
        let next = code_points.get(i + 1).copied().unwrap_or('\0');

        match state {
            State::Code => {
                if code_point == '\'' {
                    state = State::SingleQuotedString;
                } else if code_point == '"' {
                    state = State::DoubleQuotedString;
                } else if code_point == '`' {
                    state = State::Template;
                } else if code_point == '/' && next == '/' {
                    state = State::LineComment;
                } else if code_point == '/' && next == '*' {
                    state = State::BlockComment;
                    i += 1;
                }
            }
            State::SingleQuotedString | State::DoubleQuotedString | State::Template => {
                if code_point == '\\' {
                    i += 1;
                } else if (state == State::SingleQuotedString && code_point == '\'')
                    || (state == State::DoubleQuotedString && code_point == '"')
                    || (state == State::Template && code_point == '`')
                {
                    state = State::Code;
                }
            }
            State::LineComment => {
                if code_point == '\n' {
                    state = State::Code;
                }
            }
            State::BlockComment => {
                if code_point == '*' && next == '/' {
                    state = State::Code;
                    i += 1;
                }
            }
        }
        i += 1;
    }

    state != State::Code
}

/// The value of the property of `base` named `name`, as reading it would produce, without running any page script: A
/// getter defined in script, or a proxy anywhere along the prototype chain, leaves the property unread.
fn read_property_without_running_script(vm: &Vm, base: Value, name: &[u8]) -> Option<Value> {
    if base.is_nullish() {
        return None;
    }

    let object = base.to_object(vm).ok()?;

    let key = PropertyKey::from(Utf16FlyString::from_utf16(&utf16_from_wtf8(name)?));
    let mut holder = Some(object);
    while let Some(object) = holder {
        if object.is_proxy_object() {
            return None;
        }

        if let Some(property) = object.internal_get_own_property(vm, &key).ok()? {
            if property.is_data_descriptor() {
                return Some(property.value.unwrap_or(Value::UNDEFINED));
            }

            let getter = property.get.flatten()?;
            if !getter.is::<NativeFunction>() {
                return None;
            }

            return call(vm, Value::from_object(getter), base, &[]).ok();
        }

        holder = object.internal_get_prototype_of(vm).ok()?;
    }

    None
}

/// The value of the global named `name`, read without running any page script.
fn read_global_without_running_script(vm: &Vm, realm: Gc<Realm>, name: &[u8]) -> Option<Value> {
    let declarative_record = realm.global_environment().declarative_record();
    let binding_name = Utf16FlyString::from_utf16(&utf16_from_wtf8(name)?);
    if declarative_record.bindings().contains(&binding_name) {
        return declarative_record.get_binding_value(vm, &binding_name, false).ok();
    }

    read_property_without_running_script(vm, Value::from_object(realm.global_object()), name)
}

/// The length of an object whose own keys include one per index, which listing its own keys would make every one of.
fn indexed_key_count(vm: &Vm, object: Gc<Object>) -> Option<f64> {
    let lists_index_keys = object.has_magical_length_property()
        || object.is_typed_array()
        || object.is::<StringObject>()
        || wrappable_of(&object).is_some_and(|wrappable| {
            // SAFETY: The object keeps its wrappable alive.
            unsafe { web_html_wrappable_is_node_list_or_html_collection(wrappable.as_ptr()) }
        });
    if !lists_index_keys {
        return None;
    }

    let length = read_property_without_running_script(vm, Value::from_object(object), b"length")?;
    if !length.is_number() {
        return None;
    }
    Some(length.as_f64())
}

fn is_array_index(name: &[u8]) -> bool {
    !name.is_empty() && name.iter().all(|byte| byte.is_ascii_digit())
}

fn first_byte(name: &[u8]) -> u8 {
    name.first().copied().unwrap_or(0)
}

/// The code points of the input, WTF-8 whose lone surrogates stay as they are. Bytes that are not WTF-8 turn into
/// U+FFFD.
fn code_points_of_input(input: &[u8]) -> Vec<u32> {
    let code_units = utf16_from_wtf8(input).unwrap_or_else(|| String::from_utf8_lossy(input).encode_utf16().collect());
    char::decode_utf16(code_units)
        .map(|code_point| code_point.map_or_else(|error| u32::from(error.unpaired_surrogate()), u32::from))
        .collect()
}

/// The WTF-8 of code points, where a lone surrogate takes three bytes.
fn wtf8_of_code_points(code_points: &[u32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(code_points.len());
    for &code_point in code_points {
        match char::from_u32(code_point) {
            Some(code_point) => bytes.extend_from_slice(code_point.encode_utf8(&mut [0; 4]).as_bytes()),
            None => bytes.extend_from_slice(&[
                0xE0 | ((code_point >> 12) & 0x0F) as u8,
                0x80 | ((code_point >> 6) & 0x3F) as u8,
                0x80 | (code_point & 0x3F) as u8,
            ]),
        }
    }
    bytes
}

/// The names that complete the input so far, each once, up to MAX_MATCHES of them.
#[derive(Default)]
struct Matches {
    names: Vec<Vec<u8>>,
    seen: HashSet<Vec<u8>>,
}

impl Matches {
    fn is_full(&self) -> bool {
        self.names.len() >= MAX_MATCHES
    }

    fn add(&mut self, name: Vec<u8>) {
        if !self.is_full() && !self.seen.contains(&name) {
            self.seen.insert(name.clone());
            self.names.push(name);
        }
    }
}

/// The names that complete the input, in the order a console lists them, and the end of the input that each replaces.
struct ConsoleInputCompletion {
    matches: Vec<Vec<u8>>,
    match_prop: Vec<u8>,
}

fn complete_console_input(vm: &Vm, realm: Gc<Realm>, input: &[u8]) -> Option<ConsoleInputCompletion> {
    // NB: The names are cut out of the input as it is, so that a lone surrogate in one still matches a property. Only
    //     finding where the names are looks at characters, where a lone surrogate counts as U+FFFD.
    let input_code_points = code_points_of_input(input);
    let code_points: Vec<char> = input_code_points
        .iter()
        .map(|&code_point| char::from_u32(code_point).unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect();

    if ends_inside_literal_or_comment(&code_points) {
        return None;
    }

    // The input ends with the name being typed, perhaps empty after a period, and before it, any names that lead to the
    // object whose properties complete it: "document.body.cla", e.g.
    let mut start = code_points.len();
    while start > 0 && is_identifier_code_point(code_points[start - 1]) {
        start -= 1;
    }
    let match_prop = wtf8_of_code_points(&input_code_points[start..]);

    // Exactly three periods before a name are a spread, as in "[...doc", which the name starts after.
    let follows_spread = |position: usize| {
        position >= 3
            && code_points[position - 1] == '.'
            && code_points[position - 2] == '.'
            && code_points[position - 3] == '.'
            && (position == 3 || code_points[position - 4] != '.')
    };

    let mut chain: Vec<Vec<u8>> = Vec::new();
    while start > 0 && code_points[start - 1] == '.' && !follows_spread(start) {
        let name_end = start - 1;
        let mut name_start = name_end;
        while name_start > 0 && is_identifier_code_point(code_points[name_start - 1]) {
            name_start -= 1;
        }

        // A period after anything but a name, as in "f().x" or "a[0].x", follows a value that only evaluating the input
        // can produce.
        if name_start == name_end {
            return None;
        }

        chain.insert(0, wtf8_of_code_points(&input_code_points[name_start..name_end]));
        start = name_start;
    }

    if chain.is_empty() && match_prop.is_empty() {
        return None;
    }

    let first_name = chain.first().unwrap_or(&match_prop);
    if first_byte(first_name).is_ascii_digit() {
        return None;
    }

    let mut object = Value::from_object(realm.global_object());
    for (i, name) in chain.iter().enumerate() {
        let value = if i == 0 {
            read_global_without_running_script(vm, realm, name)
        } else {
            read_property_without_running_script(vm, object, name)
        };
        match value {
            Some(value) if !value.is_nullish() => object = value,
            _ => return None,
        }
    }

    // A name typed starting in lowercase matches without regard to case, so "doc" finds "Document" as well.
    let matches_case_insensitively = first_byte(&match_prop).is_ascii_lowercase();
    let lowercase_match_prop = match_prop.to_ascii_lowercase();
    let matches_prop = |name: &[u8]| {
        if matches_case_insensitively {
            return name.to_ascii_lowercase().starts_with(&lowercase_match_prop);
        }
        name.starts_with(&match_prop)
    };

    let mut matches = Matches::default();

    let holder_object = object.to_object(vm).ok()?;

    let mut properties_examined = 0;
    let mut holder = Some(holder_object);
    while let Some(object) = holder {
        if matches.is_full() || object.is_proxy_object() {
            break;
        }

        // Listing the own keys of an object with more indices than the limit would make a key for each one first, and
        // an index never completes anyway, so its own keys are skipped. Its prototype still offers length.
        #[allow(clippy::cast_precision_loss, reason = "the limit is exactly representable")]
        let limit = MAX_PROPERTIES_EXAMINED as f64;
        if indexed_key_count(vm, object).is_some_and(|count| count > limit) {
            let Ok(prototype) = object.internal_get_prototype_of(vm) else {
                break;
            };
            holder = prototype;
            continue;
        }

        let Ok(keys) = object.internal_own_property_keys(vm) else {
            break;
        };

        properties_examined += keys.len();
        if properties_examined > MAX_PROPERTIES_EXAMINED {
            break;
        }

        for index in 0..keys.len() {
            let Some(key) = keys.get(index) else {
                continue;
            };
            if !key.is_string() {
                continue;
            }
            // An empty name completes nothing.
            let name = key.as_string().utf16_string_view().to_wtf8();
            if !name.is_empty() && !is_array_index(&name) && matches_prop(&name) {
                matches.add(name);
            }
        }

        let Ok(prototype) = object.internal_get_prototype_of(vm) else {
            break;
        };
        holder = prototype;
    }

    if chain.is_empty() {
        for binding in realm.global_environment().declarative_record().bindings() {
            let name = Utf16View::of_fly_string(&binding).to_wtf8();
            if matches_prop(&name) {
                matches.add(name);
            }
        }

        for reserved_word in RESERVED_WORDS {
            if reserved_word.as_bytes().starts_with(&match_prop) {
                matches.add(reserved_word.as_bytes().to_vec());
            }
        }
    }

    // Names that start in lowercase come first, then the typed name itself, then the rest without regard to case.
    let starts_in_uppercase = |name: &[u8]| first_byte(name).is_ascii_uppercase();
    let mut matches = matches.names;
    matches.sort_by(|a, b| {
        starts_in_uppercase(a)
            .cmp(&starts_in_uppercase(b))
            .then_with(|| (*b == match_prop).cmp(&(*a == match_prop)))
            .then_with(|| a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase()))
            .then_with(|| b.cmp(a))
    });

    Some(ConsoleInputCompletion { matches, match_prop })
}

/// Completes the console input, WTF-8 that `input` lends, in the realm of the settings object: calls `append_match` with
/// each match and then `set_match_prop` with the end of the input that each replaces, both as WTF-8 that keeps lone
/// surrogates and is lent for the call, and returns true, or returns false if the input ends in a way that nothing
/// completes.
///
/// # Safety
///
/// The callbacks must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_complete_console_input(
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
    input: ak::Span<'_, u8>,
    context: *mut c_void,
    append_match: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>),
    set_match_prop: unsafe extern "C" fn(*mut c_void, ak::Span<'_, u8>),
) -> bool {
    let vm = Vm::of_this_thread();
    let realm = CppEnvironmentSettingsObject::from_lent(settings).realm();
    let input = input.as_slice();
    let Some(completion) = with_temporary_execution_context(realm, || complete_console_input(vm, realm, input)) else {
        return false;
    };
    for name in &completion.matches {
        // SAFETY: Guaranteed by the caller, and the name outlives the call.
        unsafe { append_match(context, ak::Span::new(name.as_slice())) };
    }
    // SAFETY: Guaranteed by the caller, and the name outlives the call.
    unsafe { set_match_prop(context, ak::Span::new(completion.match_prop.as_slice())) };
    true
}
