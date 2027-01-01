/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the interfaces of the CSS Typed OM share: reification, and how values reach the property tables and the parser.
//! https://drafts.css-houdini.org/css-typed-om-1/

use std::sync::Arc;

use ak::Utf16String;
use libjs_rust::api::{MarkedVec, Vm};
use libweb_rust::typed_om::{
    self, CalcNode, CalcNumericValue, NumericType, NumericValue, Reification, ReifiedUnresolvedSegment,
    RetainedStyleValue, SerializationMode, calculation_of, reification_of,
};
pub(crate) use libweb_rust::typed_om::{TypedOmValueType, property_accepts_type};

use super::css_image_value::CSSImageValue;
use super::css_keyword_value::CSSKeywordValue;
use super::css_math_clamp::CSSMathClamp;
use super::css_math_invert::CSSMathInvert;
use super::css_math_max::CSSMathMax;
use super::css_math_min::CSSMathMin;
use super::css_math_negate::CSSMathNegate;
use super::css_math_product::CSSMathProduct;
use super::css_math_sum::CSSMathSum;
use super::css_math_value::{add_all_types, multiply_all_types};
use super::css_numeric_array::CSSNumericArray;
use super::css_numeric_value::AnyCSSNumericValue;
use super::css_style_value::{AnyCSSStyleValue, CSSStyleValue, PerformTypeCheck};
use super::css_transform_component::{AnyCSSTransformComponent, reify_a_transform_function};
use super::css_transform_value::CSSTransformValue;
use super::css_unit_value::CSSUnitValue;
use super::css_unparsed_value::{CSSUnparsedSegment, CSSUnparsedValue};
use super::css_variable_reference_value::CSSVariableReferenceValue;
use crate::bindings::conversions::UsvString;
use crate::bindings::interface::Ref;
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};

/// The string as a Rust string, for what is ASCII or only goes into a message.
pub(crate) fn to_rust_string(string: &Utf16String) -> String {
    String::from_utf16_lossy(&string.to_utf16())
}

pub(crate) fn property_accepts_transform_function(property_id: u16) -> bool {
    property_accepts_type(property_id, TypedOmValueType::TransformFunction)
}

pub(crate) fn property_accepts_transform_list(property_id: u16) -> bool {
    property_accepts_type(property_id, TypedOmValueType::TransformList)
}

/// The value of the property for a CSSUnitValue, which is wrapped in a calculation if the property does not accept it
/// on its own, if the property takes values of its type.
pub(crate) fn numeric_style_value_for_property(
    property_id: u16,
    value: NumericValue,
    numeric_type: NumericType,
) -> Option<RetainedStyleValue> {
    let calculation = Arc::new(CalcNode::Sum(vec![value.calculation_node()]));
    typed_om::numeric_style_value(property_id, value.style_value(), calculation, numeric_type)
}

/// The calculated value of the property for a CSSMathValue, if the property takes values of its type.
pub(crate) fn calculated_style_value(
    property_id: u16,
    calculation: Arc<CalcNode>,
    numeric_type: NumericType,
    perform_type_check: PerformTypeCheck,
) -> Option<RetainedStyleValue> {
    typed_om::calculated_style_value(
        property_id,
        calculation,
        numeric_type,
        perform_type_check == PerformTypeCheck::Yes,
    )
}

/// The value of the property for a CSSKeywordValue, if the keyword matches the grammar of the property.
pub(crate) fn keyword_style_value_for_property(
    property_id: u16,
    property_name: &Utf16String,
    value: &Utf16String,
    perform_type_check: PerformTypeCheck,
) -> Option<RetainedStyleValue> {
    typed_om::keyword_style_value(
        property_id,
        property_name,
        value,
        perform_type_check == PerformTypeCheck::Yes,
        typed_om::property_is_list_valued(property_id),
    )
}

pub(crate) fn style_value_list(values: Vec<RetainedStyleValue>) -> RetainedStyleValue {
    typed_om::style_value_list(values, false)
}

