/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! InternalAnimationTimeline, the timeline whose time tests set.

use libjs_rust::api::{Trace, Visitor};

use crate::animations::animation_timeline::{AnimationTimeline, finalize_timeline};
use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Ref, Wrappable, inherits};
use crate::bindings::world::BrandedCallContext;

#[repr(C)]
pub(crate) struct InternalAnimationTimeline {
    timeline: AnimationTimeline,
}

// SAFETY: The timeline visits what it reaches.
unsafe impl Trace for InternalAnimationTimeline {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        self.timeline.trace(visitor);
    }
}

inherits!(InternalAnimationTimeline, AnimationTimeline, timeline);

impl Wrappable for InternalAnimationTimeline {
    const TRACED_ON_OWNER_THREAD_ONLY: bool = true;
    const FINALIZES: bool = true;

    fn finalize(object: Ref<Self>) {
        finalize_timeline(&object.timeline);
    }
}

impl InternalAnimationTimeline {
    pub(crate) fn from_timeline(timeline: AnimationTimeline) -> Self {
        Self { timeline }
    }

    pub(crate) fn timeline(&self) -> &AnimationTimeline {
        &self.timeline
    }

    pub(crate) fn set_time(&self, cx: &BrandedCallContext<'_>, time: Option<f64>) -> WebIdlResult<()> {
        self.timeline.record().set_internal_time(cx, time, false);
        Ok(())
    }

    pub(crate) fn set_time_for_observation(&self, cx: &BrandedCallContext<'_>, time: f64) -> WebIdlResult<()> {
        self.timeline.record().set_internal_time(cx, Some(time), true);
        Ok(())
    }
}
