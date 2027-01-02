/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The progress and meter elements, which draw as a bar in a shadow tree of their own.
//! https://html.spec.whatwg.org/multipage/form-elements.html#the-progress-element
//! https://html.spec.whatwg.org/multipage/form-elements.html#the-meter-element

use crate::css::selector::PseudoElementType;
use crate::dom::pseudo_element::set_associated_shadow_host_pseudo_element;
use crate::dom::shadow_root::create_user_agent_shadow_root;
use core::cell::Cell;

use libgc_api::Trace;
use libsnapshot_rust::SnapshotInParts;

use crate::css::css_enums;
use crate::css::style::dom_inputs::record_element_state_changed;
use crate::css::style::input_types::StateFact;
use crate::dom::attributes::set_an_attribute_value;
use crate::dom::element::{Element, as_element};
use crate::dom::element_factory;
use crate::dom::element_factory::CreatedElementName;
use crate::dom::element_objects::PayloadClass;
use crate::dom::element_objects::RustPayload;
use crate::dom::element_objects::payload_class;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodeMember;
use crate::dom::node_ref::NodeRef;
use crate::dom::pre_insert::append;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::strings::BorrowedString;
use crate::html::input_shadow_tree::set_style;
use crate::html::microsyntaxes::code_units;
use crate::html::microsyntaxes::parse_floating_point_number;
use crate::html::presentational_hints::attribute;
use crate::stage::MainThread;
use crate::stage::MayRunScript;

/// The result of parsing the attribute `name` of `element` with the rules for parsing floating-point number values,
/// where it has the attribute and parsing it does not result in an error.
/// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-floating-point-number-values
fn parse_attribute(element: Element<'_>, name: usize) -> Option<f64> {
    attribute(element, name).and_then(|value| parse_floating_point_number(&code_units(value.units())))
}

/// Gives `host`, a progress or meter element, its shadow tree if it has none yet, and returns the bar of the tree and
/// the element in it that draws the value.
fn create_shadow_tree_if_needed(main_thread: &mut MayRunScript<'_>, host: NodeRef) -> Option<(NodeRef, NodeRef)> {
    // OPTIMIZATION: Only a connected element is rendered, so the tree is made as the element connects, which runs its
    //               insertion steps again. An element in the contents of a template, or in a fragment it never left,
    //               has none.
    if host.shadow_root().is_some() || !host.is_connected() {
        return None;
    }
    let shadow_root = create_user_agent_shadow_root(main_thread, host, false);

    let bar = element_factory::create_html_element(main_thread, host.document(), CreatedElementName::Div);
    append(main_thread, shadow_root, bar);
    set_associated_shadow_host_pseudo_element(main_thread, bar, PseudoElementType::SliderTrack);

    let fill = element_factory::create_html_element(main_thread, host.document(), CreatedElementName::Div);
    append(main_thread, bar, fill);
    set_associated_shadow_host_pseudo_element(main_thread, fill, PseudoElementType::SliderFill);
    Some((bar, fill))
}

/// Sets the inline size of `fill`, the fill of the shadow tree of a progress or meter element, to `percentage` percent,
/// or removes it where that is None.
fn set_fill_width(main_thread: &mut MayRunScript<'_>, fill: NodeRef, percentage: Option<f64>) {
    // NB: The fill grows along the inline axis, so it follows the writing mode of its gauge. Its style attribute holds
    //     only that declaration, as the CSSOM would serialize it.
    let style = match percentage {
        // NB: A value that is not a number does not parse as a percentage, so the CSSOM would keep the declaration.
        Some(percentage) if !percentage.is_finite() => return,
        Some(percentage) => format!("inline-size: {}%;", ak::float_format::format_f64(percentage)),
        None => String::new(),
    };
    set_style(main_thread, fill, &style);
}

/// The region of the gauge of a meter element that its actual value is in, which the :optimal-value,
/// :suboptimal-value and :even-less-good-value pseudo-classes match.
/// https://html.spec.whatwg.org/multipage/form-elements.html#the-meter-element
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MeterValueState {
    Optimal,
    Suboptimal,
    EvenLessGood,
}