pub(crate) fn comma_separated_style_value_list(values: Vec<RetainedStyleValue>) -> WebIdlResult<RetainedStyleValue> {
    // https://drafts.csswg.org/css-values-4/#value-defs
    // All CSS properties also accept the CSS-wide keyword values as the sole component of their property value.
    // NB: set() handles a single CSS-wide keyword without building a list. append() always takes list items.
    if values.iter().any(RetainedStyleValue::is_css_wide_keyword) {
        return Err(Exception::type_error("A CSS-wide keyword cannot be a list item"));
    }
    Ok(typed_om::style_value_list(values, true))
}

// https://drafts.css-houdini.org/css-typed-om-1/#parse-a-cssstylevalue
pub(crate) fn parse_values(
    vm: &Vm,
    property: Utf16String,
    css_text: Utf16String,
) -> WebIdlResult<MarkedVec<'_, AnyCSSStyleValue>> {
    // 1. If property is not a custom property name string, set property to property ASCII lowercased.
    // 2. If property is not a valid CSS property, throw a TypeError.
    let Some((name, property_id)) = typed_om::property_from_name(&property) else {
        return Err(Exception::type_error(&format!(
            "'{}' is not a valid CSS property",
            to_rust_string(&property)
        )));
    };

    // 3. Attempt to parse cssText according to property’s grammar.
    //    If this fails, throw a TypeError.
    //    Otherwise, let whole value be the parsed result.
    let Some(whole_value) = typed_om::parse_declaration_value(property_id, &property, &css_text, false) else {
        return Err(Exception::type_error(&format!(
            "Failed to parse '{}' as a value for '{}' property",
            to_rust_string(&css_text),
            to_rust_string(&property)
        )));
    };

    // 4. Subdivide into iterations whole value, according to property, and let values be the result.
    let values = whole_value.subdivide_into_iterations(property_id);

    // 5. For each value in values, replace it with the result of reifying value for property.
    let reified_values = MarkedVec::new(vm);
    for value in &values {
        // NB: The shorthand spelling can affect how its value parses when set again.
        let name = if value.is_shorthand() { &property } else { &name };
        reified_values.push(reify(vm, value, name));
    }

    // 6. If parseMultiple is false, return values[0]. Otherwise, return values.
    // FIXME: We need to somehow store the source css_text on the returned CSSStyleValue.
    //        https://github.com/w3c/css-houdini-drafts/issues/1156
    Ok(reified_values)
}

pub(crate) fn parse_a_css_style_value<'vm>(
    cx: &BrandedCallContext<'vm>,
    property: UsvString,
    css_text: UsvString,
) -> WebIdlResult<MarkedVec<'vm, AnyCSSStyleValue>> {
    parse_values(cx.vm(), property.into_utf16_string(), css_text.into_utf16_string())
}

fn unit_value(vm: &Vm, value: f64, unit: &str) -> AnyCSSStyleValue {
    AnyCSSNumericValue::CSSUnitValue(CSSUnitValue::create(vm, value, unit)).into()
}

fn default_reification(vm: &Vm, value: &RetainedStyleValue, property: &Utf16String) -> AnyCSSStyleValue {
    // 1. Return a new CSSStyleValue object representing value whose [[associatedProperty]] internal slot is set to
    //    property.
    AnyCSSStyleValue::CSSStyleValue(CSSStyleValue::create(
        vm,
        property.clone(),
        value.clone(),
        SerializationMode::Normal,
    ))
}

