/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CSSStyleDeclaration, https://drafts.csswg.org/cssom/#the-cssstyledeclaration-interface

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::Trace;

use super::css_rule::AnyCSSRule;
use super::exports::rule_from_abi;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::interface::{Interface, InterfaceCell, Ref, Wrappable, cell_into_abi};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};

unsafe extern "C" {
    fn web_css_declaration_set_owner(declaration: *mut c_void, interface_name: u16, owner: *mut c_void);
    fn web_css_declaration_get_by_name(declaration: *mut c_void, name: *const u8, name_length: usize) -> usize;
    fn web_css_style_properties_get_by_id(declaration: *mut c_void, property_id: u16) -> usize;
    fn web_css_style_properties_set_by_id(
        declaration: *mut c_void,
        property_id: u16,
        value: usize,
        error_message: *mut usize,
    ) -> bool;
    fn web_css_declaration_set_by_name(
        declaration: *mut c_void,
        name: *const u8,
        name_length: usize,
        value: usize,
        error_message: *mut usize,
    ) -> bool;
    fn web_css_declaration_css_text(declaration: *mut c_void) -> usize;
    fn web_css_declaration_set_css_text(declaration: *mut c_void, text: usize, error_message: *mut usize) -> bool;
    fn web_css_declaration_length(declaration: *mut c_void) -> usize;
    fn web_css_declaration_item(declaration: *mut c_void, index: usize) -> usize;
    fn web_css_declaration_get_property_value(declaration: *mut c_void, property: usize) -> usize;
    fn web_css_declaration_get_property_priority(declaration: *mut c_void, property: usize) -> usize;
    fn web_css_declaration_set_property(
        declaration: *mut c_void,
        property: usize,
        value: usize,
        priority: usize,
        error_message: *mut usize,
    ) -> bool;
    fn web_css_declaration_remove_property(
        declaration: *mut c_void,
        property: usize,
        removed_value: *mut usize,
        error_message: *mut usize,
    ) -> bool;
    fn web_css_declaration_parent_rule(declaration: *mut c_void) -> *mut c_void;
}

/// The ID that LibWeb gives a CSS property that is not a custom one, as a Web::CSS::PropertyID.
#[derive(Clone, Copy)]
pub(crate) struct CSSPropertyID(pub(crate) u16);

/// What every interface that inherits from CSSStyleDeclaration has: the Web::CSS::CSSStyleDeclaration that holds the
/// declarations, or the rule whose descriptors they are.
#[derive(Trace)]
pub(crate) enum CSSStyleDeclaration {
    Cpp(CppCell),
    Descriptors(AnyCSSRule, #[gc(untraced)] u8),
}

unsafe extern "C" {
    fn web_css_rule_prepare_declarations_change(rule: *mut c_void);
    fn web_css_rule_descriptors_changed(rule: *mut c_void, src_changed: bool, affects_font_matching: bool);
}

/// AtRuleID::FontFace.
const FONT_FACE_AT_RULE: u8 = 0;

impl Wrappable for CSSStyleDeclaration {}

/// What a step that LibWeb runs says: `Ok` if it succeeded, and the message of the exception otherwise.
fn result_of_step(succeeded: bool, error_message: usize) -> WebIdlResult<()> {
    if succeeded {
        return Ok(());
    }
    // SAFETY: LibWeb hands over the message of the exception.
    let message = unsafe { Utf16String::from_raw_owned(error_message) };
    Err(Exception::Dom("NoModificationAllowedError", message))
}

impl CSSStyleDeclaration {
    pub(crate) fn new(declaration: CppCell) -> Self {
        Self::Cpp(declaration)
    }

    fn cell(&self) -> *mut c_void {
        match self {
            Self::Cpp(declaration) => declaration.as_ptr(),
            Self::Descriptors(..) => unreachable!("only a declaration of C++ has a cell"),
        }
    }

    fn descriptors_changed(rule: AnyCSSRule, src_changed: bool, affects_font_matching: bool) {
        // SAFETY: The cell is that of a live rule.
        unsafe { web_css_rule_descriptors_changed(rule.cell(), src_changed, affects_font_matching) };
    }

    fn descriptor_changed(rule: AnyCSSRule, property: &Utf16String) {
        let name = String::from_utf16_lossy(&property.to_utf16()).to_ascii_lowercase();
        let affects_font_matching = matches!(
            name.as_str(),
            "font-family" | "font-weight" | "font-style" | "font-width" | "font-stretch"
        );
        Self::descriptors_changed(rule, name == "src", affects_font_matching);
    }

