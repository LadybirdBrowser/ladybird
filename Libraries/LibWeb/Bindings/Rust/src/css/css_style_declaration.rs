/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! CSSStyleDeclaration, https://drafts.csswg.org/cssom/#the-cssstyledeclaration-interface

use core::cell::Cell;

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};

use libweb_rust::at_rule_id;
use libweb_rust::computed_style_read::ComputedStyleDeclarations;
use libweb_rust::dom::inline_style;
use libweb_rust::dom::node::NodeCell;
use libweb_rust::is_accepted_position_try_property;
use libweb_rust::sheet_input::{flush_deferred_style_change_events, rule_declarations_changed};
use libweb_rust::typed_om::{RetainedStyleValue, property_from_name};
use libweb_rust::{CssomDeclarationContext, NativeDeclarationBlock};

use super::css_font_face_rule::handle_descriptor_change;
use super::css_rule::{AnyCSSRule, on_main_thread};
use super::style_property_map_read_only::{SERIALIZATION_MODE_NORMAL, SERIALIZATION_MODE_RESOLVED_VALUE};
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::interface::Wrappable;
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};

/// The ID that LibWeb gives a CSS property that is not a custom one, as a Web::CSS::PropertyID.
#[derive(Clone, Copy)]
pub(crate) struct CSSPropertyID(pub(crate) u16);

/// The declarations of a computed style, whose owner node is an element or one of its pseudo-elements.
#[derive(Trace)]
pub(crate) struct ComputedDeclarations {
    /// The cell of a DOM::Element.
    element: CppCell,
    #[gc(untraced)]
    declarations: Box<ComputedStyleDeclarations>,
}

impl ComputedDeclarations {
    fn element(&self) -> &NodeCell {
        // SAFETY: The cell is that of an element, which this keeps alive.
        unsafe { self.element.non_null().cast().as_ref() }
    }

    /// https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-getpropertyvalue
    fn property_value(&self, property_id: u16, name: &Utf16String) -> Utf16String {
        self.declarations
            .property_value(on_main_thread(), self.element(), property_id, name)
            .map_or_else(Utf16String::default, |value| {
                RetainedStyleValue::serialize_for_property(&value, SERIALIZATION_MODE_RESOLVED_VALUE, name)
            })
    }
}

/// What owns the declarations that are not computed.
#[derive(Trace)]
pub(crate) enum DeclarationsOwner {
    /// The owner node, the cell of a DOM::Element.
    /// https://drafts.csswg.org/cssom/#cssstyledeclaration-owner-node
    Element(CppCell),
    /// https://drafts.csswg.org/cssom/#cssstyledeclaration-parent-css-rule
    Rule(AnyCSSRule),
}

#[derive(Trace)]
pub(crate) struct DeclaredDeclarations {
    owner: DeclarationsOwner,
    #[gc(untraced)]
    block: NativeDeclarationBlock,
    /// https://drafts.csswg.org/cssom/#cssstyledeclaration-updating-flag
    #[gc(untraced)]
    is_updating: Cell<bool>,
}

impl DeclaredDeclarations {
    pub(crate) fn new(owner: DeclarationsOwner, block: NativeDeclarationBlock) -> Self {
        Self {
            owner,
            block,
            is_updating: Cell::new(false),
        }
    }

    pub(crate) fn block(&self) -> &NativeDeclarationBlock {
        &self.block
    }

    pub(crate) fn is_updating(&self) -> bool {
        self.is_updating.get()
    }

    fn owner_node(&self) -> Option<&NodeCell> {
        match &self.owner {
            // SAFETY: The cell is that of an element, which this keeps alive.
            DeclarationsOwner::Element(element) => Some(unsafe { element.non_null().cast().as_ref() }),
            DeclarationsOwner::Rule(_) => None,
        }
    }

    fn parent_rule(&self) -> Option<AnyCSSRule> {
        match self.owner {
            DeclarationsOwner::Element(_) => None,
            DeclarationsOwner::Rule(rule) => Some(rule),
        }
    }

