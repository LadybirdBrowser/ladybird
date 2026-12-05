/*
 * Copyright (c) 2025, Altomani Gianluca <altomanigianluca@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The autofill processing model of the autocomplete attribute of input, select and textarea elements.
//! https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#autofill-processing-model

use ak::Utf16StringUnits;

use crate::dom::element_core::INPUT_TYPE_STATE_HIDDEN;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::strings::units_slice;
use crate::html::input_state::type_state;
use crate::html::microsyntaxes::is_ascii_whitespace;
use crate::html::presentational_hints::attribute;
use crate::html::presentational_hints::equals_ignoring_case;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// Whether the autocomplete attribute of `element` wears the autofill anchor mantle, rather than the autofill
/// expectation mantle.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#autofill-anchor-mantle
fn wears_the_autofill_anchor_mantle(element: NodeRef) -> bool {
    // On an input element whose type attribute is in the Hidden state, the autocomplete attribute wears the autofill
    // anchor mantle. In all other cases, it wears the autofill expectation mantle.
    element.class_id() == NodeClassId::HTMLInputElement && type_state(element) == INPUT_TYPE_STATE_HIDDEN
}

/// The code unit of `units` at `index`.
fn unit_at(units: Utf16StringUnits<'_>, index: usize) -> u16 {
    match units {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => u16::from(units[index]),
        Utf16StringUnits::Utf16(units) => units[index],
    }
}

/// The number of code units of `units`.
fn length_of(units: Utf16StringUnits<'_>) -> usize {
    match units {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => units.len(),
        Utf16StringUnits::Utf16(units) => units.len(),
    }
}

/// The tokens of `value` split on ASCII whitespace.
/// https://infra.spec.whatwg.org/#split-on-ascii-whitespace
fn split_on_ascii_whitespace(value: Utf16StringUnits<'_>) -> Vec<Utf16StringUnits<'_>> {
    let length = length_of(value);
    let mut tokens = Vec::new();
    let mut start = 0;
    for index in 0..=length {
        if index != length && !is_ascii_whitespace(unit_at(value, index)) {
            continue;
        }
        if index > start {
            tokens.push(units_slice(value, start, index));
        }
        start = index + 1;
    }
    tokens
}

/// Prepends `token`, converted to ASCII lowercase where `lowercase` is set, and a U+0020 SPACE character to `value`.
fn prepend_token(value: &mut Vec<u16>, token: Utf16StringUnits<'_>, lowercase: bool) {
    let mut prefix: Vec<u16> = (0..length_of(token))
        .map(|index| {
            let unit = unit_at(token, index);
            match lowercase && (u16::from(b'A')..=u16::from(b'Z')).contains(&unit) {
                true => unit + 0x20,
                false => unit,
            }
        })
        .collect();
    prefix.push(u16::from(b' '));
    value.splice(0..0, prefix);
}

/// The code units of the ASCII string `ascii`.
fn ascii_units(ascii: &str) -> Utf16StringUnits<'_> {
    Utf16StringUnits::Ascii(ascii.as_bytes())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Category {
    Off,
    Automatic,
    Normal,
    Contact,
    Credential,
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#determine-a-field's-category
fn determine_a_field_category(field: Utf16StringUnits<'_>) -> Option<Category> {
    const TABLE: &[(&str, Category)] = &[
        ("off", Category::Off),
        ("on", Category::Automatic),
        ("name", Category::Normal),
        ("honorific-prefix", Category::Normal),
        ("given-name", Category::Normal),
        ("additional-name", Category::Normal),
        ("family-name", Category::Normal),
        ("honorific-suffix", Category::Normal),
        ("nickname", Category::Normal),
        ("organization-title", Category::Normal),
        ("username", Category::Normal),
        ("new-password", Category::Normal),
        ("current-password", Category::Normal),
        ("one-time-code", Category::Normal),
        ("organization", Category::Normal),
        ("street-address", Category::Normal),
        ("address-line1", Category::Normal),
        ("address-line2", Category::Normal),
        ("address-line3", Category::Normal),
        ("address-level4", Category::Normal),
        ("address-level3", Category::Normal),
        ("address-level2", Category::Normal),
        ("address-level1", Category::Normal),
        ("country", Category::Normal),
        ("country-name", Category::Normal),
        ("postal-code", Category::Normal),
        ("cc-name", Category::Normal),
        ("cc-given-name", Category::Normal),
        ("cc-additional-name", Category::Normal),
        ("cc-family-name", Category::Normal),
        ("cc-number", Category::Normal),
        ("cc-exp", Category::Normal),
        ("cc-exp-month", Category::Normal),
        ("cc-exp-year", Category::Normal),
        ("cc-csc", Category::Normal),
        ("cc-type", Category::Normal),
        ("transaction-currency", Category::Normal),
        ("transaction-amount", Category::Normal),
        ("language", Category::Normal),
        ("bday", Category::Normal),
        ("bday-day", Category::Normal),
        ("bday-month", Category::Normal),
        ("bday-year", Category::Normal),
        ("sex", Category::Normal),
        ("url", Category::Normal),
        ("photo", Category::Normal),
        ("tel", Category::Contact),
        ("tel-country-code", Category::Contact),
        ("tel-national", Category::Contact),
        ("tel-area-code", Category::Contact),
        ("tel-local", Category::Contact),
        ("tel-local-prefix", Category::Contact),
        ("tel-local-suffix", Category::Contact),
        ("tel-extension", Category::Contact),
        ("email", Category::Contact),
        ("impp", Category::Contact),
        ("webauthn", Category::Credential),
    ];

    // 1. If the field is not an ASCII case-insensitive match for one of the tokens given in the first column of the
    //    following table, then return null.
    // 2. Return the value of the cell in the second column of that row.
    TABLE
        .iter()
        .find(|(token, _)| equals_ignoring_case(field, token))
        .map(|&(_, category)| category)
}

/// The one of `strings` that `token` is an ASCII case-insensitive match for, if any.
fn canonicalized<'a>(token: Utf16StringUnits<'_>, strings: &[&'a str]) -> Option<&'a str> {
    strings
        .iter()
        .copied()
        .find(|string| equals_ignoring_case(token, string))
}

/// What the autofill processing model gives an element that the rest of LibWeb reads.
struct AutofillDetails {
    /// The IDL-exposed autofill value.
    value: Vec<u16>,
    /// Whether the non-autofill credential type is "webauthn", rather than null.
    credential_type_is_webauthn: bool,
}

impl AutofillDetails {
    /// 31. Default: Set the element's IDL-exposed autofill value to the empty string, and its autofill hint set and
    ///     autofill scope to empty.
    fn default() -> Self {
        // NB: Steps 32 to 34 set the autofill field name, which nothing reads, so they are not run.
        Self {
            value: Vec::new(),
            credential_type_is_webauthn: false,
        }
    }
}

/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#autofill-processing-model
/// NB: Only the IDL-exposed autofill value and the non-autofill credential type are kept, as nothing reads the autofill
///     hint set, the autofill scope or the autofill field name.
fn autofill_processing_model(main_thread: &MainThread<'_>, element: NodeRef) -> AutofillDetails {
    let html_element = element.read(main_thread).as_element().expect("the node is an element");

    // 1. If the element has no autocomplete attribute, then jump to the step labeled default.
    let Some(autocomplete) = attribute(html_element, "autocomplete") else {
        return AutofillDetails::default();
    };

    // 2. Let tokens be the result of splitting the attribute's value on ASCII whitespace.
    let tokens = split_on_ascii_whitespace(autocomplete.units());

    // 3. If tokens is empty, then jump to the step labeled default.
    if tokens.is_empty() {
        return AutofillDetails::default();
    }

    // 4. Let index be the index of the last token in tokens.
    let mut index = tokens.len() - 1;

    // 5. Let field be the indexth token in tokens.
    let field = tokens[index];

    // 6. Let category be the result of determining a field's category given field.
    // 7. If category is null, then jump to the step labeled default.
    let Some(mut category) = determine_a_field_category(field) else {
        return AutofillDetails::default();
    };

    // 8. If category is Off or Automatic, and either tokens's size is greater than 1 or the element's autocomplete
    //    attribute is wearing the autofill anchor mantle, then jump to the step labeled default.
    if matches!(category, Category::Off | Category::Automatic)
        && (tokens.len() > 1 || wears_the_autofill_anchor_mantle(element))
    {
        return AutofillDetails::default();
    }

    // 9. If category is Off, set the element's autofill field name to the string "off", set its autofill hint set to
    //    empty, and set its IDL-exposed autofill value to the string "off". Then, return.
    // 10. If category is Automatic, set the element's autofill field name to the string "on", set its autofill hint
    //     set to empty, and set its IDL-exposed autofill value to the string "on". Then, return.
    let keyword = match category {
        Category::Off => Some("off"),
        Category::Automatic => Some("on"),
        _ => None,
    };
    if let Some(keyword) = keyword {
        return AutofillDetails {
            value: keyword.bytes().map(u16::from).collect(),
            credential_type_is_webauthn: false,
        };
    }

    // 11. Let scope tokens be an empty list.
    // 12. Let hint tokens be an empty set.
    // NB: Nothing reads the autofill scope or the autofill hint set, see above.

    // 13. Let credential type be null.
    let mut credential_type_is_webauthn = false;

    // 14. Let IDL value have the same value as field.
    // AD-HOC: Lowercasing is not mentioned in the spec, but required to pass all WPT tests.
    let mut idl_value = Vec::new();
    prepend_token(&mut idl_value, field, true);
    idl_value.pop();

    // 25. Done: Set the element's autofill hint set to hint tokens.
    // 26. Set the element's non-autofill credential type to credential type.
    // 27. Set the element's autofill scope to scope tokens.
    // 28. Set the element's autofill field name to field.
    // 29. Set the element's IDL-exposed autofill value to IDL value.
    // 30. Return.
    let done = |idl_value: Vec<u16>, credential_type_is_webauthn: bool| AutofillDetails {
        value: idl_value,
        credential_type_is_webauthn,
    };

    // 15. If category is Credential and the indexth token in tokens is an ASCII case-insensitive match for "webauthn",
    //     then run the substeps that follow:
    if category == Category::Credential && equals_ignoring_case(tokens[index], "webauthn") {
        // 1. Set credential type to "webauthn".
        credential_type_is_webauthn = true;

        // 2. If the indexth token in tokens is the first entry, then skip to the step labeled done.
        if index == 0 {
            return done(idl_value, credential_type_is_webauthn);
        }

        // 3. Decrement index by one.
        index -= 1;

        // 4. Set category to the result of determining a field's category given the indexth token in tokens.
        // 5. If category is not Normal and category is not Contact, then jump to the step labeled default.
        match determine_a_field_category(tokens[index]) {
            Some(new_category @ (Category::Normal | Category::Contact)) => category = new_category,
            _ => return AutofillDetails::default(),
        }

        // 6. Set IDL value to the concatenation of the indexth token in tokens, a U+0020 SPACE character, and the
        //    previous value of IDL value.
        prepend_token(&mut idl_value, tokens[index], false);
    }

    // 16. If the indexth token in tokens is the first entry, then skip to the step labeled done.
    if index == 0 {
        return done(idl_value, credential_type_is_webauthn);
    }

    // 17. Decrement index by one.
    index -= 1;

    // 18. If category is Contact and the indexth token in tokens is an ASCII case-insensitive match for one of the
    //     strings in the following list:
    //     - "home"
    //     - "work"
    //     - "mobile"
    //     - "fax"
    //     - "pager"
    //     then:
    let contact = match category {
        Category::Contact => canonicalized(tokens[index], &["home", "work", "mobile", "fax", "pager"]),
        _ => None,
    };
    if let Some(contact) = contact {
        // 1. Let contact be the matching string from the list above.
        // 2. Insert contact at the start of scope tokens.
        // 3. Add contact to hint tokens.
        // 4. Let IDL value be the concatenation of contact, a U+0020 SPACE character, and the previous value of IDL
        //    value.
        prepend_token(&mut idl_value, ascii_units(contact), false);

        // 5. If the indexth entry in tokens is the first entry, then skip to the step labeled done.
        if index == 0 {
            return done(idl_value, credential_type_is_webauthn);
        }

        // 6. Decrement index by one.
        index -= 1;
    }

    // 19. If the indexth token in tokens is an ASCII case-insensitive match for one of the strings in the following
    //     list:
    //     - "shipping"
    //     - "billing"
    //     then:
    if let Some(mode) = canonicalized(tokens[index], &["shipping", "billing"]) {
        // 1. Let mode be the matching string from the list above.
        // 2. Insert mode at the start of scope tokens.
        // 3. Add mode to hint tokens.
        // 4. Let IDL value be the concatenation of mode, a U+0020 SPACE character, and the previous value of IDL value.
        prepend_token(&mut idl_value, ascii_units(mode), false);

        // 5. If the indexth entry in tokens is the first entry, then skip to the step labeled done.
        if index == 0 {
            return done(idl_value, credential_type_is_webauthn);
        }

        // 6. Decrement index by one.
        index -= 1;
    }

    // 20. If the indexth entry in tokens is not the first entry, then jump to the step labeled default.
    if index != 0 {
        return AutofillDetails::default();
    }

    // 21. If the first eight characters of the indexth token in tokens are not an ASCII case-insensitive match for the
    //     string "section-", then jump to the step labeled default.
    let token = tokens[index];
    if length_of(token) < 8 || !equals_ignoring_case(units_slice(token, 0, 8), "section-") {
        return AutofillDetails::default();
    }

    // 22. Let section be the indexth token in tokens, converted to ASCII lowercase.
    // 23. Insert section at the start of scope tokens.
    // 24. Let IDL value be the concatenation of section, a U+0020 SPACE character, and the previous value of IDL value.
    prepend_token(&mut idl_value, token, true);

    done(idl_value, credential_type_is_webauthn)
}

/// The autocomplete IDL attribute of `element`, an input, select or textarea element, on getting. Runs no script.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#dom-fe-autocomplete
pub(crate) fn autocomplete(main_thread: &MainThread<'_>, element: NodeRef) -> ak::Utf16String {
    // The autocomplete IDL attribute, on getting, must return the element's IDL-exposed autofill value, and on setting,
    // must reflect the content attribute of the same name.
    ak::Utf16String::from_utf16(&autofill_processing_model(main_thread, element).value)
}

/// Whether the non-autofill credential type of `element`, an input, select or textarea element, is "webauthn". Runs no
/// script.
/// https://html.spec.whatwg.org/multipage/form-control-infrastructure.html#non-autofill-credential-type
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_autocomplete_credential_type_is_webauthn(element: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    autofill_processing_model(&main_thread, element).credential_type_is_webauthn
}