    fn prepare(rule: AnyCSSRule) -> impl FnOnce() {
        // SAFETY: The cell is that of a live rule.
        move || unsafe { web_css_rule_prepare_declarations_change(rule.cell()) }
    }

    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-setproperty
    fn set_descriptor(rule: AnyCSSRule, at_rule: u8, property: Utf16String, value: Utf16String, priority: Utf16String) {
        // 3. If value is the empty string, invoke removeProperty() with property as argument and return.
        if value.is_empty() {
            Self::remove_descriptor(rule, at_rule, property);
            return;
        }
        let updated =
            rule.native_rule()
                .set_descriptor_property(at_rule, &property, &value, &priority, Self::prepare(rule));

        // 10. If updated is true, update style attribute for the CSS declaration block.
        if updated || at_rule == FONT_FACE_AT_RULE {
            Self::descriptor_changed(rule, &property);
        }
    }

    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-removeproperty
    fn remove_descriptor(rule: AnyCSSRule, at_rule: u8, property: Utf16String) -> Utf16String {
        let (value, removed) = rule
            .native_rule()
            .remove_descriptor_property(at_rule, &property, Self::prepare(rule));

        // 7. If removed is true, Update style attribute for the CSS declaration block.
        if removed {
            Self::descriptor_changed(rule, &property);
        }

        // 8. Return value.
        value
    }

    /// The C++ object that the wrappers of the object hold as their wrappable, which the wrapper caches of LibWeb's C++
    /// bindings look for.
    pub(crate) fn as_cpp_parent(&self) -> Option<NonNull<c_void>> {
        match self {
            Self::Cpp(declaration) => NonNull::new(declaration.as_ptr()),
            Self::Descriptors(..) => None,
        }
    }

    pub(crate) fn set_owner<T: Interface>(&self, owner: Ref<T>) {
        // SAFETY: The cells are live, and the owner keeps the declaration alive.
        unsafe { web_css_declaration_set_owner(self.cell(), T::INTERFACE_NAME, cell_into_abi(owner)) };
    }

    /// The value of the property or descriptor, whose name is one the bindings know.
    pub(crate) fn get(&self, name: &'static str) -> Utf16String {
        if let Self::Descriptors(rule, at_rule) = self {
            return rule
                .native_rule()
                .descriptor_property_value(*at_rule, &Utf16String::from_utf8(name));
        }
        // SAFETY: The cell is live, the name is lent for the call, and LibWeb hands over the string.
        unsafe { Utf16String::from_raw_owned(web_css_declaration_get_by_name(self.cell(), name.as_ptr(), name.len())) }
    }

    /// Sets the property or descriptor, whose name is one the bindings know.
    pub(crate) fn set(&self, name: &'static str, value: Utf16String) -> WebIdlResult<()> {
        if let Self::Descriptors(rule, at_rule) = self {
            Self::set_descriptor(
                *rule,
                *at_rule,
                Utf16String::from_utf8(name),
                value,
                Utf16String::default(),
            );
            return Ok(());
        }
        let mut error_message = 0;
        // SAFETY: The cell is live, the name is lent for the call, and the value is handed over.
        let succeeded = unsafe {
            web_css_declaration_set_by_name(
                self.cell(),
                name.as_ptr(),
                name.len(),
                value.into_raw(),
                &raw mut error_message,
            )
        };
        result_of_step(succeeded, error_message)
    }

    /// The value of the CSS property `property`, of a declaration that is a CSSStyleProperties.
    pub(crate) fn get_by_id(&self, property: CSSPropertyID) -> Utf16String {
        // SAFETY: The cell is a live CSSStyleProperties, and LibWeb hands over the string.
        unsafe { Utf16String::from_raw_owned(web_css_style_properties_get_by_id(self.cell(), property.0)) }
    }

    /// Sets the CSS property `property`, of a declaration that is a CSSStyleProperties.
    pub(crate) fn set_by_id(&self, property: CSSPropertyID, value: Utf16String) -> WebIdlResult<()> {
        let mut error_message = 0;
        // SAFETY: The cell is a live CSSStyleProperties, and the value is handed over.
        let succeeded = unsafe {
            web_css_style_properties_set_by_id(self.cell(), property.0, value.into_raw(), &raw mut error_message)
        };
        result_of_step(succeeded, error_message)
    }

    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-csstext
    pub(crate) fn css_text(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        if let Self::Descriptors(rule, _) = self {
            return Ok(rule.native_rule().descriptors_serialized());
        }
        // SAFETY: The cell is live, and LibWeb hands over the string.
        Ok(unsafe { Utf16String::from_raw_owned(web_css_declaration_css_text(self.cell())) })
    }

