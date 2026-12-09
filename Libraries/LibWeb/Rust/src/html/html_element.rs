/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The IDL attributes of HTMLElement that read and write content attributes: translate, dir, hidden, draggable,
//! spellcheck, writingSuggestions, autocapitalize and autocorrect, and the states of elements they are built on.
//! https://html.spec.whatwg.org/multipage/dom.html#htmlelement
//!
//! Also the contentEditable, isContentEditable and accessKeyLabel IDL attributes, the click() method, and the computed
//! heading levels of heading elements.
//!
//! Whether an element is editable or an editing host is C++'s, which the spellcheck getter reaches through a hook.

use ak::Utf16StringUnits;

use crate::dom::attributes::remove_an_attribute_by_name;
use crate::dom::attributes::set_an_attribute_value;
use crate::dom::editability;
use crate::dom::element::Element;
use crate::dom::element_core::INPUT_TYPE_STATE_EMAIL;
use crate::dom::element_core::INPUT_TYPE_STATE_PASSWORD;
use crate::dom::element_core::INPUT_TYPE_STATE_URL;
use crate::dom::element_kind_facts::HTML_ELEMENT_IS_AUTOCAPITALIZE_AND_AUTOCORRECT_INHERITING;
use crate::dom::element_kind_facts::ladybird_html_element_categories;
use crate::dom::hooks;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::prefix::CONTENT_EDITABLE_STATE_FALSE;
use crate::dom::prefix::CONTENT_EDITABLE_STATE_INHERIT;
use crate::dom::prefix::CONTENT_EDITABLE_STATE_PLAINTEXT_ONLY;
use crate::dom::prefix::CONTENT_EDITABLE_STATE_TRUE;
use crate::dom::strings::BorrowedString;
use crate::dom::strings::units_equal_ascii;
use crate::html::form_controls::is_disabled_form_control;
use crate::html::form_owner::form_owner;
use crate::html::form_owner::is_form_associated_custom_element;
use crate::html::microsyntaxes::parse_non_negative_integer_units;
use crate::html::presentational_hints::attribute;
use crate::html::presentational_hints::equals_ignoring_case;
use crate::stage::MainThread;

crate::stage::main_thread_ffi_entries!(without_host);

/// The IDL attributes of HTMLElement of type boolean that are implemented here.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HTMLElementBooleanMember {
    /// https://html.spec.whatwg.org/multipage/dom.html#dom-translate
    Translate,
    /// https://html.spec.whatwg.org/multipage/dnd.html#dom-draggable
    Draggable,
    /// https://html.spec.whatwg.org/multipage/interaction.html#dom-spellcheck
    Spellcheck,
    /// https://html.spec.whatwg.org/multipage/interaction.html#dom-autocorrect
    Autocorrect,
}

/// The IDL attributes of HTMLElement of type DOMString that are implemented here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HTMLElementStringMember {
    /// https://html.spec.whatwg.org/multipage/dom.html#dom-dir
    Dir,
    /// https://html.spec.whatwg.org/multipage/interaction.html#dom-writingsuggestions
    WritingSuggestions,
    /// https://html.spec.whatwg.org/multipage/interaction.html#attr-autocapitalize
    Autocapitalize,
}

/// What the hidden IDL attribute answers.
/// https://html.spec.whatwg.org/multipage/interaction.html#dom-hidden
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hidden {
    UntilFound,
    Boolean(bool),
}

/// A value the hidden IDL attribute is set to.
/// https://html.spec.whatwg.org/multipage/interaction.html#dom-hidden
pub enum HiddenValue {
    Boolean(bool),
    Double(f64),
    String(ak::Utf16String),
    Null,
}

/// The translation mode of an element.
/// https://html.spec.whatwg.org/multipage/dom.html#translation-mode
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TranslationMode {
    TranslateEnabled,
    NoTranslate,
}

/// The autocapitalization hints.
/// https://html.spec.whatwg.org/multipage/interaction.html#autocapitalization-hint
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AutocapitalizationHint {
    Default,
    None,
    Sentences,
    Words,
    Characters,
}

/// The autocorrection states.
/// https://html.spec.whatwg.org/multipage/interaction.html#used-autocorrection-state
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutocorrectionState {
    On,
    Off,
}

#[inline(always)]
fn as_element<'a>(main_thread: &'a MainThread<'_>, element: NodeRef) -> Element<'a> {
    element.read(main_thread).as_element().expect("the node is an element")
}

/// The value of the attribute of `element` whose qualified name is `name`, as its code units.
fn attribute_units<'a>(main_thread: &'a MainThread<'_>, element: NodeRef, name: &str) -> Option<Utf16StringUnits<'a>> {
    attribute(as_element(main_thread, element), name).map(|value| value.units())
}

fn is_empty(value: Utf16StringUnits<'_>) -> bool {
    match value {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => units.is_empty(),
        Utf16StringUnits::Utf16(units) => units.is_empty(),
    }
}