    fn in_quirks_mode(&self) -> bool {
        if let Some(element) = self.owner_node() {
            return inline_style::in_quirks_mode(on_main_thread(), element);
        }
        self.parent_rule()
            .and_then(|rule| rule.parent_sheet())
            .is_some_and(|sheet| sheet.native().is_parsed_in_quirks_mode(on_main_thread()))
    }

    pub(crate) fn parse_value(
        &self,
        property_id: u16,
        name: &Utf16String,
        text: &Utf16String,
    ) -> Option<RetainedStyleValue> {
        libweb_rust::typed_om::parse_declaration_value(property_id, name, text, self.in_quirks_mode())
    }

    /// Runs the change between the steps that LibWeb runs before the declarations change and after they changed.
    pub(crate) fn change_declarations(&self, change: impl FnOnce(&NativeDeclarationBlock) -> bool) {
        match &self.owner {
            DeclarationsOwner::Element(_) => {
                let element = self.owner_node().expect("the owner is a node");
                inline_style::prepare_to_update_style_attribute(on_main_thread(), element);
            }
            DeclarationsOwner::Rule(rule) => flush_deferred_style_change_events_for_rule(*rule),
        }
        if change(&self.block) {
            self.declarations_changed();
        }
    }

    /// Updates the style attribute, or invalidates the style of the owners, after the declarations changed.
    fn declarations_changed(&self) {
        self.update_style_attribute();

        // Non-standard: Invalidate style for the owners of our containing sheet, if any.
        if let Some(rule) = self.parent_rule()
            && let Some(sheet) = rule.parent_sheet()
        {
            rule_declarations_changed(on_main_thread(), sheet.native(), rule.native_rule());
        }
    }

    // https://drafts.csswg.org/cssom/#update-style-attribute-for
    fn update_style_attribute(&self) {
        // 1. Assert: declaration block’s computed flag is unset.
        // NB: Computed declarations are of another type.

        // 2. Let owner node be declaration block’s owner node.
        // 3. If owner node is null, then return.
        let Some(owner_node) = self.owner_node() else {
            return;
        };
        inline_style::update_style_attribute(
            on_main_thread(),
            owner_node,
            || self.block.cssom_serialized(),
            &self.is_updating,
        );
    }