/// The state of a meter element.
#[derive(Trace, SnapshotInParts)]
#[repr(C)]
pub struct MeterCore {
    /// The element of the shadow tree that draws the gauge, from the first time the element is inserted.
    #[snapshot(made_again = "with the shadow tree of the element")]
    bar: NodeMember,
    /// The element of the shadow tree, a child of the bar, that draws the actual value.
    #[snapshot(made_again = "with the shadow tree of the element")]
    fill: NodeMember,
    /// The region of the gauge the actual value was in when the element last worked it out.
    #[gc(untraced = "a state holds no cells")]
    #[snapshot(made_again = "from the attributes of the element")]
    value_state: Cell<MeterValueState>,
}

impl RustPayload for MeterCore {
    const NAME: &'static str = "HTMLMeterElement";

    #[inline(always)]
    fn new() -> Self {
        Self {
            bar: NodeMember::null(),
            fill: NodeMember::null(),
            value_state: Cell::new(MeterValueState::Optimal),
        }
    }
}

/// The class of the meter elements, whose state is a MeterCore.
pub(crate) static METER_PAYLOAD: PayloadClass = payload_class::<MeterCore>();

/// The core of `meter`, a meter element.
#[inline(always)]
fn meter_core(meter: &NodeRef) -> &MeterCore {
    assert!(meter.class_id() == NodeClassId::HTMLMeterElement);
    // SAFETY: The payload of a meter element is a MeterCore.
    unsafe { meter.payload::<MeterCore>() }
}

