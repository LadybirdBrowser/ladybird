/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of HTMLMeterElement that are implemented in Rust,
//! https://html.spec.whatwg.org/multipage/form-elements.html#htmlmeterelement

use libjs_rust::api::number_to_ascii_utf16_string;
use libweb_rust::dom::bindings as dom_bindings;
use libweb_rust::dom::bindings::MeterMember;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::world::BrandedCallContext;

pub(crate) use super::html_label_element::labels;

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-meter-value
pub(crate) fn value(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    Ok(dom_bindings::meter_member(cx, this.cell(), MeterMember::Value))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-meter-value
pub(crate) fn set_value(this: &DomNode, cx: &BrandedCallContext<'_>, value: f64) -> WebIdlResult<()> {
    dom_bindings::set_meter_member(cx, this.cell(), MeterMember::Value, value, number_to_ascii_utf16_string);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-meter-min
pub(crate) fn min(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    Ok(dom_bindings::meter_member(cx, this.cell(), MeterMember::Min))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-meter-min
pub(crate) fn set_min(this: &DomNode, cx: &BrandedCallContext<'_>, value: f64) -> WebIdlResult<()> {
    dom_bindings::set_meter_member(cx, this.cell(), MeterMember::Min, value, number_to_ascii_utf16_string);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-meter-max
pub(crate) fn max(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    Ok(dom_bindings::meter_member(cx, this.cell(), MeterMember::Max))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-meter-max
pub(crate) fn set_max(this: &DomNode, cx: &BrandedCallContext<'_>, value: f64) -> WebIdlResult<()> {
    dom_bindings::set_meter_member(cx, this.cell(), MeterMember::Max, value, number_to_ascii_utf16_string);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-meter-low
pub(crate) fn low(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    Ok(dom_bindings::meter_member(cx, this.cell(), MeterMember::Low))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-meter-low
pub(crate) fn set_low(this: &DomNode, cx: &BrandedCallContext<'_>, value: f64) -> WebIdlResult<()> {
    dom_bindings::set_meter_member(cx, this.cell(), MeterMember::Low, value, number_to_ascii_utf16_string);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-meter-high
pub(crate) fn high(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    Ok(dom_bindings::meter_member(cx, this.cell(), MeterMember::High))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-meter-high
pub(crate) fn set_high(this: &DomNode, cx: &BrandedCallContext<'_>, value: f64) -> WebIdlResult<()> {
    dom_bindings::set_meter_member(cx, this.cell(), MeterMember::High, value, number_to_ascii_utf16_string);
    Ok(())
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-meter-optimum
pub(crate) fn optimum(this: &DomNode, cx: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
    Ok(dom_bindings::meter_member(cx, this.cell(), MeterMember::Optimum))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-meter-optimum
pub(crate) fn set_optimum(this: &DomNode, cx: &BrandedCallContext<'_>, value: f64) -> WebIdlResult<()> {
    dom_bindings::set_meter_member(
        cx,
        this.cell(),
        MeterMember::Optimum,
        value,
        number_to_ascii_utf16_string,
    );
    Ok(())
}
