/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CSSStyleDeclaration, https://drafts.csswg.org/cssom/#the-cssstyledeclaration-interface

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use libweb_rust::NativeDeclarationBlock;
use libweb_rust::is_accepted_position_try_property;
use libweb_rust::sheet_input::{flush_deferred_style_change_events, rule_declarations_changed};
use libweb_rust::typed_om::{RetainedStyleValue, property_from_name};

use super::css_font_face_rule::handle_descriptor_change;
use super::css_rule::AnyCSSRule;
use super::exports::rule_from_abi;
use super::style_property_map_read_only::SERIALIZATION_MODE_NORMAL;
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::interface::{Interface, InterfaceCell, Ref, Wrappable, cell_into_abi};
use crate::bindings::world::{BrandedCallContext, on_main_thread};
use crate::bindings::{Exception, WebIdlResult};

unsafe extern "C" {
    fn web_css_declaration_set_owner(declaration: *mut c_void, interface_name: u16, owner: *mut c_void);
    fn web_css_style_properties_get_by_id(declaration: *mut c_void, property_id: u16) -> usize;
    fn web_css_declaration_in_quirks_mode(declaration: *mut c_void) -> bool;
    fn web_css_declaration_length(declaration: *mut c_void) -> usize;
    fn web_css_declaration_item(declaration: *mut c_void, index: usize) -> usize;
    fn web_css_declaration_get_property_value(declaration: *mut c_void, property: usize) -> usize;
    fn web_css_declaration_parent_rule(declaration: *mut c_void) -> *mut c_void;
    fn web_css_declaration_prepare_change(declaration: *mut c_void);
    fn web_css_declaration_changed(declaration: *mut c_void);
    fn web_css_declaration_set_css_text(declaration: *mut c_void, text: usize);
}

/// The ID that LibWeb gives a CSS property that is not a custom one, as a Web::CSS::PropertyID.
#[derive(Clone, Copy)]
pub(crate) struct CSSPropertyID(pub(crate) u16);

