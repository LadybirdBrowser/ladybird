/*
 * Copyright (c) 2026, Tim Ledbetter <tim.ledbetter@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! FontFaceSetLoadEvent, https://drafts.csswg.org/css-font-loading/#fontfacesetloadevent

use ak::Utf16String;
use libjs_rust::api::{Gc, MarkedVec, Realm, Trace, Vm};

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::{FrozenArray, WorldArrays};
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::css::font_face::FontFace;
use crate::dom::event::inherits_event;
use crate::dom::event::{Event, EventInit};

/// The dictionary FontFaceSetLoadEventInit of CSS/FontFaceSetLoadEvent.idl.
pub(crate) struct FontFaceSetLoadEventInit<'vm> {
    pub(crate) parent: EventInit,
    pub(crate) fontfaces: MarkedVec<'vm, Ref<FontFace>>,
}

// https://drafts.csswg.org/css-font-loading/#fontfacesetloadevent
#[derive(Trace)]
#[repr(C)]
pub(crate) struct FontFaceSetLoadEvent {
    event: Event,
    fontfaces: Vec<Ref<FontFace>>,
    fontfaces_arrays: WorldArrays,
}

inherits_event!(FontFaceSetLoadEvent, Event, event);

impl Wrappable for FontFaceSetLoadEvent {}

impl FontFaceSetLoadEvent {
    pub(crate) fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        event_name: &Utf16String,
        event_init: EventInit,
        fontfaces: &MarkedVec<'_, Ref<FontFace>>,
    ) -> Ref<FontFaceSetLoadEvent> {
        let event = Event::new::<FontFaceSetLoadEvent>(realm, event_name, &event_init);
        allocate(vm, |_| FontFaceSetLoadEvent {
            event,
            fontfaces: fontfaces.to_vec(),
            fontfaces_arrays: WorldArrays::default(),
        })
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontfacesetloadevent-fontfacesetloadevent
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        r#type: Utf16String,
        event_init_dict: FontFaceSetLoadEventInit<'_>,
    ) -> WebIdlResult<Ref<FontFaceSetLoadEvent>> {
        let fontfaces = MarkedVec::with_capacity(cx.vm(), event_init_dict.fontfaces.len());
        for font_face in event_init_dict.fontfaces.values().iter() {
            fontfaces.push(*font_face);
        }
        Ok(Self::create(
            cx.vm(),
            cx.realm(),
            &r#type,
            event_init_dict.parent,
            &fontfaces,
        ))
    }

    // https://drafts.csswg.org/css-font-loading/#dom-fontfacesetloadevent-fontfaces
    pub(crate) fn fontfaces(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<FrozenArray> {
        self.fontfaces_arrays.get_or_create(cx, || {
            let fontfaces = MarkedVec::with_capacity(cx.vm(), self.fontfaces.len());
            for font_face in &self.fontfaces {
                fontfaces.push(*font_face);
            }
            FrozenArray::from_values(cx, fontfaces)
        })
    }
}
