/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! AnimationPlaybackEvent, https://drafts.csswg.org/web-animations-2/#animationplaybackevent

use ak::Utf16String;
use libcompositing_rust::animation_timing::{TimeValue, TimeValueType};
use libjs_rust::api::{Trace, Vm};
use libwebcommon_rust::high_resolution_time::clocks::unsafe_shared_current_time;

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::css::css_numeric_value::{AnyCSSNumericValue, CSSNumberish};
use crate::css::css_unit_value::CSSUnitValue;
use crate::dom::event::inherits_event;
use crate::dom::event::{Event, EventInit};

/// The dictionary AnimationPlaybackEventInit of Animations/AnimationPlaybackEvent.idl.
pub(crate) struct AnimationPlaybackEventInit {
    pub(crate) parent: EventInit,
    pub(crate) current_time: Option<CSSNumberish>,
    pub(crate) timeline_time: Option<CSSNumberish>,
}

// https://drafts.csswg.org/web-animations-2/#animationplaybackevent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct AnimationPlaybackEvent {
    event: Event,
    // https://drafts.csswg.org/web-animations-2/#dom-animationplaybackevent-currenttime
    current_time: Option<CSSNumberish>,
    // https://drafts.csswg.org/web-animations-2/#dom-animationplaybackevent-timelinetime
    timeline_time: Option<CSSNumberish>,
}

inherits_event!(AnimationPlaybackEvent, Event, event);

impl Wrappable for AnimationPlaybackEvent {}

/// A time value as the CSSNumberish that the attributes of the event expose: a double for milliseconds and a
/// CSSUnitValue for a percentage.
pub(crate) fn time_value_as_css_numberish(vm: &Vm, time: TimeValue) -> CSSNumberish {
    match time.r#type {
        TimeValueType::Milliseconds => CSSNumberish::Double(time.value),
        TimeValueType::Percentage => CSSNumberish::CSSNumericValue(AnyCSSNumericValue::CSSUnitValue(
            CSSUnitValue::create(vm, time.value, "percent"),
        )),
    }
}

impl AnimationPlaybackEvent {
    pub(crate) fn create(
        vm: &Vm,
        unsafe_creation_time: f64,
        event_name: &Utf16String,
        event_init: AnimationPlaybackEventInit,
    ) -> Ref<AnimationPlaybackEvent> {
        let event = Event::new_at::<AnimationPlaybackEvent>(unsafe_creation_time, event_name, &event_init.parent);
        allocate(vm, |_| AnimationPlaybackEvent {
            event,
            current_time: event_init.current_time,
            timeline_time: event_init.timeline_time,
        })
    }

    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: AnimationPlaybackEventInit,
    ) -> WebIdlResult<Ref<AnimationPlaybackEvent>> {
        Ok(Self::create(
            cx.vm(),
            unsafe_shared_current_time(),
            &r#type,
            event_init_dict,
        ))
    }

    pub(crate) fn current_time(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<CSSNumberish>> {
        Ok(self.current_time)
    }

    pub(crate) fn timeline_time(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<CSSNumberish>> {
        Ok(self.timeline_time)
    }
}