    /// Empties the declarations, and inserts those that the text parses as.
    pub(crate) fn set_declarations_from_text(&self, text: &Utf16String) {
        let context = match self.owner {
            DeclarationsOwner::Rule(AnyCSSRule::CSSPositionTryRule(_)) => CssomDeclarationContext::PositionTry,
            _ => CssomDeclarationContext::Style,
        };
        self.block.cssom_set_text(text, context, self.in_quirks_mode());
    }

    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-setproperty
    fn set_property(&self, property: &Utf16String, value: Utf16String, priority: &Utf16String) {
        // 2. If property is not a custom property, follow these substeps:
        //    1. Let property be property converted to ASCII lowercase.
        //    2. If property is not a case-sensitive match for a supported CSS property, then return.
        let Some((_, property_id)) = property_from_name(property) else {
            return;
        };

        // https://drafts.csswg.org/css-anchor-position-1/#fallback-rule
        // The @position-try rule only accepts the following accepted @position-try properties [...]
        // It is invalid to use !important on the properties in the <declaration-list>.
        if matches!(self.owner, DeclarationsOwner::Rule(AnyCSSRule::CSSPositionTryRule(_)))
            && (!is_accepted_position_try_property(property_id) || !priority.is_empty())
        {
            return;
        }
        self.set_supported_property(property_id, property, &value, priority);
    }

    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-setproperty
    pub(crate) fn set_supported_property(
        &self,
        property_id: u16,
        name: &Utf16String,
        value: &Utf16String,
        priority: &Utf16String,
    ) {
        // 3. If value is the empty string, invoke removeProperty() with property as argument and return.
        if value.is_empty() {
            self.remove_property(property_id, name);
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
        let Some(component_value_list) = self.parse_value(property_id, name, value) else {
            return;
        };

        // 10. If updated is true, update style attribute for the CSS declaration block.
        self.change_declarations(|block| block.cssom_set(property_id, name, component_value_list, important));
    }

    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-removeproperty
    pub(crate) fn remove_property(&self, property_id: u16, name: &Utf16String) -> Utf16String {
        // 3. Let value be the return value of invoking getPropertyValue() with property as argument.
        let value = self.property_value(property_id, name);

        // 7. If removed is true, Update style attribute for the CSS declaration block.
        self.change_declarations(|block| block.cssom_remove(property_id, name));

        // 8. Return value.
        value
    }

    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-getpropertyvalue
    fn property_value(&self, property_id: u16, name: &Utf16String) -> Utf16String {
        self.block
            .cssom_value(property_id, name)
            .map_or_else(Utf16String::default, |value| {
                value.serialize_for_property(SERIALIZATION_MODE_NORMAL, name)
            })
    }
}

/// What every interface that inherits from CSSStyleDeclaration has.
#[derive(Trace)]
pub(crate) enum CSSStyleDeclaration {
    /// A computed style, which has no declarations if its owner node is null.
    Computed(Option<ComputedDeclarations>),
    Declared(DeclaredDeclarations),
    /// The rule whose descriptors these are, and the at-rule.
    Descriptors(AnyCSSRule, #[gc(untraced)] u8),
}

const COMPUTED_STYLE_MESSAGE: &str = "Cannot modify properties in result of getComputedStyle()";

/// What an interface that inherits from CSSStyleDeclaration says about its objects.
macro_rules! impl_declaration_wrappable {
    ($type:ty) => {
        impl crate::bindings::interface::Wrappable for $type {
            // NB: The blocks of rules share state with the whole document's style without synchronization.
            const TRACED_ON_OWNER_THREAD_ONLY: bool = true;
            const OWNS_EXTERNAL_MEMORY: bool = true;

            fn external_memory_size(&self) -> usize {
                self.declaration.memory_size()
            }
        }
    };
}
pub(crate) use impl_declaration_wrappable;

impl Wrappable for CSSStyleDeclaration {}

fn flush_deferred_style_change_events_for_rule(rule: AnyCSSRule) {
    if let Some(sheet) = rule.parent_sheet() {
        flush_deferred_style_change_events(on_main_thread(), sheet.native());
    }
}

impl CSSStyleDeclaration {
    /// The computed style of the element, or no declarations at all if there are none for it.
    pub(crate) fn computed(element: CppCell, declarations: Option<ComputedStyleDeclarations>) -> Self {
        Self::Computed(declarations.map(|declarations| ComputedDeclarations {
            element,
            declarations: Box::new(declarations),
        }))
    }

    pub(crate) fn memory_size(&self) -> usize {
        match self {
            Self::Computed(Some(computed)) => {
                size_of::<ComputedStyleDeclarations>().saturating_add(computed.declarations.external_memory_size())
            }
            Self::Declared(declared) => declared.block.cssom_external_memory_size(),
            Self::Computed(None) | Self::Descriptors(..) => 0,
        }
    }

    /// The declarations, unless this is a computed style or the descriptors of a rule.
    pub(crate) fn declared(&self) -> Option<&DeclaredDeclarations> {
        match self {
            Self::Declared(declared) => Some(declared),
            _ => None,
        }
    }

    fn parent_rule_object(&self) -> Option<AnyCSSRule> {
        match self {
            Self::Computed(_) => None,
            Self::Declared(declared) => declared.parent_rule(),
            Self::Descriptors(rule, _) => Some(*rule),
        }
    }