    pub(crate) fn set_css_text(&self, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        if let Self::Descriptors(rule, at_rule) = *self {
            let src = || {
                rule.native_rule()
                    .descriptor_property_value(at_rule, &Utf16String::from_utf8("src"))
            };
            let previous_src = (at_rule == FONT_FACE_AT_RULE).then(src);

            // 2. Empty the declarations.
            // 3. Parse the given value and, if the return value is not the empty list, insert the items in the list into
            //    the declarations, in specified order.
            Self::prepare(rule)();
            rule.native_rule().set_descriptors_css_text(at_rule, &value);

            // 4. Update style attribute for the CSS declaration block.
            Self::descriptors_changed(rule, previous_src.is_some_and(|previous| previous != src()), true);
            return Ok(());
        }
        let mut error_message = 0;
        // SAFETY: The cell is live, and the value is handed over.
        let succeeded =
            unsafe { web_css_declaration_set_css_text(self.cell(), value.into_raw(), &raw mut error_message) };
        result_of_step(succeeded, error_message)
    }

    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-length
    pub(crate) fn length(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        let length = match self {
            // SAFETY: The cell is live.
            Self::Cpp(declaration) => unsafe { web_css_declaration_length(declaration.as_ptr()) },
            Self::Descriptors(rule, _) => rule.native_rule().descriptors_length(),
        };
        Ok(u32::try_from(length).expect("a declaration block has fewer than 2^32 declarations"))
    }

    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-item
    pub(crate) fn item(&self, _: &BrandedCallContext<'_>, index: u32) -> WebIdlResult<Utf16String> {
        if let Self::Descriptors(rule, _) = self {
            return Ok(rule.native_rule().descriptors_item(index as usize));
        }
        // SAFETY: The cell is live, and LibWeb hands over the string.
        Ok(unsafe { Utf16String::from_raw_owned(web_css_declaration_item(self.cell(), index as usize)) })
    }

    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-getpropertyvalue
    pub(crate) fn get_property_value(
        &self,
        _: &BrandedCallContext<'_>,
        property: Utf16String,
    ) -> WebIdlResult<Utf16String> {
        if let Self::Descriptors(rule, at_rule) = self {
            return Ok(rule.native_rule().descriptor_property_value(*at_rule, &property));
        }
        // SAFETY: The cell is live, the name is handed over, and LibWeb hands over the string.
        Ok(unsafe {
            Utf16String::from_raw_owned(web_css_declaration_get_property_value(self.cell(), property.into_raw()))
        })
    }

    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-getpropertypriority
    pub(crate) fn get_property_priority(
        &self,
        _: &BrandedCallContext<'_>,
        property: Utf16String,
    ) -> WebIdlResult<Utf16String> {
        if let Self::Descriptors(..) = self {
            // AD-HOC: It's not valid for descriptors to be !important.
            return Ok(Utf16String::default());
        }
        // SAFETY: The cell is live, the name is handed over, and LibWeb hands over the string.
        Ok(unsafe {
            Utf16String::from_raw_owned(web_css_declaration_get_property_priority(
                self.cell(),
                property.into_raw(),
            ))
        })
    }

    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-setproperty
    pub(crate) fn set_property(
        &self,
        _: &BrandedCallContext<'_>,
        property: Utf16String,
        value: Utf16String,
        priority: Utf16String,
    ) -> WebIdlResult<()> {
        if let Self::Descriptors(rule, at_rule) = *self {
            Self::set_descriptor(rule, at_rule, property, value, priority);
            return Ok(());
        }
        let mut error_message = 0;
        // SAFETY: The cell is live, and the strings are handed over.
        let succeeded = unsafe {
            web_css_declaration_set_property(
                self.cell(),
                property.into_raw(),
                value.into_raw(),
                priority.into_raw(),
                &raw mut error_message,
            )
        };
        result_of_step(succeeded, error_message)
    }

    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-removeproperty
    pub(crate) fn remove_property(
        &self,
        _: &BrandedCallContext<'_>,
        property: Utf16String,
    ) -> WebIdlResult<Utf16String> {
        if let Self::Descriptors(rule, at_rule) = *self {
            return Ok(Self::remove_descriptor(rule, at_rule, property));
        }
        let mut removed_value = 0;
        let mut error_message = 0;
        // SAFETY: The cell is live, and the name is handed over.
        let succeeded = unsafe {
            web_css_declaration_remove_property(
                self.cell(),
                property.into_raw(),
                &raw mut removed_value,
                &raw mut error_message,
            )
        };
        result_of_step(succeeded, error_message)?;
        // SAFETY: LibWeb hands over the value.
        Ok(unsafe { Utf16String::from_raw_owned(removed_value) })
    }

    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-parentrule
    pub(crate) fn parent_rule(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<AnyCSSRule>> {
        if let Self::Descriptors(rule, _) = self {
            return Ok(Some(*rule));
        }
        // SAFETY: The cell is live.
        let rule = unsafe { web_css_declaration_parent_rule(self.cell()) };
        if rule.is_null() {
            return Ok(None);
        }
        // SAFETY: LibWeb returns the live cell of a rule.
        Ok(Some(unsafe { rule_from_abi(InterfaceCell::from_raw(rule)) }))
    }
}
