/*
 * Copyright (c) 2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2025, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! VisualViewport, https://drafts.csswg.org/cssom-view/#visualviewport

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::{Gc, Realm, Trace, Vm};
use libweb_rust::dom::bindings::{EventTargetCell, OnMainThread};
use libweb_rust::dom::visual_viewport::DocumentVisualViewport;

use crate::bindings::WebIdlResult;
use crate::bindings::event_target::{CppEventTarget, GetTheParent};
use crate::bindings::interface::{Ref, Wrappable, allocate, cell_from_abi};
use crate::bindings::world::BrandedCallContext;
use crate::dom::document::CppDocument;

// https://drafts.csswg.org/cssom-view/#visualviewport
#[derive(Trace)]
pub(crate) struct VisualViewport {
    event_target: CppEventTarget,
    realm: Gc<Realm>,
    document: CppDocument,
}

impl Wrappable for VisualViewport {
    fn relevant_realm(&self) -> Option<Gc<Realm>> {
        Some(self.realm)
    }

    fn cpp_parent(&self) -> Option<NonNull<c_void>> {
        self.event_target.as_cpp_parent()
    }
}

impl GetTheParent for VisualViewport {
    fn get_the_parent(&self) -> Option<CppEventTarget> {
        None
    }
}

impl VisualViewport {
    /// The VisualViewport of `document`, which is made the first time it is asked for.
    pub(crate) fn of_document(vm: &Vm, cx: impl OnMainThread, document: &CppDocument) -> Ref<Self> {
        let visual_viewport = DocumentVisualViewport::of(cx, document.cell());
        if let Some(object) = visual_viewport.object() {
            // SAFETY: The document holds a VisualViewport only, which it keeps alive.
            return unsafe { cell_from_abi(object.as_ptr()) };
        }
        let object = allocate(vm, |_| VisualViewport {
            event_target: CppEventTarget::new(),
            realm: document.relevant_settings_object().realm(),
            document: document.clone(),
        });
        object.event_target.set_owner(object);
        // SAFETY: The event target is live, as the object holds it.
        let event_target = unsafe { &*object.event_target.as_ptr().cast::<EventTargetCell>() };
        let cell = NonNull::new(object.as_ptr().cast()).expect("a visual viewport has a cell");
        visual_viewport.set_object(cell, event_target);
        object
    }

    pub(crate) fn event_target(&self) -> &CppEventTarget {
        &self.event_target
    }

    fn visual_viewport(&self, cx: &BrandedCallContext<'_>) -> DocumentVisualViewport {
        DocumentVisualViewport::of(cx, self.document.cell())
    }

    // https://drafts.csswg.org/cssom-view/#dom-visualviewport-offsetleft
    pub(crate) fn offset_left(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.visual_viewport(cx).offset_left())
    }

    // https://drafts.csswg.org/cssom-view/#dom-visualviewport-offsettop
    pub(crate) fn offset_top(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.visual_viewport(cx).offset_top())
    }

    // https://drafts.csswg.org/cssom-view/#dom-visualviewport-pageleft
    pub(crate) fn page_left(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.visual_viewport(cx).page_left())
    }

    // https://drafts.csswg.org/cssom-view/#dom-visualviewport-pagetop
    pub(crate) fn page_top(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.visual_viewport(cx).page_top())
    }

    // https://drafts.csswg.org/cssom-view/#dom-visualviewport-width
    pub(crate) fn width(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.visual_viewport(cx).width())
    }

    // https://drafts.csswg.org/cssom-view/#dom-visualviewport-height
    pub(crate) fn height(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.visual_viewport(cx).height())
    }

    // https://drafts.csswg.org/cssom-view/#dom-visualviewport-scale
    pub(crate) fn scale(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.visual_viewport(cx).scale())
    }
}