/// https://drafts.css-houdini.org/css-typed-om-1/#reify-stylevalue
pub(crate) fn reify(vm: &Vm, value: &RetainedStyleValue, property: &Utf16String) -> AnyCSSStyleValue {
    match reification_of(value) {
        Reification::Default => default_reification(vm, value, property),
        // AD-HOC: There's no spec description of how to reify as a CSSImageValue.
        Reification::Image => AnyCSSStyleValue::CSSImageValue(CSSImageValue::create(vm, value.clone())),
        // https://drafts.css-houdini.org/css-typed-om-1/#reify-ident
        Reification::Keyword(keyword) => AnyCSSStyleValue::CSSKeywordValue(CSSKeywordValue::create(vm, keyword)),
        // https://drafts.css-houdini.org/css-typed-om-1/#reify-a-numeric-value
        // NB: Steps 1 and 2 don't apply here.
        // 3. Return a new CSSUnitValue with its value internal slot set to the numeric value of num, and its unit
        //    internal slot set to "number" if num is a <number>, "percent" if num is a <percentage>, and num’s unit if
        //    num is a <dimension>.
        //    If the value being reified is a computed value, the unit used must be the appropriate canonical unit for
        //    the value’s type, with the numeric value scaled accordingly.
        // FIXME: Reify computed value correctly. That sounds like it should work by computing the value properly before
        //        we reach this point.
        Reification::Unit { value, unit } => unit_value(vm, value, &unit),
        // NB: Step 1 doesn't apply here.
        // 2. If num is the unitless value 0 and num is a <dimension>, return a new CSSUnitValue with its value internal
        //    slot set to 0, and its unit internal slot set to "px".
        Reification::Number { value, is_integer } => {
            // NB: Determine whether the associated property expects 0 to be a <length>.
            // FIXME: Do this for registered custom properties.
            if value == 0.0 && typed_om::zero_is_a_length(property, is_integer) {
                return unit_value(vm, 0.0, "px");
            }
            unit_value(vm, value, "number")
        }
        Reification::Value(inner_value) => reify(vm, &inner_value, property),
        // NB: This spec algorithm is incomplete and assumes we do not already have a calculation tree.
        Reification::Calculated => reify_a_math_expression(vm, value)
            .map(AnyCSSStyleValue::from)
            // Some math functions are not reifiable yet. If we contain one, we have to fall back to CSSStyleValue.
            // https://github.com/w3c/css-houdini-drafts/issues/1090
            .unwrap_or_else(|| default_reification(vm, value, property)),
        Reification::Unresolved(segments) => {
            AnyCSSStyleValue::CSSUnparsedValue(reify_a_list_of_component_values(vm, &segments))
        }
        Reification::List(values) => {
            // NB: <transform-list> is a StyleValueList that contains TransformStyleValues. If that's what we are,
            //     follow the steps for reifying that.
            if !values.is_empty()
                && values.iter().all(RetainedStyleValue::is_transformation)
                && let Some(transform_list) = reify_a_transform_list(vm, &values)
            {
                return AnyCSSStyleValue::CSSTransformValue(transform_list);
            }

            // NB: A list with a single item, such as `text-decoration-line: underline`, is that item on its own. Reify
            //     the item, so that a single keyword reifies as a CSSKeywordValue.
            if let [item] = values.as_slice() {
                return reify(vm, item, property);
            }

            // NB: Otherwise, there isn't an equivalent CSSStyleValue for StyleValueList, so just use the default.
            default_reification(vm, value, property)
        }
    }
}

// https://drafts.css-houdini.org/css-typed-om-1/#reify-a-transform-list
fn reify_a_transform_list(vm: &Vm, values: &[RetainedStyleValue]) -> Option<Ref<CSSTransformValue>> {
    let transform_components: MarkedVec<'_, AnyCSSTransformComponent> = MarkedVec::new(vm);
    for transform in values {
        // NB: Not all transform functions are reifiable, in which case we give up reifying as a transform list.
        transform_components.push(reify_a_transform_function(vm, transform)?);
    }
    Some(CSSTransformValue::create(vm, &transform_components))
}

// https://drafts.css-houdini.org/css-typed-om-1/#reify-a-list-of-component-values
fn reify_a_list_of_component_values(vm: &Vm, segments: &[ReifiedUnresolvedSegment]) -> Ref<CSSUnparsedValue> {
    let members = MarkedVec::new(vm);
    for segment in segments {
        members.push(match segment {
            ReifiedUnresolvedSegment::Text(text) => {
                CSSUnparsedSegment::USVString(UsvString::from_utf16_replacing_lone_surrogates(text))
            }
            ReifiedUnresolvedSegment::Variable { name, fallback } => {
                let fallback = fallback
                    .as_ref()
                    .map(|fallback| reify_a_list_of_component_values(vm, fallback));
                CSSUnparsedSegment::CSSVariableReferenceValue(CSSVariableReferenceValue::create(
                    vm,
                    Utf16String::from_utf16(name),
                    fallback,
                ))
            }
        });
    }
    CSSUnparsedValue::create(vm, &members)
}

