/*
 * Copyright (c) 2025, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! StylePropertyMap, https://drafts.css-houdini.org/css-typed-om-1/#stylepropertymap

use ak::Utf16String;
use libjs_rust::api::{MarkedVec, Trace, Vm};
use libweb_rust::dom::bindings::InterfaceObjectRef;
use libweb_rust::typed_om::{RetainedStyleValue, property_is_shorthand, property_map_rejects_value};

use super::css_style_declaration::DeclaredDeclarations;
use super::css_style_properties::CSSStyleProperties;
use super::css_style_value::AnyCSSStyleValue;
use super::style_property_map_read_only::{
    Property, SERIALIZATION_MODE_NORMAL, SERIALIZATION_MODE_NORMAL_FOR_REPARSE, StylePropertyMapReadOnly,
};
use super::typed_om::{comma_separated_style_value_list, parse_values, to_rust_string};
use crate::bindings::conversions::UsvString;
use crate::bindings::interface::{Ref, Wrappable, allocate, inherits, interface_cell, interface_object_ref};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::css::css_style_value::PerformTypeCheck;

#[derive(Clone, Trace)]
pub(crate) enum CSSStyleValueOrUSVString {
    CSSStyleValue(AnyCSSStyleValue),
    USVString(#[gc(untraced)] UsvString),
}

fn any_have_non_matching_associated_property(property: &Utf16String, values: &[CSSStyleValueOrUSVString]) -> bool {
    values.iter().any(|value| {
        let CSSStyleValueOrUSVString::CSSStyleValue(value) = value else {
            return false;
        };
        value
            .style_value()
            .associated_property()
            .is_some_and(|associated_property| {
                // NB: A shorthand can retain the alias it was read through for serialization.
                //     Check the canonical property when the spellings differ.
                associated_property != property
                    && libweb_rust::typed_om::property_from_name(associated_property)
                        .is_none_or(|(name, _)| &name != property)
            })
    })
}

fn is_custom_property(property: &Property) -> bool {
    libweb_rust::typed_om::is_a_custom_property_name_string(&property.name)
}

fn is_list_valued(property: &Property) -> bool {
    libweb_rust::typed_om::property_is_list_valued(property.id)
}

// https://drafts.css-houdini.org/css-typed-om-1/#create-an-internal-representation
fn create_an_internal_representation(
    vm: &Vm,
    property: &Property,
    destination_name: &Utf16String,
    value: &CSSStyleValueOrUSVString,
) -> WebIdlResult<RetainedStyleValue> {
    let property_name = to_rust_string(&property.name);

    // To create an internal representation, given a string property and a string or CSSStyleValue value:
    let internal_representation = match value {
        CSSStyleValueOrUSVString::CSSStyleValue(css_style_value) => {
            let internal_representation = css_style_value.create_an_internal_representation(
                vm,
                property.id,
                destination_name,
                PerformTypeCheck::Yes,
            )?;
            // NB: The associated property is canonical, but an alias may accept a wider grammar.
            if !internal_representation.shorthand_accepts_name(destination_name) {
                return Err(Exception::type_error(
                    "Shorthand value does not match the property's grammar",
                ));
            }
            // INTEROP: Custom properties, including registered ones, only accept CSSUnparsedValue objects and
            //          CSS-wide keywords.
            if is_custom_property(property)
                && !matches!(css_style_value, AnyCSSStyleValue::CSSUnparsedValue(_))
                && !internal_representation.is_css_wide_keyword()
            {
                return Err(Exception::type_error(
                    "Custom properties only accept unparsed values and CSS-wide keywords",
                ));
            }
            internal_representation
        }
        CSSStyleValueOrUSVString::USVString(css_text) => {
            // If value is a USVString,
            //     Parse a CSSStyleValue with property property, cssText value, and parseMultiple set to false, and
            //     return the result.
            let values = parse_values(vm, destination_name.clone(), css_text.clone().into_utf16_string())?;
            let result = values.get(0).expect("a parsed value has an iteration");
            // AD-HOC: Result is a CSSStyleValue but we want an internal representation, so... convert it again I guess?
            result.create_an_internal_representation(vm, property.id, destination_name, PerformTypeCheck::Yes)?
        }
    };

    if let CSSStyleValueOrUSVString::CSSStyleValue(css_style_value) = value
        && let Some(numeric_value) = css_style_value.as_numeric()
        && !is_custom_property(property)
    {
        // INTEROP: Shape image thresholds accept typed numbers but not typed percentages.
        if property_name == "shape-image-threshold" && !numeric_value.numeric_type().matches_number(None) {
            return Err(Exception::type_error("Shape image thresholds require a number"));
        }

        // https://drafts.css-houdini.org/css-typed-om-1/#create-an-internal-representation
        // If value does not match the grammar of a list-valued property iteration of property, throw a TypeError.
        // NB: A property's component types do not establish that a numeric value alone matches its whole grammar.
        let serialized_value = internal_representation.serialize(SERIALIZATION_MODE_NORMAL);
        if libweb_rust::typed_om::parse_value_for_property(property.id, &serialized_value).is_none() {
            return Err(Exception::type_error(
                "Numeric value does not match the property's grammar",
            ));
        }
    }

    Ok(stored_iteration(property, &property_name, internal_representation))
}

/// The internal representations of `value`: one for each iteration of a string for a list-valued property, and
/// otherwise a single one.
///
/// INTEROP: The specification only uses the first iteration of a string, but other engines use all of them.
fn create_internal_representations(
    vm: &Vm,
    property: &Property,
    destination_name: &Utf16String,
    value: &CSSStyleValueOrUSVString,
) -> WebIdlResult<Vec<RetainedStyleValue>> {
    let CSSStyleValueOrUSVString::USVString(css_text) = value else {
        return Ok(vec![create_an_internal_representation(
            vm,
            property,
            destination_name,
            value,
        )?]);
    };
    if !is_list_valued(property) {
        return Ok(vec![create_an_internal_representation(
            vm,
            property,
            destination_name,
            value,
        )?]);
    }
    let property_name = to_rust_string(&property.name);
    parse_values(vm, destination_name.clone(), css_text.clone().into_utf16_string())?
        .values()
        .iter()
        .map(|value| {
            let internal_representation =
                value.create_an_internal_representation(vm, property.id, destination_name, PerformTypeCheck::Yes)?;
            Ok(stored_iteration(property, &property_name, internal_representation))
        })
        .collect()
}

/// `internal_representation` as style computation expects it.
fn stored_iteration(
    property: &Property,
    property_name: &str,
    internal_representation: RetainedStyleValue,
) -> RetainedStyleValue {
    // NB: An identifier of a list-valued property can be another value to the property parser, such as an easing
    //     function, a background size or a font family, which is what style computation and painting expect.
    if is_list_valued(property)
        && (internal_representation.is_custom_ident()
            || (internal_representation.is_keyword() && !internal_representation.is_css_wide_keyword()))
    {
        let serialized_value = internal_representation.serialize(SERIALIZATION_MODE_NORMAL);
        if let Some(parsed_value) = libweb_rust::typed_om::parse_value_for_property(property.id, &serialized_value) {
            return match parsed_value.value_list_items().as_deref() {
                Some([item]) => item.clone(),
                Some(_) => internal_representation,
                None => parsed_value,
            };
        }
    }

    // AD-HOC: Our parser represents a text-indent that is just a length-percentage as a text-indent value, and style
    //         computation expects that.
    if property_name == "text-indent" && internal_representation.is_length_percentage() {
        return internal_representation.into_text_indent();
    }

    internal_representation
}

/// The list of `values`, the iterations of the property.
fn list_of_iterations(property: &Property, values: Vec<RetainedStyleValue>) -> WebIdlResult<RetainedStyleValue> {
    let has_several_values = values.len() > 1;
    let list = comma_separated_style_value_list(values)?;

    // https://drafts.css-houdini.org/css-typed-om-1/#create-an-internal-representation
    // If value does not match the grammar of a list-valued property iteration of property, throw a TypeError.
    // NB: Each value is one of the property, but some, such as none, may not be in a list.
    if has_several_values && !is_custom_property(property) {
        let serialized_list = list.serialize(SERIALIZATION_MODE_NORMAL_FOR_REPARSE);
        if libweb_rust::typed_om::parse_value_for_property(property.id, &serialized_list).is_none() {
            return Err(Exception::type_error(&format!(
                "Property '{}' does not accept the value '{}'",
                to_rust_string(&property.name),
                to_rust_string(&serialized_list)
            )));
        }
    }
    Ok(list)
}

fn normalize_overflow_clip_margin_internal_representation(
    declaration: &DeclaredDeclarations,
    property: &Property,
    value: RetainedStyleValue,
) -> WebIdlResult<RetainedStyleValue> {
    let property_name = to_rust_string(&property.name);
    if !matches!(
        property_name.as_str(),
        "overflow-clip-margin" | "overflow-clip-margin-block" | "overflow-clip-margin-inline"
    ) {
        return Ok(value);
    }

    if value.is_shorthand()
        || value.is_unresolved()
        || value.is_pending_substitution()
        || value.is_guaranteed_invalid()
        || value.is_css_wide_keyword()
    {
        return Ok(value);
    }

    // https://drafts.css-houdini.org/css-typed-om-1/#create-an-internal-representation
    // If value is a CSSStyleValue subclass, if value does not match the grammar of a list-valued property
    // iteration of property, throw a TypeError.
    // NB: The serialization keeps the exact numbers, since it is parsed back into the value.
    let serialized_value = value.serialize(SERIALIZATION_MODE_NORMAL_FOR_REPARSE);
    declaration
        .parse_value(property.id, &property.name, &serialized_value)
        .ok_or_else(|| {
            Exception::type_error(&format!(
                "Property '{property_name}' does not accept the value '{}'",
                to_rust_string(&serialized_value)
            ))
        })
}

/// AD-HOC: To match the behavior of our parser we should store values of list-valued longhands as lists even if there
///         is only one value, except in some rare circumstances.
fn should_wrap_value_in_list(property: &Property, value: &RetainedStyleValue) -> bool {
    if property_is_shorthand(property.id) {
        return false;
    }

    if !is_list_valued(property) {
        return false;
    }

    // Values which are not yet fully resolved should not be wrapped in lists.
    !(value.is_unresolved()
        || value.is_pending_substitution()
        || value.is_guaranteed_invalid()
        || value.is_css_wide_keyword())
}

/// AD-HOC: A single keyword or identifier should be stored the way our parser stores it for the property. That is
///         either the keyword on its own, as for `box-shadow: none`, or a list with the identifier as its only item, as
///         for `container-name: foo`. So we parse it as a value of the property.
fn parsed_identifier_value(
    declaration: &DeclaredDeclarations,
    property: &Property,
    destination_name: &Utf16String,
    value: &RetainedStyleValue,
) -> Option<RetainedStyleValue> {
    if is_custom_property(property) {
        return None;
    }
    if !value.is_custom_ident() && !(value.is_keyword() && !value.is_css_wide_keyword()) {
        return None;
    }
    declaration.parse_value(
        property.id,
        destination_name,
        &value.serialize(SERIALIZATION_MODE_NORMAL),
    )
}

/// AD-HOC: Our parser represents the track sizes of grid-auto-columns and grid-auto-rows as a single track size list,
///         and style computation expects that.
fn grid_track_size_list(property: &Property, values: &[RetainedStyleValue]) -> Option<RetainedStyleValue> {
    let property_name = to_rust_string(&property.name);
    if !matches!(property_name.as_str(), "grid-auto-columns" | "grid-auto-rows") {
        return None;
    }
    let is_not_a_track_size = |value: &RetainedStyleValue| {
        value.is_grid_track_size_list()
            || value.is_unresolved()
            || value.is_pending_substitution()
            || value.is_guaranteed_invalid()
            || value.is_css_wide_keyword()
    };
    if values.iter().any(is_not_a_track_size) {
        return None;
    }
    Some(RetainedStyleValue::grid_track_size_list(values.to_vec()))
}

// https://drafts.css-houdini.org/css-typed-om-1/#stylepropertymap
#[derive(Trace)]
#[repr(C)]
pub(crate) struct StylePropertyMap {
    read_only: StylePropertyMapReadOnly,
}

impl Wrappable for StylePropertyMap {}

inherits!(StylePropertyMap, StylePropertyMapReadOnly, read_only);

/// A new StylePropertyMap of the declarations of the CSSStyleProperties, for libweb_rust.
pub(crate) fn create_style_property_map(properties: InterfaceObjectRef) -> InterfaceObjectRef {
    let vm = Vm::of_this_thread();
    interface_object_ref(StylePropertyMap::create(vm, interface_cell(&properties).object()))
}

impl StylePropertyMap {
    pub(crate) fn create(vm: &Vm, declaration: Ref<CSSStyleProperties>) -> Ref<Self> {
        allocate(vm, |_| Self {
            read_only: StylePropertyMapReadOnly::new_declared(declaration),
        })
    }

    fn set_property_style_value(&self, property: &Property, value: RetainedStyleValue) -> WebIdlResult<()> {
        if property_map_rejects_value(property.id, &value) {
            return Err(Exception::type_error(&format!(
                "Setting {} to '{}' is not allowed.",
                to_rust_string(&property.name),
                to_rust_string(&value.serialize(SERIALIZATION_MODE_NORMAL))
            )));
        }

        // NB: Style computation sets the longhands of a shorthand from the value that the parser makes of it.
        let value = if property_is_shorthand(property.id)
            && !value.is_shorthand()
            && !value.is_unresolved()
            && !value.is_pending_substitution()
            && !value.is_guaranteed_invalid()
            && !value.is_css_wide_keyword()
        {
            let serialized_value = value.serialize(SERIALIZATION_MODE_NORMAL_FOR_REPARSE);
            libweb_rust::typed_om::parse_value_for_property(property.id, &serialized_value).ok_or_else(|| {
                Exception::type_error(&format!(
                    "Property '{}' does not accept the value '{}'",
                    to_rust_string(&property.name),
                    to_rust_string(&serialized_value)
                ))
            })?
        } else {
            value
        };

        self.read_only.declared().change_declarations(|block| {
            block.cssom_append(property.id, &property.name, value);
            true
        });
        Ok(())
    }

    // https://drafts.css-houdini.org/css-typed-om-1/#dom-stylepropertymap-set
    pub(crate) fn set(
        &self,
        cx: &BrandedCallContext<'_>,
        property: UsvString,
        values: MarkedVec<'_, CSSStyleValueOrUSVString>,
    ) -> WebIdlResult<()> {
        // The set(property, ...values) method, when called on a StylePropertyMap this, must perform the following
        // steps:

        // 1. If property is not a custom property name string, set property to property ASCII lowercased.
        // 2. If property is not a valid CSS property, throw a TypeError.
        let property = Property::from_name(property.into_utf16_string())?;
        let name = to_rust_string(&property.requested_name);
        let values = values.values();

        // 3. If property is a single-valued property and values has more than one item, throw a TypeError.
        // NB: Custom properties should all be single-valued.
        if (is_custom_property(&property) || !is_list_valued(&property)) && values.len() > 1 {
            return Err(Exception::type_error(&format!(
                "Property '{name}' only accepts a single value"
            )));
        }

        // FIXME: The spec doesn't say how to handle empty `values`, but other browsers throw a TypeError so let's do
        //        that too - see https://github.com/w3c/css-houdini-drafts/issues/1176
        if values.is_empty() {
            return Err(Exception::type_error(&format!(
                "Property '{name}' requires at least one value"
            )));
        }

        // 4. If any of the items in values have a non-null [[associatedProperty]] internal slot, and that slot’s value
        //    is anything other than property, throw a TypeError.
        if any_have_non_matching_associated_property(&property.name, &values) {
            return Err(Exception::type_error(
                "One of the passed CSSStyleValues has a different associated property",
            ));
        }

        // 5. If the size of values is two or more, and one or more of the items are a CSSUnparsedValue or
        //    CSSVariableReferenceValue object, throw a TypeError.
        // NOTE: Having 2+ values implies that you’re setting multiple items of a list-valued property, but the presence
        //       of a var() function in the string-based OM disables all syntax parsing, including splitting into
        //       individual iterations (because there might be more commas inside of the var() value, so you can’t tell
        //       how many items are actually going to show up). This step’s restriction preserves the same semantics in
        //       the Typed OM.
        // FIXME: This is done as part of step 9, because we need to detect if a string value would be an
        //        CSSUnparsedValue or CSSVariableReferenceValue. Spec issue:
        //        https://github.com/w3c/css-houdini-drafts/issues/1157

        // 6. Let props be the value of this’s [[declarations]] internal slot.
        let props = self.read_only.declared();

        // INTEROP: Only single-value assignments accept the prefixed box keywords.
        //          All three engines reject them in multi-value assignments and append().
        let destination_name = if values.len() == 1 {
            &property.requested_name
        } else {
            &property.name
        };

        // 8. Let values to set be an empty list.
        let mut values_to_set = Vec::with_capacity(values.len());

        // 9. For each value in values, create an internal representation for property and value, and append the result
        //    to values to set.
        for value in values.iter() {
            // AD-HOC: Step 5 is done here, see above.
            for internal_representation in create_internal_representations(cx.vm(), &property, destination_name, value)?
            {
                let internal_representation =
                    normalize_overflow_clip_margin_internal_representation(props, &property, internal_representation)?;

                if values.len() >= 2 && internal_representation.is_unresolved() {
                    return Err(Exception::type_error(
                        "Cannot provide multiple values if one is an CSSUnparsedValue or CSSVariableReferenceValue",
                    ));
                }

                values_to_set.push(internal_representation);
            }
        }

        // 7. If props[property] exists, remove it.
        // NB: Removal and replacement happen together in set_property_style_value(), after validation, so observers
        //     receive a single style-attribute update.

        // 10. Set props[property] to values to set.
        // NOTE: The property is deleted then added back so that it gets put at the end of the ordered map, which gives
        //       the expected behavior in the face of shorthand properties.
        if let [value] = values_to_set.as_slice()
            && let Some(parsed_value) = parsed_identifier_value(props, &property, destination_name, value)
        {
            return self.set_property_style_value(&property, parsed_value);
        }
        if let Some(track_size_list) = grid_track_size_list(&property, &values_to_set) {
            return self.set_property_style_value(&property, track_size_list);
        }
        if let [value] = values_to_set.as_slice()
            && !should_wrap_value_in_list(&property, value)
        {
            return self.set_property_style_value(&property, value.clone());
        }
        self.set_property_style_value(&property, list_of_iterations(&property, values_to_set)?)
    }

    // https://drafts.css-houdini.org/css-typed-om-1/#dom-stylepropertymap-append
    pub(crate) fn append(
        &self,
        cx: &BrandedCallContext<'_>,
        property: UsvString,
        values: MarkedVec<'_, CSSStyleValueOrUSVString>,
    ) -> WebIdlResult<()> {
        // The append(property, ...values) method, when called on a StylePropertyMap this, must perform the following
        // steps:

        // 1. If property is not a custom property name string, set property to property ASCII lowercased.
        // 2. If property is not a valid CSS property, throw a TypeError.
        let property = Property::from_name(property.into_utf16_string())?;
        let name = to_rust_string(&property.requested_name);
        let values = values.values();

        // 3. If property is not a list-valued property, throw a TypeError.
        if !is_list_valued(&property) {
            return Err(Exception::type_error(&format!(
                "'{name}' is not a list-valued property"
            )));
        }

        // 4. If any of the items in values have a non-null [[associatedProperty]] internal slot, and that slot’s value
        //    is anything other than property, throw a TypeError.
        if any_have_non_matching_associated_property(&property.name, &values) {
            return Err(Exception::type_error(
                "One of the passed CSSStyleValues has a different associated property",
            ));
        }

        // 5. If any of the items in values are a CSSUnparsedValue or CSSVariableReferenceValue object, throw a
        //    TypeError.
        // NOTE: When a property is set via string-based APIs, the presence of var() in a property prevents the entire
        //       thing from being interpreted. In other words, everything besides the var() is a plain component value,
        //       not a meaningful type. This step’s restriction preserves the same semantics in the Typed OM.
        // FIXME: This is done as part of step 10, because we need to detect if a string value would be an
        //        CSSUnparsedValue or CSSVariableReferenceValue. Spec issue:
        //        https://github.com/w3c/css-houdini-drafts/issues/1157

        // 6. Let props be the value of this’s [[declarations]] internal slot.

        // 7. If props[property] does not exist, set props[property] to an empty list.
        // NB: Append to the stored list, even if a layer needs a prefix when read back.
        let existing_value = self
            .read_only
            .declared()
            .block()
            .cssom_declaration(property.id, &property.name)
            .map(|(value, _)| value);

        // 8. If props[property] contains a var() reference, throw a TypeError.
        if existing_value.as_ref().is_some_and(RetainedStyleValue::is_unresolved) {
            return Err(Exception::type_error(&format!(
                "Existing value for '{name}' contains var() references."
            )));
        }

        // NB: Appending no values must not replace the declaration or update the style attribute.
        if values.is_empty() {
            return Ok(());
        }

        // 9. Let temp values be an empty list.
        // NB: StyleValues are immutable, so we always create a new one. We add directly to it instead of using "temp
        //     values".
        let mut value_list = Vec::new();
        if let Some(existing_value) = existing_value {
            match existing_value.value_list_items() {
                Some(items) => value_list = items,
                None => value_list.push(existing_value),
            }
        }

        // 10. For each value in values, create an internal representation with property and value, and append the
        //     returned value to temp values.
        for value in values.iter() {
            // AD-HOC: Step 5 is done here, see above.
            for internal_representation in create_internal_representations(cx.vm(), &property, &property.name, value)? {
                if internal_representation.is_unresolved() {
                    return Err(Exception::type_error(
                        "Cannot append a CSSUnparsedValue or CSSVariableReferenceValue",
                    ));
                }

                value_list.push(internal_representation);
            }
        }

        // 11. Append the entries of temp values to props[property].
        // NB: StyleValues are immutable, so we create a new one instead.
        if let [value] = value_list.as_slice()
            && let Some(parsed_value) =
                parsed_identifier_value(self.read_only.declared(), &property, &property.name, value)
        {
            return self.set_property_style_value(&property, parsed_value);
        }
        self.set_property_style_value(&property, list_of_iterations(&property, value_list)?)
    }

    // https://drafts.css-houdini.org/css-typed-om-1/#dom-stylepropertymap-delete
    pub(crate) fn delete(&self, _: &BrandedCallContext<'_>, property: UsvString) -> WebIdlResult<()> {
        // The delete(property) method, when called on a StylePropertyMap this, must perform the following steps:

        // 1. If property is not a custom property name string, set property to property ASCII lowercased.
        // 2. If property is not a valid CSS property, throw a TypeError.
        let property = Property::from_name(property.into_utf16_string())?;

        // 3. If this’s [[declarations]] internal slot contains property, remove it.
        self.read_only.declared().remove_property(property.id, &property.name);
        Ok(())
    }

    // https://drafts.css-houdini.org/css-typed-om-1/#dom-stylepropertymap-clear
    pub(crate) fn clear(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        // The clear() method, when called on a StylePropertyMap this, must perform the following steps:

        // 1. Remove all of the declarations in this’s [[declarations]] internal slot.
        self.read_only.declared().change_declarations(|block| {
            block.cssom_clear();
            true
        });
        Ok(())
    }
}