/// AK::clamp(), which the values of the progress and meter elements keep the behavior of.
fn clamp(value: f64, minimum: f64, maximum: f64) -> f64 {
    assert!(maximum >= minimum);
    if value > maximum {
        return maximum;
    }
    if value < minimum {
        return minimum;
    }
    value
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#concept-meter-minimum
fn minimum_value(meter: Element<'_>) -> f64 {
    // If the min attribute is specified and a value could be parsed out of it, then the minimum value is that value.
    // Otherwise, the minimum value is zero.
    parse_attribute(meter, ak::fly_string_raw!("min")).unwrap_or(0.0)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#concept-meter-maximum
fn maximum_value(meter: Element<'_>) -> f64 {
    // If the max attribute is specified and a value could be parsed out of it, then the candidate maximum value is
    // that value. Otherwise, the candidate maximum value is 1.0.
    let candidate_maximum = parse_attribute(meter, ak::fly_string_raw!("max")).unwrap_or(1.0);

    // If the candidate maximum value is greater than or equal to the minimum value, then the maximum value is the
    // candidate maximum value. Otherwise, the maximum value is the same as the minimum value.
    let minimum = minimum_value(meter);
    if candidate_maximum < minimum {
        minimum
    } else {
        candidate_maximum
    }
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#concept-meter-actual
fn actual_value(meter: Element<'_>) -> f64 {
    // If the value attribute is specified and a value could be parsed out of it, then that value is the candidate
    // actual value. Otherwise, the candidate actual value is zero.
    let candidate_actual = parse_attribute(meter, ak::fly_string_raw!("value")).unwrap_or(0.0);

    // If the candidate actual value is less than the minimum value, then the actual value is the minimum value.
    // Otherwise, if the candidate actual value is greater than the maximum value, then the actual value is the
    // maximum value.
    // Otherwise, the actual value is the candidate actual value.
    clamp(candidate_actual, minimum_value(meter), maximum_value(meter))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#concept-meter-low
fn low_boundary(meter: Element<'_>) -> f64 {
    // If the low attribute is specified and a value could be parsed out of it, then the candidate low boundary is that
    // value. Otherwise, the candidate low boundary is the same as the minimum value.
    let candidate_low = parse_attribute(meter, ak::fly_string_raw!("low")).unwrap_or_else(|| minimum_value(meter));

    // If the candidate low boundary is less than the minimum value, then the low boundary is the minimum value.
    // Otherwise, if the candidate low boundary is greater than the maximum value, then the low boundary is the maximum
    // value.
    // Otherwise, the low boundary is the candidate low boundary.
    clamp(candidate_low, minimum_value(meter), maximum_value(meter))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#concept-meter-high
fn high_boundary(meter: Element<'_>) -> f64 {
    // If the high attribute is specified and a value could be parsed out of it, then the candidate high boundary is
    // that value. Otherwise, the candidate high boundary is the same as the maximum value.
    let candidate_high = parse_attribute(meter, ak::fly_string_raw!("high")).unwrap_or_else(|| maximum_value(meter));

    // If the candidate high boundary is less than the low boundary, then the high boundary is the low boundary.
    // Otherwise, if the candidate high boundary is greater than the maximum value, then the high boundary is the
    // maximum value.
    // Otherwise, the high boundary is the candidate high boundary.
    clamp(candidate_high, low_boundary(meter), maximum_value(meter))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#concept-meter-optimum
fn optimum_point(meter: Element<'_>) -> f64 {
    // If the optimum attribute is specified and a value could be parsed out of it, then the candidate optimum point is
    // that value. Otherwise, the candidate optimum point is the midpoint between the minimum value and the maximum
    // value.
    let candidate_optimum = parse_attribute(meter, ak::fly_string_raw!("optimum"))
        .unwrap_or_else(|| (maximum_value(meter) + minimum_value(meter)) / 2.0);

    // If the candidate optimum point is less than the minimum value, then the optimum point is the minimum value.
    // Otherwise, if the candidate optimum point is greater than the maximum value, then the optimum point is the
    // maximum value.
    // Otherwise, the optimum point is the candidate optimum point.
    clamp(candidate_optimum, minimum_value(meter), maximum_value(meter))
}

/// The values of a meter element, which the IDL attributes of the same names return.
#[derive(Clone, Copy)]
pub enum MeterMember {
    Value,
    Min,
    Max,
    Low,
    High,
    Optimum,
}

impl MeterMember {
    /// The content attribute that the IDL attribute sets.
    fn content_attribute(self) -> BorrowedString<'static> {
        match self {
            Self::Value => const { BorrowedString::constant("value") },
            Self::Min => const { BorrowedString::constant("min") },
            Self::Max => const { BorrowedString::constant("max") },
            Self::Low => const { BorrowedString::constant("low") },
            Self::High => const { BorrowedString::constant("high") },
            Self::Optimum => const { BorrowedString::constant("optimum") },
        }
    }
}

/// The getter steps of the IDL attribute `member` of `meter`.
/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-meter-value
pub(crate) fn meter_member(main_thread: &MainThread<'_>, meter: NodeRef, member: MeterMember) -> f64 {
    let meter = as_element(main_thread, meter);
    match member {
        // The value getter steps are to return this's actual value.
        MeterMember::Value => actual_value(meter),
        // The min getter steps are to return this's minimum value.
        MeterMember::Min => minimum_value(meter),
        // The max getter steps are to return this's maximum value.
        MeterMember::Max => maximum_value(meter),
        // The low getter steps are to return this's low boundary.
        MeterMember::Low => low_boundary(meter),
        // The high getter steps are to return this's high boundary.
        MeterMember::High => high_boundary(meter),
        // The optimum getter steps are to return this's optimum point.
        MeterMember::Optimum => optimum_point(meter),
    }
}

/// The setter steps of the IDL attribute `member` of `meter`, which reflects the content attribute of the same name,
/// given `value`, and the serialization `serialize` gives of a number.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-reflectsetter
pub(crate) fn set_meter_member(
    main_thread: &mut MayRunScript<'_>,
    meter: NodeRef,
    member: MeterMember,
    value: f64,
    serialize: impl FnOnce(f64) -> ak::Utf16String,
) {
    // NB: The attribute change steps draw the new value.
    set_an_attribute_value(
        main_thread,
        meter,
        member.content_attribute(),
        serialize(value),
        None,
        None,
    );
}

/// The attribute change steps of a meter element, which draw its gauge again as one of the attributes its values
/// come from changes.
pub(crate) fn meter_attribute_change_steps(
    main_thread: &mut MayRunScript<'_>,
    meter: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    if name.namespace().is_some() {
        return;
    }
    if matches!(
        name.local_name().units(),
        ak::Utf16StringUnits::Ascii(b"value" | b"min" | b"max" | b"low" | b"high" | b"optimum")
    ) {
        update_meter_value_element(main_thread, meter);
    }
}

/// The insertion steps of a meter element.
pub(crate) fn meter_insertion_steps(main_thread: &mut MayRunScript<'_>, meter: NodeRef) {
    if meter.shadow_root().is_some() {
        return;
    }
    if let Some((bar, fill)) = create_shadow_tree_if_needed(main_thread, meter) {
        let core = meter_core(&meter);
        core.bar.set(Some(bar.pointer()));
        core.fill.set(Some(fill.pointer()));
    }
    // NB: An element that is not connected has no shadow tree yet, but still works out the region its actual value is
    //     in, which its pseudo-classes match.
    update_meter_value_element(main_thread, meter);
}

/// Works out the region of the gauge that the actual value of `meter` is in, and draws the actual value.
fn update_meter_value_element(main_thread: &mut MayRunScript<'_>, meter: NodeRef) {
    // UA requirements for regions of the gauge:
    let element = as_element(main_thread, meter);
    let value = actual_value(element);
    let maximum = maximum_value(element);
    let low = low_boundary(element);
    let high = high_boundary(element);
    let optimum = optimum_point(element);

    // If the optimum point is equal to the low boundary or the high boundary, or anywhere in between them, then the
    // region between the low and high boundaries of the gauge must be treated as the optimum region, and the low and
    // high parts, if any, must be treated as suboptimal.
    let value_state = if optimum >= low && optimum <= high {
        if value >= low && value <= high {
            MeterValueState::Optimal
        } else {
            MeterValueState::Suboptimal
        }
    }
    // Otherwise, if the optimum point is less than the low boundary, then the region between the minimum value and the
    // low boundary must be treated as the optimum region, the region from the low boundary up to the high boundary must
    // be treated as a suboptimal region, and the remaining region must be treated as an even less good region.
    else if optimum < low {
        if value <= low {
            MeterValueState::Optimal
        } else if value <= high {
            MeterValueState::Suboptimal
        } else {
            MeterValueState::EvenLessGood
        }
    }
    // Finally, if the optimum point is higher than the high boundary, then the situation is reversed; the region
    // between the high boundary and the maximum value must be treated as the optimum region, the region from the high
    // boundary down to the low boundary must be treated as a suboptimal region, and the remaining region must be
    // treated as an even less good region.
    else if value >= high && value <= maximum {
        MeterValueState::Optimal
    } else if value >= low && value <= high {
        MeterValueState::Suboptimal
    } else {
        MeterValueState::EvenLessGood
    };
    meter_core(&meter).value_state.set(value_state);

    // NB: The state is decided here, and the element published the facts it arrived with before this ever ran, so the
    //     style engine hears of it from here or not at all.
    for (fact, holds) in [
        (StateFact::OptimalValue, value_state == MeterValueState::Optimal),
        (StateFact::SuboptimalValue, value_state == MeterValueState::Suboptimal),
        (
            StateFact::EvenLessGoodValue,
            value_state == MeterValueState::EvenLessGood,
        ),
        (StateFact::HighValue, value > high),
        (StateFact::LowValue, value < low),
    ] {
        record_element_state_changed(meter, fact, holds);
    }

    // SAFETY: The element keeps the elements of its shadow tree alive.
    let Some(fill) = (unsafe { NodeRef::from_member(&meter_core(&meter).fill) }) else {
        return;
    };
    set_fill_width(main_thread, fill, Some(meter_position_in_percent(element)));
}

/// Where the actual value of `meter` is in its range, which is not a number for a range without a length.
fn meter_position_in_percent(meter: Element<'_>) -> f64 {
    let minimum = minimum_value(meter);
    (actual_value(meter) - minimum) / (maximum_value(meter) - minimum) * 100.0
}

/// Whether the fill of `meter` still has the width of an earlier range, as its range has no length any more, see
/// set_fill_width(). The attributes of the element don't say what that width is.
pub(crate) fn has_fill_of_earlier_range(main_thread: &MainThread<'_>, meter: NodeRef) -> bool {
    let element = as_element(main_thread, meter);
    // SAFETY: The element keeps the elements of its shadow tree alive.
    let fill = unsafe { NodeRef::from_member(&meter_core(&meter).fill) };
    !meter_position_in_percent(element).is_finite()
        && fill.is_some_and(|fill| attribute(as_element(main_thread, fill), ak::fly_string_raw!("style")).is_some())
}

/// The values of a meter element, which match the pseudo-classes of its gauge and describe it to assistive technology.
pub(crate) struct MeterValues {
    /// https://html.spec.whatwg.org/multipage/form-elements.html#concept-meter-actual
    pub actual: f64,
    /// https://html.spec.whatwg.org/multipage/form-elements.html#concept-meter-minimum
    pub minimum: f64,
    /// https://html.spec.whatwg.org/multipage/form-elements.html#concept-meter-maximum
    pub maximum: f64,
    /// https://html.spec.whatwg.org/multipage/form-elements.html#concept-meter-low
    pub low: f64,
    /// https://html.spec.whatwg.org/multipage/form-elements.html#concept-meter-high
    pub high: f64,
    /// The region of the gauge the actual value was in when the element last worked it out.
    pub value_state: MeterValueState,
}

/// The values of `meter`, a meter element.
pub(crate) fn meter_values(main_thread: &MainThread<'_>, meter: NodeRef) -> MeterValues {
    let element = as_element(main_thread, meter);
    MeterValues {
        actual: actual_value(element),
        minimum: minimum_value(element),
        maximum: maximum_value(element),
        low: low_boundary(element),
        high: high_boundary(element),
        value_state: meter_core(&meter).value_state.get(),
    }
}

// https://html.spec.whatwg.org/multipage/form-elements.html#the-progress-element

/// The state of a progress element.
#[derive(Trace, SnapshotInParts)]
#[repr(C)]
pub struct ProgressCore {
    /// The element of the shadow tree that draws the progress bar, from the first time the element is inserted.
    #[snapshot(made_again = "with the shadow tree of the element")]
    bar: NodeMember,
    /// The element of the shadow tree, a child of the bar, that draws the current value.
    #[snapshot(made_again = "with the shadow tree of the element")]
    fill: NodeMember,
}

impl RustPayload for ProgressCore {
    const NAME: &'static str = "HTMLProgressElement";

    #[inline(always)]
    fn new() -> Self {
        Self {
            bar: NodeMember::null(),
            fill: NodeMember::null(),
        }
    }
}

/// The class of the progress elements, whose state is a ProgressCore.
pub(crate) static PROGRESS_PAYLOAD: PayloadClass = payload_class::<ProgressCore>();

/// The core of `progress`, a progress element.
#[inline(always)]
fn progress_core(progress: &NodeRef) -> &ProgressCore {
    assert!(progress.class_id() == NodeClassId::HTMLProgressElement);
    // SAFETY: The payload of a progress element is a ProgressCore.
    unsafe { progress.payload::<ProgressCore>() }
}

/// Whether `progress` is a determinate progress bar.
/// https://html.spec.whatwg.org/multipage/form-elements.html#the-progress-element
fn is_determinate(progress: Element<'_>) -> bool {
    // If the value attribute is omitted, then the progress bar is an indeterminate progress bar. Otherwise, it is a
    // determinate progress bar.
    attribute(progress, ak::fly_string_raw!("value")).is_some()
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#concept-progress-maximum
fn progress_maximum_value(progress: Element<'_>) -> f64 {
    // If the progress bar is a determinate progress bar and the element has a max attribute, the user agent must parse
    // the max attribute's value according to the rules for parsing floating-point number values. If this does not
    // result in an error, and if the parsed value is greater than zero, then the maximum value of the progress bar is
    // that value. Otherwise, if the element has no max attribute, or if it has one but parsing it resulted in an
    // error, or if the parsed value was less than or equal to zero, then the maximum value of the progress bar is 1.0.
    parse_attribute(progress, ak::fly_string_raw!("max"))
        .filter(|maximum| *maximum > 0.0)
        .unwrap_or(1.0)
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-progress-value
fn progress_value(progress: Element<'_>) -> f64 {
    // The value getter steps are to return 0 if this is an indeterminate progress bar; otherwise this's current value.
    // NB: The current value is the value, at most the maximum value, and the value is the parsed value attribute where
    //     it is greater than zero, and zero otherwise.
    parse_attribute(progress, ak::fly_string_raw!("value"))
        .map_or(0.0, |value| clamp(value, 0.0, progress_maximum_value(progress)))
}

/// https://html.spec.whatwg.org/multipage/form-elements.html#dom-progress-position
fn position(progress: Element<'_>) -> f64 {
    // If the progress bar is an indeterminate progress bar, then the position IDL attribute must return −1. Otherwise,
    // it must return the result of dividing the current value by the maximum value.
    if !is_determinate(progress) {
        return -1.0;
    }
    progress_value(progress) / progress_maximum_value(progress)
}

/// The members of HTMLProgressElement.
#[derive(Clone, Copy)]
pub enum ProgressMember {
    Value,
    Max,
    Position,
}

/// The getter steps of the IDL attribute `member` of `progress`.
pub(crate) fn progress_member(main_thread: &MainThread<'_>, progress: NodeRef, member: ProgressMember) -> f64 {
    let progress = as_element(main_thread, progress);
    match member {
        ProgressMember::Value => progress_value(progress),
        // The max IDL attribute reflects the max content attribute, which is limited to only positive numbers, with
        // the default 1.0.
        ProgressMember::Max => progress_maximum_value(progress),
        ProgressMember::Position => position(progress),
    }
}

/// The setter steps of the IDL attribute `member` of `progress`, a value or max member, given `value`, and the
/// serialization `serialize` gives of a number.
/// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#dom-reflectsetter
pub(crate) fn set_progress_member(
    main_thread: &mut MayRunScript<'_>,
    progress: NodeRef,
    member: ProgressMember,
    value: f64,
    serialize: impl FnOnce(f64) -> ak::Utf16String,
) {
    let (name, value) = match member {
        // INTEROP: Like other browsers, a negative value sets the value content attribute to zero.
        ProgressMember::Value => (
            const { BorrowedString::constant("value") },
            if value < 0.0 { 0.0 } else { value },
        ),
        ProgressMember::Max => {
            // https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#xattr-reflectpositive
            // NB: A max that is not positive is ignored.
            if value <= 0.0 {
                return;
            }
            (const { BorrowedString::constant("max") }, value)
        }
        ProgressMember::Position => unreachable!("the position IDL attribute is read-only"),
    };
    // NB: The attribute change steps draw the new value.
    set_an_attribute_value(main_thread, progress, name, serialize(value), None, None);
}

/// The attribute change steps of a progress element, which draw its bar again as one of the attributes its values
/// come from changes.
pub(crate) fn progress_attribute_change_steps(
    main_thread: &mut MayRunScript<'_>,
    progress: NodeRef,
    name: &QualifiedNameImpl,
    _old_value: Option<BorrowedString>,
    _value_changed: bool,
) {
    if name.namespace().is_some() {
        return;
    }
    if matches!(
        name.local_name().units(),
        ak::Utf16StringUnits::Ascii(b"value" | b"max")
    ) {
        update_progress_value_element(main_thread, progress);
    }
}

/// The insertion steps of a progress element.
pub(crate) fn progress_insertion_steps(main_thread: &mut MayRunScript<'_>, progress: NodeRef) {
    let Some((bar, fill)) = create_shadow_tree_if_needed(main_thread, progress) else {
        return;
    };
    let core = progress_core(&progress);
    core.bar.set(Some(bar.pointer()));
    core.fill.set(Some(fill.pointer()));
    update_progress_value_element(main_thread, progress);
}

/// Draws the current value of `progress`.
fn update_progress_value_element(main_thread: &mut MayRunScript<'_>, progress: NodeRef) {
    // SAFETY: The element keeps the elements of its shadow tree alive.
    let Some(fill) = (unsafe { NodeRef::from_member(&progress_core(&progress).fill) }) else {
        return;
    };
    let element = as_element(main_thread, progress);
    // NB: An indeterminate progress bar takes the width of its animated fill from the UA style sheet.
    let width = is_determinate(element).then(|| position(element) * 100.0);
    set_fill_width(main_thread, fill, width);
}

/// The current value and the maximum value of a progress element, which describe it to assistive technology.
pub(crate) struct ProgressValues {
    /// https://html.spec.whatwg.org/multipage/form-elements.html#dom-progress-value
    pub value: f64,
    /// https://html.spec.whatwg.org/multipage/form-elements.html#concept-progress-maximum
    pub maximum: f64,
}

/// The values of `progress`, a progress element.
pub(crate) fn progress_values(main_thread: &MainThread<'_>, progress: NodeRef) -> ProgressValues {
    let element = as_element(main_thread, progress);
    ProgressValues {
        value: progress_value(element),
        maximum: progress_maximum_value(element),
    }
}

pub(crate) fn computed_properties_changed(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    let bar = match element.class_id() {
        NodeClassId::HTMLMeterElement => &meter_core(&element).bar,
        NodeClassId::HTMLProgressElement => &progress_core(&element).bar,
        _ => unreachable!("only progress and meter elements have slider tracks"),
    };
    // SAFETY: The element keeps the elements of its shadow tree alive.
    let Some(bar) = (unsafe { NodeRef::from_member(bar) }) else {
        return;
    };
    let Some(style) = as_element(main_thread, element).installed_style() else {
        return;
    };
    let values = style.computed_values();
    let has_native_appearance =
        values.appearance() != css_enums::appearance::NONE && !values.native_appearance_disabled();
    let style = if has_native_appearance {
        ""
    } else {
        "block-size: 100%; margin-block-start: 0; border-radius: 0; background-color: gray;"
    };
    set_style(main_thread, bar, style);
}
