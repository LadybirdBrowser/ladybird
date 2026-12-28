/*
 * Copyright (c) 2021, Tim Flynn <trflynn89@serenityos.org>
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://dom.spec.whatwg.org/#interface-domtokenlist

use core::cell::{Cell, RefCell, RefMut};
use core::ffi::c_void;

use ak::{Utf16FlyString, Utf16String, Utf16StringBuilder};
use libjs_rust::api::{Trace, Utf16View, utf16_string_external_memory_size};
use libwebcommon_rust::infra::character_types::is_ascii_whitespace;

use libweb_rust::dom::bindings::{self as dom_bindings, TokenListAttribute};

use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{InterfaceCell, Ref, Wrappable, allocate, cell_from_abi, cell_into_abi};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, MustNotThrow, WebIdlResult};
use crate::dom::element::CppElement;

#[derive(Trace)]
pub(crate) struct DOMTokenList {
    associated_element: CppElement,
    associated_attribute: Utf16FlyString,
    #[gc(untraced)]
    token_set: RefCell<Vec<Utf16String>>,
    needs_sync: Cell<bool>,
    is_running_update_steps: Cell<bool>,
}

impl Wrappable for DOMTokenList {
    const OWNS_EXTERNAL_MEMORY: bool = true;
    const RECORDS_EXTERNAL_MEMORY_SIZE: bool = true;

    fn external_memory_size(&self) -> usize {
        let token_set = self.token_set.borrow();
        token_set
            .iter()
            .fold(token_set.capacity() * size_of::<Utf16String>(), |size, token| {
                size.saturating_add(utf16_string_external_memory_size(token))
            })
    }
}

impl DOMTokenList {
    /// The token set, to change it. Every change goes through this, as the size of the set is external memory of the
    /// list, see Wrappable::RECORDS_EXTERNAL_MEMORY_SIZE.
    fn token_set_mut(&self) -> RefMut<'_, Vec<Utf16String>> {
        // SAFETY: The list is in a live cell of the heap of this thread, as it is borrowed. Nothing allocates a cell
        //         while the set is borrowed, so no collection comes between the record and the change.
        unsafe { libgc_api::member::remember(&raw const self.token_set) };
        self.token_set.borrow_mut()
    }

    // https://dom.spec.whatwg.org/#ref-for-domtokenlist%E2%91%A0%E2%91%A2
    fn new(associated_element: CppElement, associated_attribute: Utf16FlyString) -> Self {
        // When a DOMTokenList object set is created:
        // 1. Let element be set’s element.
        // 2. Let attributeName be set’s attribute name.
        // 3. Let value be the result of getting an attribute value given element and attributeName.
        // 4. Run the attribute change steps for element, attributeName, value, value, and null.
        // OPTIMIZATION: Defer steps 3-4 until the token set is actually queried or mutated.
        Self {
            associated_element,
            associated_attribute,
            token_set: RefCell::new(Vec::new()),
            needs_sync: Cell::new(true),
            is_running_update_steps: Cell::new(false),
        }
    }

    fn ensure_synced(&self) {
        if !self.needs_sync.get() {
            return;
        }
        self.needs_sync.set(false);
        let value = self
            .associated_element
            .get_attribute_ns(None, &self.associated_attribute);
        let mut token_set = self.token_set_mut();
        // 1. If localName is set’s attribute name, namespace is null, and value is null, then empty token set.
        // 2. Otherwise, if localName is set’s attribute name and namespace is null, then set set’s token set to value,
        //    parsed.
        match value {
            Some(value) => *token_set = parse_ordered_set(Utf16View::of_string(&value)),
            None => token_set.clear(),
        }
    }

    // https://dom.spec.whatwg.org/#ref-for-domtokenlist%E2%91%A0%E2%91%A1
    fn associated_attribute_changed(&self) {
        // AD-HOC: The caller is responsible for checking the name and namespace.
        // OPTIMIZATION: The update steps just wrote this value from the token set, so there is nothing new to parse.
        if self.is_running_update_steps.get() {
            return;
        }
        self.needs_sync.set(true);
    }

    pub(crate) fn length(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        self.ensure_synced();
        Ok(u32::try_from(self.token_set.borrow().len()).expect("a token list has fewer than 2^32 tokens"))
    }

    // https://dom.spec.whatwg.org/#dom-domtokenlist-item
    pub(crate) fn item(&self, _: &BrandedCallContext<'_>, index: u32) -> WebIdlResult<Option<Utf16String>> {
        self.ensure_synced();
        let token_set = self.token_set.borrow();
        let index = index as usize;

        // 1. If index is equal to or greater than this’s token set’s size, then return null.
        if index >= token_set.len() {
            return Ok(None);
        }

        // 2. Return this’s token set[index].
        Ok(Some(token_set[index].clone()))
    }

    // https://dom.spec.whatwg.org/#dom-domtokenlist-contains
    pub(crate) fn contains(&self, _: &BrandedCallContext<'_>, token: Utf16String) -> WebIdlResult<bool> {
        self.ensure_synced();
        Ok(self.token_set.borrow().contains(&token))
    }

    pub(crate) fn add(&self, _: &BrandedCallContext<'_>, tokens: Vec<Utf16String>) -> WebIdlResult<()> {
        self.add_tokens(&tokens)
    }

    // https://dom.spec.whatwg.org/#dom-domtokenlist-add
    fn add_tokens(&self, tokens: &[Utf16String]) -> WebIdlResult<()> {
        // 1. For each token of tokens:
        for token in tokens {
            // a. If token is the empty string, then throw a "SyntaxError" DOMException.
            // b. If token contains any ASCII whitespace, then throw an "InvalidCharacterError" DOMException.
            validate_token(token)?;
        }

        self.ensure_synced();

        // 2. For each token of tokens: append token to this’s token set.
        for token in tokens {
            append_to_ordered_set(&mut self.token_set_mut(), Utf16View::of_string(token));
        }

        // 3. Run the update steps.
        self.run_update_steps();
        Ok(())
    }

    pub(crate) fn remove(&self, _: &BrandedCallContext<'_>, tokens: Vec<Utf16String>) -> WebIdlResult<()> {
        self.remove_tokens(&tokens)
    }

    // https://dom.spec.whatwg.org/#dom-domtokenlist-remove
    fn remove_tokens(&self, tokens: &[Utf16String]) -> WebIdlResult<()> {
        // 1. For each token of tokens:
        for token in tokens {
            // a. If token is the empty string, then throw a "SyntaxError" DOMException.
            // b. If token contains any ASCII whitespace, then throw an "InvalidCharacterError" DOMException.
            validate_token(token)?;
        }

        self.ensure_synced();

        // 2. For each token of tokens: remove token from this’s token set.
        for token in tokens {
            remove_from_ordered_set(&mut self.token_set_mut(), Utf16View::of_string(token));
        }

        // 3. Run the update steps.
        self.run_update_steps();
        Ok(())
    }

    pub(crate) fn toggle(
        &self,
        _: &BrandedCallContext<'_>,
        token: Utf16String,
        force: Option<bool>,
    ) -> WebIdlResult<bool> {
        self.toggle_token(token, force)
    }

    // https://dom.spec.whatwg.org/#dom-domtokenlist-toggle
    fn toggle_token(&self, token: Utf16String, force: Option<bool>) -> WebIdlResult<bool> {
        // 1. If token is the empty string, then throw a "SyntaxError" DOMException.
        // 2. If token contains any ASCII whitespace, then throw an "InvalidCharacterError" DOMException.
        validate_token(&token)?;

        self.ensure_synced();

        // 3. If this’s token set[token] exists:
        if self.token_set.borrow().contains(&token) {
            // a. If force is either not given or is false, then remove token from this’s token set, run the update steps and return false.
            if force != Some(true) {
                remove_from_ordered_set(&mut self.token_set_mut(), Utf16View::of_string(&token));
                self.run_update_steps();
                return Ok(false);
            }

            // b. Return true.
            return Ok(true);
        }

        // 4. Otherwise, if force not given or is true, append token to this’s token set, run the update steps, and return true.
        if force != Some(false) {
            append_to_ordered_set(&mut self.token_set_mut(), Utf16View::of_string(&token));
            self.run_update_steps();
            return Ok(true);
        }

        // 5. Return false.
        Ok(false)
    }

    // https://dom.spec.whatwg.org/#dom-domtokenlist-replace
    pub(crate) fn replace(
        &self,
        _: &BrandedCallContext<'_>,
        token: Utf16String,
        new_token: Utf16String,
    ) -> WebIdlResult<bool> {
        // 1. If either token or newToken is the empty string, then throw a "SyntaxError" DOMException.
        validate_token_not_empty(&token)?;
        validate_token_not_empty(&new_token)?;

        // 2. If either token or newToken contains any ASCII whitespace, then throw an "InvalidCharacterError" DOMException.
        validate_token_not_whitespace(&token)?;
        validate_token_not_whitespace(&new_token)?;

        self.ensure_synced();

        // 3. If this’s token set does not contain token, then return false.
        if !self.token_set.borrow().contains(&token) {
            return Ok(false);
        }

        // 4. Replace token in this’s token set with newToken.
        replace_in_ordered_set(
            &mut self.token_set_mut(),
            Utf16View::of_string(&token),
            Utf16View::of_string(&new_token),
        );

        // 5. Run the update steps.
        self.run_update_steps();

        // 6. Return true.
        Ok(true)
    }

    // https://dom.spec.whatwg.org/#dom-domtokenlist-supports
    pub(crate) fn supports(&self, _: &BrandedCallContext<'_>, token: Utf16String) -> WebIdlResult<bool> {
        // 1. Let result be the return value of validation steps called with token.
        // 2. Return result.
        self.run_validation_steps(Utf16View::of_string(&token))
    }

    // https://dom.spec.whatwg.org/#concept-domtokenlist-validation
    fn run_validation_steps(&self, token: Utf16View<'_>) -> WebIdlResult<bool> {
        let name = self.associated_element.local_name();
        let name = Utf16View::of_fly_string(&name);
        let attribute = Utf16View::of_fly_string(&self.associated_attribute);
        let supported_tokens: Option<&[&[u8]]> = match (name, attribute) {
            // https://html.spec.whatwg.org/multipage/links.html#linkTypes
            (name, attribute) if name == "link" && attribute == "rel" => Some(&[
                b"modulepreload",
                b"preload",
                b"preconnect",
                b"dns-prefetch",
                b"stylesheet",
                b"icon",
                b"alternate",
                b"prefetch",
                b"prerender",
                b"next",
                b"manifest",
                b"apple-touch-icon",
                b"apple-touch-icon-precomposed",
                b"canonical",
            ]),
            (name, attribute) if attribute == "rel" && (name == "a" || name == "area" || name == "form") => {
                Some(&[b"noreferrer", b"noopener", b"opener"])
            }

            // https://html.spec.whatwg.org/multipage/urls-and-fetching.html#blocking-attribute
            (name, attribute) if attribute == "blocking" && (name == "link" || name == "script" || name == "style") => {
                Some(&[b"render"])
            }

            // https://html.spec.whatwg.org/multipage/iframe-embed-object.html#attr-iframe-sandbox
            (name, attribute) if name == "iframe" && attribute == "sandbox" => Some(&[
                b"allow-downloads",
                b"allow-forms",
                b"allow-modals",
                b"allow-orientation-lock",
                b"allow-pointer-lock",
                b"allow-popups",
                b"allow-popups-to-escape-sandbox",
                b"allow-presentation",
                b"allow-same-origin",
                b"allow-scripts",
                b"allow-top-navigation",
                b"allow-top-navigation-by-user-activation",
                b"allow-top-navigation-to-custom-protocols",
            ]),
            _ => None,
        };

        // 1. If set’s element and attribute name does not define supported tokens, then throw a TypeError.
        let Some(supported_tokens) = supported_tokens else {
            let mut message = Utf16StringBuilder::new();
            message.append_ascii("Attribute ");
            message.append(attribute);
            message.append_ascii(" does not define any supported tokens");
            return Err(Exception::TypeError(message.into_utf16_string()));
        };

        // 2. Let lowercaseToken be token, in ASCII lowercase.
        // 3. If lowercaseToken is present in the supported tokens of set’s element and attribute name, then return true.
        if supported_tokens
            .iter()
            .any(|supported| token.equals_ignoring_ascii_case(Utf16View::Ascii(supported)))
        {
            return Ok(true);
        }

        // 4. Return false.
        Ok(false)
    }

    // https://dom.spec.whatwg.org/#dom-domtokenlist-value
    pub(crate) fn value(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self
            .associated_element
            .get_attribute_ns(None, &self.associated_attribute)
            .unwrap_or_default())
    }

    // https://dom.spec.whatwg.org/#ref-for-concept-element-attributes-set-value%E2%91%A2
    pub(crate) fn set_value(&self, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        self.associated_element
            .set_attribute_value(&self.associated_attribute, value);
        Ok(())
    }

    // https://dom.spec.whatwg.org/#concept-dtl-update
    fn run_update_steps(&self) {
        // 1. If get an attribute by namespace and local name given null, set’s attribute name, and set’s element returns null and set’s token set is empty, then return.
        let token_set = self.token_set.borrow();
        if token_set.is_empty()
            && self
                .associated_element
                .get_attribute_ns(None, &self.associated_attribute)
                .is_none()
        {
            return;
        }

        // 2. Set an attribute value given set’s element, set’s attribute name, and the result of running the ordered set
        //    serializer for set’s token set.
        let serialized = serialize_ordered_set(&token_set);
        drop(token_set);
        let was_running_update_steps = self.is_running_update_steps.replace(true);
        self.associated_element
            .set_attribute_value(&self.associated_attribute, serialized);
        self.is_running_update_steps.set(was_running_update_steps);
    }
}

fn validate_token(token: &Utf16String) -> WebIdlResult<()> {
    validate_token_not_empty(token)?;
    validate_token_not_whitespace(token)
}

fn validate_token_not_empty(token: &Utf16String) -> WebIdlResult<()> {
    if token.is_empty() {
        return Err(Exception::syntax_error(Utf16String::from_utf8(
            "Non-empty DOM tokens are not allowed",
        )));
    }
    Ok(())
}

fn validate_token_not_whitespace(token: &Utf16String) -> WebIdlResult<()> {
    if Utf16View::of_string(token)
        .code_units()
        .any(|unit| is_ascii_whitespace(u32::from(unit)))
    {
        return Err(Exception::Dom(
            "InvalidCharacterError",
            Utf16String::from_utf8("DOM tokens containing ASCII whitespace are not allowed"),
        ));
    }
    Ok(())
}

// https://infra.spec.whatwg.org/#set-append
fn append_to_ordered_set(set: &mut Vec<Utf16String>, item: Utf16View<'_>) {
    if !set.iter().any(|value| Utf16View::of_string(value) == item) {
        set.push(item.to_utf16_string());
    }
}

// https://infra.spec.whatwg.org/#list-remove
fn remove_from_ordered_set(set: &mut Vec<Utf16String>, item: Utf16View<'_>) {
    if let Some(index) = set.iter().position(|value| Utf16View::of_string(value) == item) {
        set.remove(index);
    }
}

// https://infra.spec.whatwg.org/#set-replace
fn replace_in_ordered_set(set: &mut Vec<Utf16String>, item: Utf16View<'_>, replacement: Utf16View<'_>) {
    let item_index = set
        .iter()
        .position(|value| Utf16View::of_string(value) == item)
        .expect("the set contains the item");

    let Some(replacement_index) = set.iter().position(|value| Utf16View::of_string(value) == replacement) else {
        set[item_index] = replacement.to_utf16_string();
        return;
    };

    if item_index == replacement_index {
        return;
    }

    if replacement_index < item_index {
        set.remove(item_index);
        return;
    }

    set[item_index] = set.remove(replacement_index);
}

// https://dom.spec.whatwg.org/#concept-ordered-set-parser
fn parse_ordered_set(input: Utf16View<'_>) -> Vec<Utf16String> {
    // 1. Let inputTokens be the result of splitting input on ASCII whitespace.
    // 2. Let tokens be a new ordered set.
    let mut tokens = Vec::new();

    // 3. For each token of inputTokens: append token to tokens.
    let mut token_start = None;
    for (index, unit) in input.code_units().enumerate() {
        if is_ascii_whitespace(u32::from(unit)) {
            if let Some(start) = token_start.take() {
                append_to_ordered_set(&mut tokens, input.substring_view(start, index - start));
            }
            continue;
        }

        if token_start.is_none() {
            token_start = Some(index);
        }
    }
    if let Some(start) = token_start {
        append_to_ordered_set(
            &mut tokens,
            input.substring_view(start, input.length_in_code_units() - start),
        );
    }

    // 4. Return tokens.
    tokens
}

// https://dom.spec.whatwg.org/#concept-ordered-set-serializer
fn serialize_ordered_set(token_set: &[Utf16String]) -> Utf16String {
    // The ordered set serializer takes a set and returns the concatenation of set using U+0020 SPACE.
    let mut builder = Utf16StringBuilder::new();
    for token in token_set {
        if !builder.is_empty() {
            builder.append_ascii(" ");
        }
        builder.append(Utf16View::of_string(token));
    }
    builder.into_utf16_string()
}

/// The DOMTokenList of the reflected IDL attribute of `this`, an element of a class whose payload Rust does not define,
/// that reflects `attribute`.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes
pub(crate) fn reflected_token_list(
    this: &DomNode,
    cx: &BrandedCallContext<'_>,
    attribute: TokenListAttribute,
) -> WebIdlResult<Ref<DOMTokenList>> {
    let list = dom_bindings::reflected_token_list(cx, this.cell(), attribute);
    // SAFETY: The element keeps the DOMTokenList, a cell of an interface implemented in Rust, alive.
    Ok(unsafe { cell_from_abi(list.as_ptr()) })
}

/// A new DOMTokenList of `element` for `attribute`, for the DOM hook of libweb_rust that makes the DOMTokenLists of the
/// reflected IDL attributes of elements.
#[unsafe(no_mangle)]
pub extern "C" fn web_dom_token_list_create_reflected(
    element: &LentCppCell<cpp_class::Element>,
    attribute: TokenListAttribute,
) -> *mut c_void {
    let vm = element.vm();
    let attribute = Utf16FlyString::from_utf8(attribute.local_name());
    cell_into_abi(allocate(vm, |_| {
        DOMTokenList::new(CppElement::from_lent(element), attribute)
    }))
}

#[unsafe(no_mangle)]
pub extern "C" fn web_dom_token_list_attribute_changed(list: &InterfaceCell) {
    let list = list.object::<DOMTokenList>();
    list.associated_attribute_changed();
}

#[unsafe(no_mangle)]
pub extern "C" fn web_dom_token_list_add(list: &InterfaceCell, token: Utf16String) {
    let list = list.object::<DOMTokenList>();
    list.add_tokens(&[token]).must();
}

#[unsafe(no_mangle)]
pub extern "C" fn web_dom_token_list_remove(list: &InterfaceCell, token: Utf16String) {
    let list = list.object::<DOMTokenList>();
    list.remove_tokens(&[token]).must();
}

#[unsafe(no_mangle)]
pub extern "C" fn web_dom_token_list_toggle(list: &InterfaceCell, token: Utf16String, force: bool) {
    let list = list.object::<DOMTokenList>();
    list.toggle_token(token, Some(force)).must();
}