// https://drafts.css-houdini.org/css-typed-om-1/#reify-a-math-expression
pub(crate) fn reify_a_math_expression(vm: &Vm, calculated: &RetainedStyleValue) -> Option<AnyCSSNumericValue> {
    let (root, percentage_leaf_type) = calculation_of(calculated);
    reify_a_calculation_node(vm, root, &percentage_leaf_type)
}

/// The object for the node of a calculation, or none if it has a math function that is not reifiable yet.
fn reify_a_calculation_node(
    vm: &Vm,
    node: &CalcNode,
    percentage_leaf_type: &NumericType,
) -> Option<AnyCSSNumericValue> {
    let reify_child = |child: &CalcNode| reify_a_calculation_node(vm, child, percentage_leaf_type);
    let reify_children = |children: &[Arc<CalcNode>]| {
        let values = MarkedVec::with_capacity(vm, children.len());
        for child in children {
            values.push(reify_child(child)?);
        }
        Some(values)
    };

    // NB: The reified objects get the types that their constructors would give them, computed from their reified
    //     children. The internal calculation's type may differ, for example by carrying a percent hint from the
    //     property that it belongs to.
    let type_or_own = |combined_type: Option<NumericType>| {
        combined_type
            .or_else(|| node.numeric_type(percentage_leaf_type))
            .unwrap_or_default()
    };

    Some(match node {
        CalcNode::Numeric(value) => {
            let unit = match value {
                CalcNumericValue::Number { .. } => "number",
                CalcNumericValue::Percentage(_) => "percent",
                dimension => dimension.unit_name(),
            };
            AnyCSSNumericValue::CSSUnitValue(CSSUnitValue::create(vm, value.raw(), unit))
        }
        CalcNode::Sum(children) => {
            let values = reify_children(children)?;
            let numeric_type = type_or_own(add_all_types(&values.values()));
            AnyCSSNumericValue::CSSMathSum(CSSMathSum::create(
                vm,
                numeric_type,
                CSSNumericArray::create(vm, &values),
            ))
        }
        CalcNode::Product(children) => {
            let values = reify_children(children)?;
            let numeric_type = type_or_own(multiply_all_types(&values.values()));
            let values = CSSNumericArray::create(vm, &values);
            AnyCSSNumericValue::CSSMathProduct(CSSMathProduct::create(vm, numeric_type, values))
        }
        CalcNode::Negate(child) => AnyCSSNumericValue::CSSMathNegate(CSSMathNegate::create(vm, reify_child(child)?)),
        CalcNode::Invert(child) => AnyCSSNumericValue::CSSMathInvert(CSSMathInvert::create(vm, reify_child(child)?)),
        CalcNode::Min(children) => {
            let values = reify_children(children)?;
            let numeric_type = type_or_own(add_all_types(&values.values()));
            AnyCSSNumericValue::CSSMathMin(CSSMathMin::create(
                vm,
                numeric_type,
                CSSNumericArray::create(vm, &values),
            ))
        }
        CalcNode::Max(children) => {
            let values = reify_children(children)?;
            let numeric_type = type_or_own(add_all_types(&values.values()));
            AnyCSSNumericValue::CSSMathMax(CSSMathMax::create(
                vm,
                numeric_type,
                CSSNumericArray::create(vm, &values),
            ))
        }
        CalcNode::Clamp {
            min: Some(min),
            center,
            max: Some(max),
        } => {
            let values = MarkedVec::with_capacity(vm, 3);
            for child in [min, center, max] {
                values.push(reify_child(child)?);
            }
            let numeric_type = type_or_own(add_all_types(&values.values()));
            let child = |index| values.get(index).expect("a clamp has three children");
            AnyCSSNumericValue::CSSMathClamp(CSSMathClamp::create(vm, numeric_type, child(0), child(1), child(2)))
        }
        _ => return None,
    })
}

// https://drafts.css-houdini.org/css-typed-om-1/#reify-a-numeric-value
pub(crate) fn reify_a_numeric_value(vm: &Vm, numeric_value: &RetainedStyleValue) -> Option<AnyCSSNumericValue> {
    reify(vm, numeric_value, &Utf16String::default()).as_numeric()
}