/// Sets the attribute of `element` whose local name is `name` to `value`.
fn set_attribute_value(main_thread: &mut MainThread<'_>, element: NodeRef, name: &str, value: ak::Utf16String) {
    let local_name = ak::Utf16FlyString::from_utf8(name);
    set_an_attribute_value(main_thread, element, local_name.raw_identity(), value, 0, 0);
}

/// Removes the attribute of `element` whose qualified name is `name`.
fn remove_attribute(main_thread: &mut MainThread<'_>, element: NodeRef, name: &str) {
    let qualified_name = ak::Utf16FlyString::from_utf8(name);
    // SAFETY: The interned name lives for the call.
    let qualified_name = unsafe { BorrowedString::from_raw(qualified_name.raw_identity()) };
    remove_an_attribute_by_name(main_thread, element, qualified_name);
}

/// The nearest ancestor of `element` that is an HTML element, as first_ancestor_of_type<HTMLElement>() finds it.
fn first_html_element_ancestor(element: NodeRef) -> Option<NodeRef> {
    let mut ancestor = element.parent();
    while let Some(node) = ancestor {
        if node.class_id().is_a(NodeClassId::HTMLElement) {
            return Some(node);
        }
        ancestor = node.parent();
    }
    None
}

/// Whether `element` is an autocapitalize-and-autocorrect inheriting element.
/// https://html.spec.whatwg.org/multipage/forms.html#category-autocapitalize
fn is_autocapitalize_and_autocorrect_inheriting(element: NodeRef) -> bool {
    ladybird_html_element_categories[element.class_id().index()]
        & HTML_ELEMENT_IS_AUTOCAPITALIZE_AND_AUTOCORRECT_INHERITING
        != 0
}