/// What every interface that inherits from CSSStyleDeclaration has: the Web::CSS::CSSStyleProperties of a computed
/// style, the one that holds declarations with their block, or the rule whose descriptors they are.
#[derive(Trace)]
pub(crate) enum CSSStyleDeclaration {
    Computed(CppCell),
    Declared(CppCell, #[gc(untraced)] NonNull<NativeDeclarationBlock>),
    Descriptors(AnyCSSRule, #[gc(untraced)] u8),
}

/// AtRuleID::FontFace.
const FONT_FACE_AT_RULE: u8 = 0;

const COMPUTED_STYLE_MESSAGE: &str = "Cannot modify properties in result of getComputedStyle()";

impl Wrappable for CSSStyleDeclaration {}

fn no_modification_allowed(message: &str) -> Exception {
    Exception::Dom("NoModificationAllowedError", Utf16String::from_utf8(message))
}

impl CSSStyleDeclaration {
    /// The object of the declarations of the cell, whose block is null for a computed style.
    pub(crate) fn new(declaration: CppCell, block: *const NativeDeclarationBlock) -> Self {
        match NonNull::new(block.cast_mut()) {
            Some(block) => Self::Declared(declaration, block),
            None => Self::Computed(declaration),
        }
    }

    pub(crate) fn cell(&self) -> *mut c_void {
        match self {
            Self::Computed(declaration) | Self::Declared(declaration, _) => declaration.as_ptr(),
            Self::Descriptors(..) => unreachable!("only a declaration of C++ has a cell"),
        }
    }

    /// The block of declarations, unless this is a computed style or the descriptors of a rule.
    pub(crate) fn block(&self) -> Option<&NativeDeclarationBlock> {
        match self {
            // SAFETY: The block belongs to the declaration, which the cell keeps alive.
            Self::Declared(_, block) => Some(unsafe { block.as_ref() }),
            _ => None,
        }
    }

    /// Runs the change between the steps that LibWeb runs before the declarations change and after they changed.
    pub(crate) fn change_declarations(&self, change: impl FnOnce(&NativeDeclarationBlock) -> bool) {
        let block = self.block().expect("only declarations change");
        // SAFETY: The cell is that of a live declaration.
        unsafe { web_css_declaration_prepare_change(self.cell()) };
        if change(block) {
            // SAFETY: The cell is that of a live declaration.
            unsafe { web_css_declaration_changed(self.cell()) };
        }
    }

    pub(crate) fn parse_value(&self, property_id: u16, text: &Utf16String) -> Option<RetainedStyleValue> {
        // SAFETY: The declaration keeps its C++ cell alive. Its owner may have changed documents.
        let in_quirks_mode = unsafe { web_css_declaration_in_quirks_mode(self.cell()) };
        libweb_rust::typed_om::parse_declaration_value(property_id, text, in_quirks_mode)
    }

    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-setproperty
    fn set_declared_property(&self, property: &Utf16String, value: Utf16String, priority: Utf16String) {
        // 2. If property is not a custom property, follow these substeps:
        //    1. Let property be property converted to ASCII lowercase.
        //    2. If property is not a case-sensitive match for a supported CSS property, then return.
        let Some((name, property_id)) = property_from_name(property) else {
            return;
        };

        // https://drafts.csswg.org/css-anchor-position-1/#fallback-rule
        // The @position-try rule only accepts the following accepted @position-try properties [...]
        // It is invalid to use !important on the properties in the <declaration-list>.
        if matches!(self.parent_rule_object(), Some(AnyCSSRule::CSSPositionTryRule(_)))
            && (!is_accepted_position_try_property(property_id) || !priority.is_empty())
        {
            return;
        }
        self.set_supported_property(property_id, &name, value, &priority);
    }

    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-setproperty
    fn set_supported_property(&self, property_id: u16, name: &Utf16String, value: Utf16String, priority: &Utf16String) {
        // 3. If value is the empty string, invoke removeProperty() with property as argument and return.
        if value.is_empty() {
            self.remove_declared_property(property_id, name);
            return;
        }

        // 4. If priority is not the empty string and is not an ASCII case-insensitive match for the string
        //    "important", then return.
        let important = !priority.is_empty();
        if important && !String::from_utf16_lossy(&priority.to_utf16()).eq_ignore_ascii_case("important") {
            return;
        }

        // 5. Let component value list be the result of parsing value for property property.
        // 6. If component value list is null, then return.
        let Some(component_value_list) = self.parse_value(property_id, &value) else {
            return;
        };

        // 10. If updated is true, update style attribute for the CSS declaration block.
        self.change_declarations(|block| block.cssom_set(property_id, name, component_value_list, important));
    }

    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-removeproperty
    pub(crate) fn remove_declared_property(&self, property_id: u16, name: &Utf16String) -> Utf16String {
        // 3. Let value be the return value of invoking getPropertyValue() with property as argument.
        let value = self.declared_value(property_id, name);

        // 7. If removed is true, Update style attribute for the CSS declaration block.
        self.change_declarations(|block| block.cssom_remove(property_id, name));

        // 8. Return value.
        value
    }

    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-getpropertyvalue
    fn declared_value(&self, property_id: u16, name: &Utf16String) -> Utf16String {
        self.block()
            .and_then(|block| block.cssom_declaration(property_id, name))
            .map_or_else(Utf16String::default, |(value, _)| {
                value.serialize(SERIALIZATION_MODE_NORMAL)
            })
    }

    fn parent_rule_object(&self) -> Option<AnyCSSRule> {
        if let Self::Descriptors(rule, _) = self {
            return Some(*rule);
        }
        // SAFETY: The cell is live.
        let rule = unsafe { web_css_declaration_parent_rule(self.cell()) };
        // SAFETY: LibWeb returns the live cell of a rule, if there is one.
        (!rule.is_null()).then(|| unsafe { rule_from_abi(InterfaceCell::from_raw(rule)) })
    }

    fn descriptors_changed(rule: AnyCSSRule, src_changed: bool, affects_font_matching: bool) {
        let Some(sheet) = rule.style_sheet() else {
            return;
        };
        let (vm, sheet) = (Vm::of_this_thread(), sheet.native());
        match rule {
            AnyCSSRule::CSSFontFaceRule(_) => {
                handle_descriptor_change(vm, sheet, rule.native_rule(), src_changed, affects_font_matching);
            }
            AnyCSSRule::CSSFunctionDeclarations(_) => {
                rule_declarations_changed(on_main_thread(vm), sheet, rule.native_rule());
            }
            _ => {}
        }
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
        move || {
            if let Some(sheet) = rule.style_sheet() {
                flush_deferred_style_change_events(on_main_thread(Vm::of_this_thread()), sheet.native());
            }
        }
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
            Self::Computed(declaration) | Self::Declared(declaration, _) => NonNull::new(declaration.as_ptr()),
            Self::Descriptors(..) => None,
        }
    }

    pub(crate) fn set_owner<T: Interface>(&self, owner: Ref<T>) {
        // SAFETY: The cells are live, and the owner keeps the declaration alive.
        unsafe { web_css_declaration_set_owner(self.cell(), T::INTERFACE_NAME, cell_into_abi(owner)) };
    }

    /// The value of the property or descriptor, whose name is one the bindings know.
    pub(crate) fn get(&self, name: &'static str) -> Utf16String {
        let name = Utf16String::from_utf8(name);
        if let Self::Descriptors(rule, at_rule) = self {
            return rule.native_rule().descriptor_property_value(*at_rule, &name);
        }
        let (name, property_id) = property_from_name(&name).expect("the bindings know the property");
        if let Self::Declared(..) = self {
            return self.declared_value(property_id, &name);
        }
        self.get_by_id(CSSPropertyID(property_id))
    }

    /// Sets the property or descriptor, whose name is one the bindings know.
    pub(crate) fn set(&self, name: &'static str, value: Utf16String) -> WebIdlResult<()> {
        self.set_property_impl(Utf16String::from_utf8(name), value, Utf16String::default())
    }

    /// The value of the CSS property `property`, of a declaration that is a CSSStyleProperties.
    pub(crate) fn get_by_id(&self, property: CSSPropertyID) -> Utf16String {
        if let Self::Declared(..) = self {
            return self.declared_value(property.0, &Utf16String::default());
        }
        // SAFETY: The cell is a live CSSStyleProperties, and LibWeb hands over the string.
        unsafe { Utf16String::from_raw_owned(web_css_style_properties_get_by_id(self.cell(), property.0)) }
    }

    /// Sets the CSS property `property`, of a declaration that is a CSSStyleProperties.
    pub(crate) fn set_by_id(&self, property: CSSPropertyID, value: Utf16String) -> WebIdlResult<()> {
        // 1. If the computed flag is set, then throw a NoModificationAllowedError exception.
        if let Self::Computed(_) = self {
            return Err(no_modification_allowed(COMPUTED_STYLE_MESSAGE));
        }
        // NB: Step 2 has nothing to do for a property that the caller names by its ID.
        self.set_supported_property(property.0, &Utf16String::default(), value, &Utf16String::default());
        Ok(())
    }

    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-setproperty
    fn set_property_impl(&self, property: Utf16String, value: Utf16String, priority: Utf16String) -> WebIdlResult<()> {
        match *self {
            Self::Descriptors(rule, at_rule) => Self::set_descriptor(rule, at_rule, property, value, priority),
            // 1. If the computed flag is set, then throw a NoModificationAllowedError exception.
            Self::Computed(_) => return Err(no_modification_allowed(COMPUTED_STYLE_MESSAGE)),
            Self::Declared(..) => self.set_declared_property(&property, value, priority),
        }
        Ok(())
    }

    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-csstext
    pub(crate) fn css_text(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(match self {
            Self::Descriptors(rule, _) => rule.native_rule().descriptors_serialized(),
            // 1. If the computed flag is set, then return the empty string.
            Self::Computed(_) => Utf16String::default(),
            // 2. Return the result of serializing the declarations.
            Self::Declared(..) => self.block().expect("declared").cssom_serialized(),
        })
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
        // 1. If the readonly flag is set, then throw a NoModificationAllowedError exception.
        if let Self::Computed(_) = self {
            return Err(no_modification_allowed(
                "Cannot modify properties: CSSStyleProperties is read-only.",
            ));
        }

        // 2. Empty the declarations.
        // 3. Parse the given value and, if the return value is not the empty list, insert the items in the list into the
        //    declarations, in specified order.
        // 4. Update style attribute for the CSS declaration block.
        self.change_declarations(|_| {
            // SAFETY: The cell is live, and the value is handed over.
            unsafe { web_css_declaration_set_css_text(self.cell(), value.into_raw()) };
            true
        });
        Ok(())
    }

    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-length
    pub(crate) fn length(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        let length = match self {
            // SAFETY: The cell is live.
            Self::Computed(declaration) => unsafe { web_css_declaration_length(declaration.as_ptr()) },
            Self::Declared(..) => self.block().expect("declared").cssom_length(),
            Self::Descriptors(rule, _) => rule.native_rule().descriptors_length(),
        };
        Ok(u32::try_from(length).expect("a declaration block has fewer than 2^32 declarations"))
    }

    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-item
    pub(crate) fn item(&self, _: &BrandedCallContext<'_>, index: u32) -> WebIdlResult<Utf16String> {
        if let Self::Descriptors(rule, _) = self {
            return Ok(rule.native_rule().descriptors_item(index as usize));
        }
        if let Some(block) = self.block() {
            return Ok(block.cssom_item(index as usize));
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
        if let Self::Declared(..) = self {
            return Ok(property_from_name(&property)
                .map_or_else(Utf16String::default, |(name, id)| self.declared_value(id, &name)));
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
        // NB: Computed style declarations never have the !important flag set.
        // AD-HOC: It's not valid for descriptors to be !important.
        let important = self.block().is_some_and(|block| {
            property_from_name(&property)
                .and_then(|(name, id)| block.cssom_declaration(id, &name))
                .is_some_and(|(_, important)| important)
        });
        Ok(if important {
            Utf16String::from_utf8("important")
        } else {
            Utf16String::default()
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
        self.set_property_impl(property, value, priority)
    }

    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-removeproperty
    pub(crate) fn remove_property(
        &self,
        _: &BrandedCallContext<'_>,
        property: Utf16String,
    ) -> WebIdlResult<Utf16String> {
        match *self {
            Self::Descriptors(rule, at_rule) => Ok(Self::remove_descriptor(rule, at_rule, property)),
            // 1. If the readonly flag is set, then throw a NoModificationAllowedError exception.
            Self::Computed(_) => Err(no_modification_allowed(
                "Cannot remove property: CSSStyleProperties is read-only.",
            )),
            // 2. If property is not a custom property, let property be property converted to ASCII lowercase.
            // NB: The spec doesn't reject invalid property names, it just lets them pass through. Attempting to remove
            //     a non-existent property is a no-op.
            Self::Declared(..) => Ok(
                property_from_name(&property).map_or_else(Utf16String::default, |(name, id)| {
                    self.remove_declared_property(id, &name)
                }),
            ),
        }
    }

    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-parentrule
    pub(crate) fn parent_rule(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<AnyCSSRule>> {
        Ok(self.parent_rule_object())
    }
}