    fn descriptors_changed(rule: AnyCSSRule, src_changed: bool, affects_font_matching: bool) {
        let Some(sheet) = rule.parent_sheet() else {
            return;
        };
        let (vm, sheet) = (Vm::of_this_thread(), sheet.native());
        match rule {
            AnyCSSRule::CSSFontFaceRule(_) => {
                handle_descriptor_change(vm, sheet, rule.native_rule(), src_changed, affects_font_matching);
            }
            AnyCSSRule::CSSFunctionDeclarations(_) => {
                rule_declarations_changed(on_main_thread(), sheet, rule.native_rule());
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

    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-setproperty
    fn set_descriptor(rule: AnyCSSRule, at_rule: u8, property: Utf16String, value: Utf16String, priority: Utf16String) {
        // 3. If value is the empty string, invoke removeProperty() with property as argument and return.
        if value.is_empty() {
            Self::remove_descriptor(rule, at_rule, property);
            return;
        }
        let updated = rule
            .native_rule()
            .set_descriptor_property(at_rule, &property, &value, &priority, || {
                flush_deferred_style_change_events_for_rule(rule);
            });

        // 10. If updated is true, update style attribute for the CSS declaration block.
        if updated || at_rule == at_rule_id::FONT_FACE {
            Self::descriptor_changed(rule, &property);
        }
    }

    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-removeproperty
    fn remove_descriptor(rule: AnyCSSRule, at_rule: u8, property: Utf16String) -> Utf16String {
        let (value, removed) = rule.native_rule().remove_descriptor_property(at_rule, &property, || {
            flush_deferred_style_change_events_for_rule(rule);
        });

        // 7. If removed is true, Update style attribute for the CSS declaration block.
        if removed {
            Self::descriptor_changed(rule, &property);
        }

        // 8. Return value.
        value
    }

    /// The value of the property or descriptor, whose name is one the bindings know.
    pub(crate) fn get(&self, name: &'static str) -> Utf16String {
        let name = Utf16String::from_utf8(name);
        if let Self::Descriptors(rule, at_rule) = self {
            return rule.native_rule().descriptor_property_value(*at_rule, &name);
        }
        let (_, property_id) = property_from_name(&name).expect("the bindings know the property");
        self.supported_property_value(property_id, &name)
    }

    /// Sets the property or descriptor, whose name is one the bindings know.
    pub(crate) fn set(&self, name: &'static str, value: Utf16String) -> WebIdlResult<()> {
        self.set_property_impl(Utf16String::from_utf8(name), value, Utf16String::default())
    }

    // NB: Legacy aliases can have different syntax from the standard property.
    fn alias_name(name: &'static str) -> Utf16String {
        if name.starts_with('-') {
            Utf16String::from_utf8(name)
        } else {
            Utf16String::default()
        }
    }

    /// The value of the CSS property `property`, of a declaration that is a CSSStyleProperties.
    pub(crate) fn get_by_id(&self, property: CSSPropertyID, name: &'static str) -> Utf16String {
        self.supported_property_value(property.0, &Self::alias_name(name))
    }

    /// https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-getpropertyvalue
    fn supported_property_value(&self, property_id: u16, name: &Utf16String) -> Utf16String {
        match self {
            Self::Computed(None) => Utf16String::default(),
            Self::Computed(Some(computed)) => computed.property_value(property_id, name),
            Self::Declared(declared) => declared.property_value(property_id, name),
            Self::Descriptors(..) => unreachable!("a descriptor is no property"),
        }
    }

    /// Sets the CSS property `property`, of a declaration that is a CSSStyleProperties.
    pub(crate) fn set_by_id(
        &self,
        property: CSSPropertyID,
        name: &'static str,
        value: Utf16String,
    ) -> WebIdlResult<()> {
        // 1. If the computed flag is set, then throw a NoModificationAllowedError exception.
        let Some(declared) = self.declared() else {
            return Err(Exception::dom("NoModificationAllowedError", COMPUTED_STYLE_MESSAGE));
        };
        // NB: Step 2 has nothing to do for a property that the caller names by its ID.
        let name = Self::alias_name(name);
        declared.set_supported_property(property.0, &name, &value, &Utf16String::default());
        Ok(())
    }

    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-setproperty
    fn set_property_impl(&self, property: Utf16String, value: Utf16String, priority: Utf16String) -> WebIdlResult<()> {
        match self {
            Self::Descriptors(rule, at_rule) => Self::set_descriptor(*rule, *at_rule, property, value, priority),
            // 1. If the computed flag is set, then throw a NoModificationAllowedError exception.
            Self::Computed(_) => return Err(Exception::dom("NoModificationAllowedError", COMPUTED_STYLE_MESSAGE)),
            Self::Declared(declared) => declared.set_property(&property, value, &priority),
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
            Self::Declared(declared) => declared.block.cssom_serialized(),
        })
    }

    pub(crate) fn set_css_text(&self, _: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
        if let Self::Descriptors(rule, at_rule) = *self {
            let src = || {
                rule.native_rule()
                    .descriptor_property_value(at_rule, &Utf16String::from_utf8("src"))
            };
            let previous_src = (at_rule == at_rule_id::FONT_FACE).then(src);

            // 2. Empty the declarations.
            // 3. Parse the given value and, if the return value is not the empty list, insert the items in the list into
            //    the declarations, in specified order.
            flush_deferred_style_change_events_for_rule(rule);
            rule.native_rule().set_descriptors_css_text(at_rule, &value);

            // 4. Update style attribute for the CSS declaration block.
            Self::descriptors_changed(rule, previous_src.is_some_and(|previous| previous != src()), true);
            return Ok(());
        }
        // 1. If the readonly flag is set, then throw a NoModificationAllowedError exception.
        let Some(declared) = self.declared() else {
            return Err(Exception::dom(
                "NoModificationAllowedError",
                "Cannot modify properties: CSSStyleProperties is read-only.",
            ));
        };

        // 2. Empty the declarations.
        // 3. Parse the given value and, if the return value is not the empty list, insert the items in the list into the
        //    declarations, in specified order.
        // 4. Update style attribute for the CSS declaration block.
        declared.change_declarations(|_| {
            declared.set_declarations_from_text(&value);
            true
        });
        Ok(())
    }

    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-length
    pub(crate) fn length(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        let length = match self {
            Self::Computed(None) => 0,
            Self::Computed(Some(computed)) => computed.declarations.length(on_main_thread(), computed.element()),
            Self::Declared(declared) => declared.block.cssom_length(),
            Self::Descriptors(rule, _) => rule.native_rule().descriptors_length(),
        };
        Ok(u32::try_from(length).expect("a declaration block has fewer than 2^32 declarations"))
    }

    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-item
    pub(crate) fn item(&self, _: &BrandedCallContext<'_>, index: u32) -> WebIdlResult<Utf16String> {
        let index = index as usize;
        Ok(match self {
            Self::Computed(None) => Utf16String::default(),
            Self::Computed(Some(computed)) => computed.declarations.item(on_main_thread(), computed.element(), index),
            Self::Declared(declared) => declared.block.cssom_item(index),
            Self::Descriptors(rule, _) => rule.native_rule().descriptors_item(index),
        })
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
        Ok(
            property_from_name(&property).map_or_else(Utf16String::default, |(_, id)| {
                self.supported_property_value(id, &property)
            }),
        )
    }

    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-getpropertypriority
    pub(crate) fn get_property_priority(
        &self,
        _: &BrandedCallContext<'_>,
        property: Utf16String,
    ) -> WebIdlResult<Utf16String> {
        // NB: Computed style declarations never have the !important flag set.
        let important = if let Self::Descriptors(rule, at_rule) = self {
            rule.native_rule().descriptor_is_important(*at_rule, &property)
        } else {
            self.declared().is_some_and(|declared| {
                property_from_name(&property)
                    .and_then(|(name, id)| declared.block.cssom_declaration(id, &name))
                    .is_some_and(|(_, important)| important)
            })
        };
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
        match self {
            Self::Descriptors(rule, at_rule) => Ok(Self::remove_descriptor(*rule, *at_rule, property)),
            // 1. If the readonly flag is set, then throw a NoModificationAllowedError exception.
            Self::Computed(_) => Err(Exception::dom(
                "NoModificationAllowedError",
                "Cannot remove property: CSSStyleProperties is read-only.",
            )),
            // 2. If property is not a custom property, let property be property converted to ASCII lowercase.
            // NB: The spec doesn't reject invalid property names, it just lets them pass through. Attempting to remove
            //     a non-existent property is a no-op.
            Self::Declared(declared) => Ok(property_from_name(&property)
                .map_or_else(Utf16String::default, |(_, id)| declared.remove_property(id, &property))),
        }
    }

    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-parentrule
    pub(crate) fn parent_rule(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<AnyCSSRule>> {
        Ok(self.parent_rule_object())
    }
}