/// https://html.spec.whatwg.org/multipage/dom.html#translation-mode
pub(crate) fn translation_mode(main_thread: &MainThread<'_>, element: NodeRef) -> TranslationMode {
    // Each element (even non-HTML elements) has a translation mode, which is in either the translate-enabled state or
    // the no-translate state.
    let mut current = element;
    loop {
        // If an HTML element's translate attribute is in the Yes state, then the element's translation mode is in the
        // translate-enabled state;
        // NOTE: The attribute is in the Yes state if the attribute is present and its value is the empty string or is a
        //       ASCII-case-insensitive match for "yes".
        let translate = attribute_units(main_thread, current, "translate");
        if let Some(translate) = translate {
            if is_empty(translate) || equals_ignoring_case(translate, "yes") {
                return TranslationMode::TranslateEnabled;
            }

            // otherwise, if the element's translate attribute is in the No state, then the element's translation mode is
            // in the no-translate state.
            if equals_ignoring_case(translate, "no") {
                return TranslationMode::NoTranslate;
            }
        }

        // Otherwise, either the element's translate attribute is in the Inherit state, or the element is not an HTML
        // element and thus does not have a translate attribute; in either case, the element's translation mode is in
        // the same state as its parent element's, if any.
        match current.parent().filter(|parent| parent.is_element()) {
            Some(parent) => current = parent,
            // or in the translate-enabled state, if the element's parent element is null
            None => return TranslationMode::TranslateEnabled,
        }
    }
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-translate
fn translate(main_thread: &MainThread<'_>, this: NodeRef) -> bool {
    // The translate IDL attribute must, on getting, return true if the element's translation mode is
    // translate-enabled, and false otherwise
    translation_mode(main_thread, this) == TranslationMode::TranslateEnabled
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-dir
fn dir(main_thread: &MainThread<'_>, this: NodeRef) -> &'static str {
    // FIXME: This should probably be `Reflect` in the IDL.
    // The dir IDL attribute on an element must reflect the dir content attribute of that element, limited to only
    // known values.
    let Some(dir) = attribute_units(main_thread, this, "dir") else {
        return "";
    };
    ["ltr", "rtl", "auto"]
        .into_iter()
        .find(|keyword| equals_ignoring_case(dir, keyword))
        .unwrap_or("")
}

/// The html element of `document`.
/// https://html.spec.whatwg.org/multipage/dom.html#the-html-element-2
fn the_html_element(document: NodeRef) -> Option<NodeRef> {
    // The html element of a document is its document element, if it's an html element, and null otherwise.
    core::iter::successors(document.first_child(), |child| child.next_sibling())
        .find(|child| child.is_element())
        .filter(|element| element.class_id().is_a(NodeClassId::HTMLHtmlElement))
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-dir
pub(crate) fn document_dir(main_thread: &MainThread<'_>, document: NodeRef) -> &'static str {
    // The dir IDL attribute on Document objects must reflect the dir content attribute of the html element, if any,
    // limited to only known values. If there is no such element, then the attribute must return the empty string and
    // do nothing on setting.
    the_html_element(document).map_or("", |html| dir(main_thread, html))
}

/// https://html.spec.whatwg.org/multipage/dom.html#dom-document-dir
pub(crate) fn set_document_dir(main_thread: &mut MainThread<'_>, document: NodeRef, value: ak::Utf16String) {
    if let Some(html) = the_html_element(document) {
        set_attribute_value(main_thread, html, "dir", value);
    }
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-hidden
pub(crate) fn hidden(main_thread: &MainThread<'_>, this: NodeRef) -> Hidden {
    let hidden = attribute_units(main_thread, this, "hidden");
    // 1. If the hidden attribute is in the hidden until found state, then return "until-found".
    if hidden.is_some_and(|hidden| equals_ignoring_case(hidden, "until-found")) {
        return Hidden::UntilFound;
    }
    // 2. If the hidden attribute is set, then return true.
    // 3. Return false.
    Hidden::Boolean(hidden.is_some())
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-hidden
pub(crate) fn set_hidden(main_thread: &mut MainThread<'_>, this: NodeRef, given_value: HiddenValue) {
    match given_value {
        HiddenValue::String(string) => {
            // 1. If the given value is a string that is an ASCII case-insensitive match for "until-found", then set the
            //    hidden attribute to "until-found".
            if equals_ignoring_case(string.as_units(), "until-found") {
                set_attribute_value(main_thread, this, "hidden", ak::Utf16String::from_ascii(b"until-found"));
                return;
            }
            // 3. Otherwise, if the given value is the empty string, then remove the hidden attribute.
            if is_empty(string.as_units()) {
                remove_attribute(main_thread, this, "hidden");
                return;
            }
        }
        // 2. Otherwise, if the given value is false, then remove the hidden attribute.
        HiddenValue::Boolean(false) => {
            remove_attribute(main_thread, this, "hidden");
            return;
        }
        HiddenValue::Boolean(true) => {}
        // 5. Otherwise, if the given value is 0, then remove the hidden attribute.
        // 6. Otherwise, if the given value is NaN, then remove the hidden attribute.
        HiddenValue::Double(value) => {
            if value == 0.0 || value.is_nan() {
                remove_attribute(main_thread, this, "hidden");
                return;
            }
        }
        // 4. Otherwise, if the given value is null, then remove the hidden attribute.
        HiddenValue::Null => {
            remove_attribute(main_thread, this, "hidden");
            return;
        }
    }
    // 7. Otherwise, set the hidden attribute to the empty string.
    set_attribute_value(main_thread, this, "hidden", ak::Utf16String::default());
}

/// https://html.spec.whatwg.org/multipage/dnd.html#dom-draggable
fn draggable(main_thread: &MainThread<'_>, this: NodeRef) -> bool {
    let draggable = attribute_units(main_thread, this, "draggable");

    // If an element's draggable content attribute has the state True, the draggable IDL attribute must return true.
    if draggable.is_some_and(|value| equals_ignoring_case(value, "true")) {
        return true;
    }

    // If an element's draggable content attribute has the state False, the draggable IDL attribute must return false.
    if draggable.is_some_and(|value| equals_ignoring_case(value, "false")) {
        return false;
    }

    // Otherwise, the element's draggable content attribute has the state Auto.
    let class_id = this.class_id();

    // If the element is an img element, the draggable IDL attribute must return true.
    if class_id.is_a(NodeClassId::HTMLImageElement) {
        return true;
    }

    // If the element is an object element that represents an image, the draggable IDL attribute must return true.
    if class_id.is_a(NodeClassId::HTMLObjectElement)
        && attribute_units(main_thread, this, "type").is_some_and(|value| equals_ignoring_case(value, "image"))
    {
        return true;
    }

    // If the element is an a element with an href content attribute, the draggable IDL attribute must return true.
    if class_id.is_a(NodeClassId::HTMLAnchorElement) && attribute_units(main_thread, this, "href").is_some() {
        return true;
    }

    // Otherwise, the draggable IDL attribute must return false.
    false
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-spellcheck
pub(crate) fn spellcheck(main_thread: &mut MainThread<'_>, this: NodeRef) -> bool {
    // The spellcheck attribute is an enumerated attribute with the following keywords and states:
    // Keyword            | State | Brief description
    // true               | True  | Spelling and grammar will be checked.
    // (the empty string) |       |
    // false              | False | and grammar will not be checked.

    // The attribute's missing value default and invalid value default are both the Default state. The default state
    // indicates that the element is to act according to a default behavior, possibly based on the parent element's
    // own spellcheck state, as defined below.

    // For each element, user agents must establish a default behavior, either through defaults or through preferences
    // expressed by the user. There are three possible default behaviors for each element:

    // true-by-default
    //     The element will be checked for spelling and grammar if its contents are editable and spellchecking is not
    //     explicitly disabled through the spellcheck attribute.
    // false-by-default
    //     The element will never be checked for spelling and grammar unless spellchecking is explicitly enabled
    //     through the spellcheck attribute.
    // inherit-by-default
    //     The element's default behavior is the same as its parent element's. Elements that have no parent element
    //     cannot have this as their default behavior.

    // NB: We use "true-by-default" for elements which are editable, editing hosts, or form associated text control
    //     elements "false-by-default" for root elements, and "inherit-by-default" for other elements.
    let mut current = this;
    loop {
        let spellcheck = attribute_units(main_thread, current, "spellcheck");

        // The spellcheck IDL attribute, on getting, must return true if the element's spellcheck content attribute is
        // in the True state,
        if spellcheck.is_some_and(|value| equals_ignoring_case(value, "true") || is_empty(value)) {
            return true;
        }

        if spellcheck.is_some_and(|value| equals_ignoring_case(value, "false")) {
            return false;
        }

        // or if the element's spellcheck content attribute is in the Default state and the element's default behavior
        // is true-by-default,
        if editability::is_editable_or_editing_host(main_thread, current)
            || current.class_id().is_a(NodeClassId::HTMLInputElement)
            || current.class_id().is_a(NodeClassId::HTMLTextAreaElement)
        {
            return true;
        }

        // or if the element's spellcheck content attribute is in the Default state and the element's default behavior
        // is inherit-by-default and the element's parent element's spellcheck IDL attribute would return true;
        // if none of those conditions applies, then the attribute must instead return false.
        match first_html_element_ancestor(current) {
            Some(parent) => current = parent,
            None => return false,
        }
    }
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-writingsuggestions
pub(crate) fn writing_suggestions(main_thread: &MainThread<'_>, this: NodeRef) -> &'static str {
    // The writingsuggestions content attribute is an enumerated attribute with the following keywords and states:
    // Keyword            | State | Brief description
    // true               | True  | Writing suggestions should be offered on this element.
    // (the empty string) |       |
    // false              | False | Writing suggestions should not be offered on this element.

    // The attribute's missing value default is the Default state. The default state indicates that the element is to
    // act according to a default behavior, possibly based on the parent element's own writingsuggestions state, as
    // defined below.

    // The attribute's invalid value default is the True state.
    let mut current = this;
    loop {
        // 1. If element's writingsuggestions content attribute is in the False state, return "false".
        let writing_suggestions = attribute_units(main_thread, current, "writingsuggestions");
        if writing_suggestions.is_some_and(|value| equals_ignoring_case(value, "false")) {
            return "false";
        }

        // 2. If element's writingsuggestions content attribute is in the Default state, element has a parent element,
        //    and the computed writing suggestions value of element's parent element is "false", then return "false".
        if writing_suggestions.is_some() {
            break;
        }
        match first_html_element_ancestor(current) {
            Some(parent) => current = parent,
            None => break,
        }
    }

    // 3. Return "true".
    "true"
}

/// https://html.spec.whatwg.org/multipage/interaction.html#own-autocapitalization-hint
fn own_autocapitalization_hint(main_thread: &MainThread<'_>, element: NodeRef) -> AutocapitalizationHint {
    // The autocapitalize attribute is an enumerated attribute whose states are the possible autocapitalization hints.
    // The autocapitalization hint specified by the attribute's state combines with other considerations to form the
    // used autocapitalization hint, which informs the behavior of the user agent. The keywords for this attribute and
    // their state mappings are as follows:

    // Keyword    | State
    // off        | None
    // none       |
    // on         | Sentences
    // sentences  |
    // words      | Words
    // characters | Characters

    // The attribute's missing value default is the Default state, and its invalid value default is the Sentences state.

    // To compute the own autocapitalization hint of an element element, run the following steps:
    // 1. If the autocapitalize content attribute is present on element, and its value is not the empty string, return
    //    the state of the attribute.
    if let Some(value) = attribute_units(main_thread, element, "autocapitalize").filter(|value| !is_empty(*value)) {
        if equals_ignoring_case(value, "off") || equals_ignoring_case(value, "none") {
            return AutocapitalizationHint::None;
        }
        if equals_ignoring_case(value, "words") {
            return AutocapitalizationHint::Words;
        }
        if equals_ignoring_case(value, "characters") {
            return AutocapitalizationHint::Characters;
        }
        return AutocapitalizationHint::Sentences;
    }

    // 2. If element is an autocapitalize-and-autocorrect inheriting element and has a non-null form owner, return the
    //    own autocapitalization hint of element's form owner.
    if is_autocapitalize_and_autocorrect_inheriting(element)
        && let Some(form) = form_owner(element)
    {
        return own_autocapitalization_hint(main_thread, form);
    }

    // 3. Return Default.
    AutocapitalizationHint::Default
}

/// https://html.spec.whatwg.org/multipage/interaction.html#attr-autocapitalize
fn autocapitalize(main_thread: &MainThread<'_>, this: NodeRef) -> &'static str {
    // The autocapitalize getter steps are to:
    // 1. Let state be the own autocapitalization hint of this.
    // 2. If state is Default, then return the empty string.
    // 3. If state is None, then return "none".
    // 4. If state is Sentences, then return "sentences".
    // 5. Return the keyword value corresponding to state.
    match own_autocapitalization_hint(main_thread, this) {
        AutocapitalizationHint::Default => "",
        AutocapitalizationHint::None => "none",
        AutocapitalizationHint::Sentences => "sentences",
        AutocapitalizationHint::Words => "words",
        AutocapitalizationHint::Characters => "characters",
    }
}

/// https://html.spec.whatwg.org/multipage/interaction.html#used-autocorrection-state
pub(crate) fn used_autocorrection_state(main_thread: &MainThread<'_>, element: NodeRef) -> AutocorrectionState {
    // The autocorrect attribute is an enumerated attribute with the following keywords and states:
    // Keyword            | State | Brief description
    // on                 | On    | The user agent is permitted to automatically correct spelling errors while the user
    // (the empty string) |       | types. Whether spelling is automatically corrected while typing left is for the user
    //                    |       | agent to decide, and may depend on the element as well as the user's preferences.
    // off                | Off   | The user agent is not allowed to automatically correct spelling while the user types.

    // The attribute's invalid value default and missing value default are both the On state.
    let autocorrect_attribute_state = |value: Option<Utf16StringUnits<'_>>| {
        if value.is_some_and(|value| equals_ignoring_case(value, "off")) {
            AutocorrectionState::Off
        } else {
            AutocorrectionState::On
        }
    };

    // To compute the used autocorrection state of an element element, run these steps:
    // 1. If element is an input element whose type attribute is in one of the URL, E-mail, or Password states, then
    //    return Off.
    if element.class_id() == NodeClassId::HTMLInputElement {
        let type_state = element
            .element_core()
            .expect("an input element is an element")
            .class_state();
        if matches!(
            type_state,
            INPUT_TYPE_STATE_URL | INPUT_TYPE_STATE_EMAIL | INPUT_TYPE_STATE_PASSWORD
        ) {
            return AutocorrectionState::Off;
        }
    }

    // 2. If the autocorrect content attribute is present on element, then return the state of the attribute.
    if let Some(value) = attribute_units(main_thread, element, "autocorrect") {
        return autocorrect_attribute_state(Some(value));
    }

    // 3. If element is an autocapitalize-and-autocorrect inheriting element and has a non-null form owner, then return
    //    the state of element's form owner's autocorrect attribute.
    if is_autocapitalize_and_autocorrect_inheriting(element)
        && let Some(form) = form_owner(element)
    {
        return autocorrect_attribute_state(attribute_units(main_thread, form, "autocorrect"));
    }

    // 4. Return On.
    AutocorrectionState::On
}

/// The getter steps of `member` of `this`, an HTML element.
pub(crate) fn boolean_member(
    main_thread: &mut MainThread<'_>,
    this: NodeRef,
    member: HTMLElementBooleanMember,
) -> bool {
    match member {
        HTMLElementBooleanMember::Translate => translate(main_thread, this),
        HTMLElementBooleanMember::Draggable => draggable(main_thread, this),
        HTMLElementBooleanMember::Spellcheck => spellcheck(main_thread, this),
        // https://html.spec.whatwg.org/multipage/interaction.html#dom-autocorrect
        // The autocorrect getter steps are: return true if the element's used autocorrection state is On and false if
        // the element's used autocorrection state is Off.
        HTMLElementBooleanMember::Autocorrect => {
            used_autocorrection_state(main_thread, this) == AutocorrectionState::On
        }
    }
}

/// The setter steps of `member` of `this`, an HTML element, given `value`.
pub(crate) fn set_boolean_member(
    main_thread: &mut MainThread<'_>,
    this: NodeRef,
    member: HTMLElementBooleanMember,
    value: bool,
) {
    let (name, keyword) = match member {
        // https://html.spec.whatwg.org/multipage/dom.html#dom-translate
        // On setting, it must set the content attribute's value to "yes" if the new value is true, and set the content
        // attribute's value to "no" otherwise.
        HTMLElementBooleanMember::Translate => ("translate", if value { "yes" } else { "no" }),
        HTMLElementBooleanMember::Draggable => ("draggable", if value { "true" } else { "false" }),
        // https://html.spec.whatwg.org/multipage/interaction.html#dom-spellcheck
        // On setting, if the new value is true, then the element's spellcheck content attribute must be set to "true",
        // otherwise it must be set to "false".
        HTMLElementBooleanMember::Spellcheck => ("spellcheck", if value { "true" } else { "false" }),
        // https://html.spec.whatwg.org/multipage/interaction.html#dom-autocorrect
        // The setter steps are: if the given value is true, then the element's autocorrect attribute must be set to
        // "on"; otherwise it must be set to "off".
        HTMLElementBooleanMember::Autocorrect => ("autocorrect", if value { "on" } else { "off" }),
    };
    set_attribute_value(main_thread, this, name, ak::Utf16String::from_ascii(keyword.as_bytes()));
}

/// The getter steps of `member` of `this`, an HTML element.
pub(crate) fn string_member(
    main_thread: &MainThread<'_>,
    this: NodeRef,
    member: HTMLElementStringMember,
) -> &'static str {
    match member {
        HTMLElementStringMember::Dir => dir(main_thread, this),
        HTMLElementStringMember::WritingSuggestions => writing_suggestions(main_thread, this),
        HTMLElementStringMember::Autocapitalize => autocapitalize(main_thread, this),
    }
}

/// The setter steps of `member` of `this`, an HTML element, given `value`.
pub(crate) fn set_string_member(
    main_thread: &mut MainThread<'_>,
    this: NodeRef,
    member: HTMLElementStringMember,
    value: ak::Utf16String,
) {
    let name = match member {
        HTMLElementStringMember::Dir => "dir",
        // https://html.spec.whatwg.org/multipage/interaction.html#dom-writingsuggestions
        // 1. Set this's writingsuggestions content attribute to the given value.
        HTMLElementStringMember::WritingSuggestions => "writingsuggestions",
        // https://html.spec.whatwg.org/multipage/interaction.html#attr-autocapitalize
        // The autocapitalize setter steps are to set the autocapitalize content attribute to the given value.
        HTMLElementStringMember::Autocapitalize => "autocapitalize",
    };
    set_attribute_value(main_thread, this, name, value);
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-contenteditable
pub(crate) fn content_editable(this: NodeRef) -> &'static str {
    // The contentEditable IDL attribute, on getting, must return the string "true" if the content attribute is set to
    // the True state, "plaintext-only" if the content attribute is set to the Plaintext-Only state, "false" if the
    // content attribute is set to the False state, and "inherit" otherwise.
    let prefix = this.html_element_prefix().expect("the node is an HTML element");
    match prefix.content_editable_state() {
        CONTENT_EDITABLE_STATE_TRUE => "true",
        CONTENT_EDITABLE_STATE_PLAINTEXT_ONLY => "plaintext-only",
        CONTENT_EDITABLE_STATE_FALSE => "false",
        _ => "inherit",
    }
}

/// The state of the contenteditable attribute whose value is the string whose raw word is `value`, or 0 for an absent
/// attribute, as HTML::ContentEditableState numbers it.
/// https://html.spec.whatwg.org/multipage/interaction.html#attr-contenteditable
///
/// # Safety
///
/// `value` must be 0 or the raw word of a live string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_content_editable_state(value: usize) -> u8 {
    // No value maps to the "inherit" state.
    if value == 0 {
        return CONTENT_EDITABLE_STATE_INHERIT;
    }
    // SAFETY: Guaranteed by the caller.
    let value = unsafe { BorrowedString::from_raw(value) };
    let units = value.units();
    if equals_ignoring_case(units, "") || equals_ignoring_case(units, "true") {
        // "true", an empty string or a missing value map to the "true" state.
        CONTENT_EDITABLE_STATE_TRUE
    } else if equals_ignoring_case(units, "false") {
        // "false" maps to the "false" state.
        CONTENT_EDITABLE_STATE_FALSE
    } else if equals_ignoring_case(units, "plaintext-only") {
        // "plaintext-only" maps to the "plaintext-only" state.
        CONTENT_EDITABLE_STATE_PLAINTEXT_ONLY
    } else {
        // Having an invalid value maps to the "inherit" state.
        CONTENT_EDITABLE_STATE_INHERIT
    }
}

/// The contentEditable IDL attribute was set to a value that is none of its keywords.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidContentEditableValue;

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-contenteditable
pub(crate) fn set_content_editable(
    main_thread: &mut MainThread<'_>,
    this: NodeRef,
    value: ak::Utf16String,
) -> Result<(), InvalidContentEditableValue> {
    // On setting, if the new value is an ASCII case-insensitive match for the string "inherit", then the content
    // attribute must be removed, if the new value is an ASCII case-insensitive match for the string "true", then the
    // content attribute must be set to the string "true", if the new value is an ASCII case-insensitive match for the
    // string "plaintext-only", then the content attribute must be set to the string "plaintext-only", if the new value
    // is an ASCII case-insensitive match for the string "false", then the content attribute must be set to the string
    // "false", and otherwise the attribute setter must throw a "SyntaxError" DOMException.
    let units = value.as_units();
    if equals_ignoring_case(units, "inherit") {
        remove_attribute(main_thread, this, "contenteditable");
        return Ok(());
    }
    let Some(keyword) = ["true", "plaintext-only", "false"]
        .into_iter()
        .find(|keyword| equals_ignoring_case(units, keyword))
    else {
        return Err(InvalidContentEditableValue);
    };
    set_attribute_value(
        main_thread,
        this,
        "contenteditable",
        ak::Utf16String::from_ascii(keyword.as_bytes()),
    );
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-iscontenteditable
pub(crate) fn is_content_editable(main_thread: &mut MainThread<'_>, this: NodeRef) -> bool {
    // The isContentEditable IDL attribute, on getting, must return true if the element is either an editing host or
    // editable, and false otherwise.
    editability::is_editable_or_editing_host(main_thread, this)
}

/// Whether `units` are more than one code point long, as AK's length_in_code_points() counts them.
fn is_longer_than_one_code_point(units: Utf16StringUnits<'_>) -> bool {
    match units {
        Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => units.len() > 1,
        Utf16StringUnits::Utf16(units) => match units {
            [] | [_] => false,
            [high, low] => !(0xD800..0xDC00).contains(high) || !(0xDC00..0xE000).contains(low),
            _ => true,
        },
    }
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-accesskeylabel
pub(crate) fn access_key_label(main_thread: &MainThread<'_>, this: NodeRef) -> ak::Utf16String {
    // The accessKeyLabel IDL attribute must return a string that represents the element's assigned access key, if any.
    // If the element does not have one, then the IDL attribute must return the empty string.

    // An element's assigned access key is a key combination derived from the element's accesskey content attribute.
    // https://html.spec.whatwg.org/multipage/interaction.html#assigned-access-key

    // 1. If the element has no accesskey attribute, then skip to the fallback step below.
    let Some(access_key) = attribute(as_element(main_thread, this), "accesskey") else {
        return ak::Utf16String::default();
    };
    if access_key.is_empty() {
        return ak::Utf16String::default();
    }

    // 2. Otherwise, split the attribute's value on ASCII whitespace, and let keys be the resulting tokens.
    // 3. For each value in keys in turn, in the order the tokens appeared in the attribute's value, run the following
    //    substeps:
    //    3.1. If the value is not a string exactly one code point in length, then skip the remainder of these steps for
    //         this value.
    // NB: We mimic Chromium here and treat the attribute value as a single key rather than splitting on whitespace.
    //     The spec says to split on whitespace and try each token, but no browser besides IE/Edge implemented that.
    //     If there is more than one code point, no access key is assigned. https://github.com/whatwg/html/issues/3769
    if is_longer_than_one_code_point(access_key.units()) {
        return ak::Utf16String::default();
    }

    // FIXME: 3.2. If the value does not correspond to a key on the system's keyboard, then skip the remainder of these
    //             steps for this value.
    // FIXME: 3.3. If the user agent can find a mix of zero or more modifier keys that, combined with the key that
    //             corresponds to the value given in the attribute, can be used as the access key, then the user agent
    //             may assign that combination of keys as the element's assigned access key and return.
    access_key.to_utf16_string()

    // 4. Fallback: Optionally, the user agent may assign a key combination of its choosing as the element's assigned
    //    access key and then return.
    // 5. If this step is reached, the element has no assigned access key.
}

/// https://html.spec.whatwg.org/multipage/interaction.html#dom-click
pub(crate) fn click(main_thread: &mut MainThread<'_>, this: NodeRef) {
    // 1. If this element is a form control that is disabled, then return.
    // NB: The form controls that can be disabled are the button, input, select and textarea elements and the
    //     form-associated custom elements. An element that a disabled fieldset contains but that is none of these
    //     still gets its click.
    let class = this.class_id();
    let is_form_control = class == NodeClassId::HTMLButtonElement
        || class == NodeClassId::HTMLInputElement
        || class == NodeClassId::HTMLSelectElement
        || class == NodeClassId::HTMLTextAreaElement
        || is_form_associated_custom_element(this);
    if is_form_control && is_disabled_form_control(main_thread, this) {
        return;
    }

    // 2. If this element's click in progress flag is set, then return.
    let prefix = this.html_element_prefix().expect("the node is an HTML element");
    if prefix.click_in_progress() {
        return;
    }

    // 3. Set this element's click in progress flag.
    prefix.set_click_in_progress(true);

    // 4. Fire a synthetic pointer event named click at this element, with the not trusted flag set.
    hooks::fire_an_untrusted_synthetic_click_event(main_thread, this);

    // 5. Unset this element's click in progress flag.
    this.html_element_prefix()
        .expect("the node is an HTML element")
        .set_click_in_progress(false);
}

/// https://html.spec.whatwg.org/multipage/sections.html#get-an-element's-computed-heading-level
pub(crate) fn computed_heading_level(main_thread: &MainThread<'_>, element: NodeRef) -> u32 {
    // 1. Let level be 0.
    // 2. If element's local name is h1, then set level to 1.
    // 3. If element's local name is h2, then set level to 2.
    // 4. If element's local name is h3, then set level to 3.
    // 5. If element's local name is h4, then set level to 4.
    // 6. If element's local name is h5, then set level to 5.
    // 7. If element's local name is h6, then set level to 6.
    let local_name = as_element(main_thread, element).local_name().units();
    let level = ["h1", "h2", "h3", "h4", "h5", "h6"]
        .into_iter()
        .position(|name| units_equal_ascii(local_name, name))
        .map_or(0, |index| index as u32 + 1);

    // 8. Assert: level is not 0.
    assert!(level != 0, "the element is a heading element");

    // 9. Increment level by the result of getting an element's computed heading offset given element.
    // NB: The sum wraps around as the unsigned integers of HTMLElement.cpp did.
    let level = level.wrapping_add(computed_heading_offset(main_thread, element));

    // 10. If level is greater than 9, then return 9.
    // 11. Return level.
    level.min(9)
}

/// https://html.spec.whatwg.org/multipage/sections.html#get-an-element's-computed-heading-offset
pub(crate) fn computed_heading_offset(main_thread: &MainThread<'_>, element: NodeRef) -> u32 {
    // 1. Let offset be 0.
    let mut offset = 0u32;

    // 2. Let inclusiveAncestor be element.
    let mut inclusive_ancestor = Some(element);

    // 3. While inclusiveAncestor is not null:
    while let Some(ancestor) = inclusive_ancestor {
        // 1. Let nextOffset be 0.
        let mut next_offset = 0;

        // 2. If inclusiveAncestor is an HTML element and has a headingoffset attribute, then parse its value using the
        //    rules for parsing non-negative integers.
        //    If the result of parsing the value is not an error, then set nextOffset to that value.
        let is_html_element = ancestor.class_id().is_a(NodeClassId::HTMLElement);
        if is_html_element
            && let Some(heading_offset) = attribute_units(main_thread, ancestor, "headingoffset")
            && let Some(heading_offset) = parse_non_negative_integer_units(heading_offset)
        {
            next_offset = heading_offset;
        }

        // 3. Increment offset by nextOffset.
        // NB: The sum wraps around as the unsigned integers of HTMLElement.cpp did.
        offset = offset.wrapping_add(next_offset);

        // 4. If inclusiveAncestor is an HTML element and has a headingreset attribute, then return offset.
        if is_html_element && attribute_units(main_thread, ancestor, "headingreset").is_some() {
            return offset;
        }

        // 5. If inclusiveAncestor's parent is a shadow root, then set inclusiveAncestor to that shadow root's host
        //    and continue.
        // 6. Set inclusiveAncestor to inclusiveAncestor's parent element.
        inclusive_ancestor = ancestor.parent().and_then(|parent| match parent.is_shadow_root() {
            true => parent.host(),
            false => Some(parent).filter(|parent| parent.is_element()),
        });
    }

    // 4. Return offset.
    offset
}

/// Runs the click() method steps for `element`, an HTML element.
/// https://html.spec.whatwg.org/multipage/interaction.html#dom-click
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_element_click(element: &NodeCell) {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    click(&mut main_thread, element);
}

/// The computed heading level of `element`, a heading element.
/// https://html.spec.whatwg.org/multipage/sections.html#get-an-element's-computed-heading-level
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_computed_heading_level(element: &NodeCell) -> u32 {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    computed_heading_level(&main_thread, element)
}

/// The translation mode of `element`.
/// https://html.spec.whatwg.org/multipage/dom.html#translation-mode
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_translation_mode(element: &NodeCell) -> TranslationMode {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    translation_mode(&main_thread, element)
}

/// Whether the draggable IDL attribute of `element`, an HTML element, would return true.
/// https://html.spec.whatwg.org/multipage/dnd.html#dom-draggable
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_draggable(element: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    draggable(&main_thread, element)
}

/// Whether the spellcheck IDL attribute of `element`, an HTML element, would return true.
/// https://html.spec.whatwg.org/multipage/interaction.html#dom-spellcheck
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_spellcheck(element: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let mut main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    spellcheck(&mut main_thread, element)
}

/// Whether the computed writing suggestions value of `element`, an HTML element, is "false".
/// https://html.spec.whatwg.org/multipage/interaction.html#dom-writingsuggestions
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_writing_suggestions_are_false(element: &NodeCell) -> bool {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    writing_suggestions(&main_thread, element) == "false"
}

/// The used autocorrection state of `element`, an HTML element.
/// https://html.spec.whatwg.org/multipage/interaction.html#used-autocorrection-state
///
/// # Safety
///
/// The element must be live, and the call must be made on the main thread.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_used_autocorrection_state(element: &NodeCell) -> AutocorrectionState {
    // SAFETY: Guaranteed by the caller.
    let main_thread = unsafe { main_thread() };
    // SAFETY: The element is live.
    let element = unsafe { NodeRef::from_cell(element, &main_thread) };
    used_autocorrection_state(&main_thread, element)
}
