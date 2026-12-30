/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;

use ak::Utf16FlyString;
use libjs_rust::api::Vm;
use libweb_rust::dom::cssom_view::border_box_size;
use libweb_rust::dom::view_transition_tree::{self, ViewTransitionCapture, ViewTransitionImage};
use libweb_rust::dom::{element_visibility, view_transition};

use crate::bindings::world::on_main_thread;
use crate::dom::document::CppDocument;
use crate::dom::element::CppElement;
use crate::html::navigable::CppNavigable;

unsafe extern "C" {
    fn web_dom_document_set_rendering_suppression_for_view_transitions(document: *mut c_void, value: bool);
    fn web_view_transition_document_request_rendering_update(document: *mut c_void);
    fn web_view_transition_snapshot_containing_block_size(navigable: *mut c_void, size: *mut Size);
    /// `capture` is a `ViewTransitionCapture`.
    fn web_view_transition_element_capture_image(element: *mut c_void, is_document_element: bool, capture: *mut c_void);
}

#[derive(Clone, Copy, Default, PartialEq)]
#[repr(C)]
pub(super) struct Size {
    pub(super) width: f64,
    pub(super) height: f64,
}

impl CppDocument {
    pub(super) fn ensure_dynamic_view_transition_style_sheet(&self) {
        libweb_rust::scope_sheets::ensure_dynamic_view_transition_style_sheet(
            self.node().on_main_thread(),
            self.cell(),
        );
    }

    /// https://drafts.csswg.org/css-view-transitions-1/#document-rendering-suppression-for-view-transitions
    pub(super) fn set_rendering_suppression_for_view_transitions(&self, vm: &Vm, value: bool) {
        view_transition_tree::set_rendering_suppression_for_view_transitions(on_main_thread(vm), self.cell(), value);
        // SAFETY: The Document is live.
        unsafe { web_dom_document_set_rendering_suppression_for_view_transitions(self.as_ptr(), value) };
    }

    /// Asks for a rendering update of the document.
    pub(super) fn request_rendering_update(&self) {
        // SAFETY: The Document is live.
        unsafe { web_view_transition_document_request_rendering_update(self.as_ptr()) };
    }

    /// Has the selectors of the named view transition pseudo-elements match their classes against `classes`: each is a
    /// view transition name with a class of the element captured under that name.
    pub(super) fn set_view_transition_captured_classes(&self, classes: &[(&Utf16FlyString, &Utf16FlyString)]) {
        view_transition::set_captured_classes(self.node().on_main_thread(), self.cell(), classes);
    }

    pub(super) fn update_layout_for_view_transition_capture(&self) {
        view_transition::update_layout_for_capture(self.node().on_main_thread(), self.cell());
    }

    pub(super) fn update_layout_for_view_transition_pseudo_element_styles(&self) {
        view_transition::update_layout_for_pseudo_element_styles(self.node().on_main_thread(), self.cell());
    }
}

impl CppNavigable {
    /// https://drafts.csswg.org/css-view-transitions-1/#snapshot-containing-block-size
    pub(super) fn snapshot_containing_block_size(&self) -> Size {
        let mut size = Size::default();
        // SAFETY: The navigable is live, and LibWeb writes the size.
        unsafe { web_view_transition_snapshot_containing_block_size(self.as_ptr(), &raw mut size) };
        size
    }
}

impl CppElement {
    /// https://drafts.csswg.org/css-images-4/#element-not-rendered
    pub(super) fn is_rendered(&self) -> bool {
        view_transition::is_rendered(self.on_main_thread(), self.cell())
    }

    /// Has the element painted into an image, or nothing if it paints nothing. That is `previous_image`, one captured
    /// before, where the element still looks the same.
    /// https://drafts.csswg.org/css-view-transitions-1/#capture-the-image
    pub(super) fn capture_view_transition_image(
        &self,
        is_document_element: bool,
        previous_image: Option<ViewTransitionImage>,
    ) -> Option<ViewTransitionImage> {
        let mut capture = ViewTransitionCapture::of_element(previous_image);
        // SAFETY: The element is live, and LibWeb takes the capture for what it is.
        unsafe {
            web_view_transition_element_capture_image(self.as_ptr(), is_document_element, (&raw mut capture).cast());
        }
        capture.into_image()
    }

    pub(super) fn has_more_than_one_box_fragment(&self) -> bool {
        view_transition::has_more_than_one_box_fragment(self.on_main_thread(), self.cell())
    }

    pub(super) fn border_box_size(&self) -> Size {
        let size = border_box_size(self.on_main_thread(), self.cell());
        Size {
            width: size.width.to_double(),
            height: size.height.to_double(),
        }
    }

    /// https://drafts.csswg.org/css-view-transitions-1/#document-scoped-view-transition-name
    pub(super) fn document_scoped_view_transition_name(&self) -> Option<Utf16FlyString> {
        view_transition::document_scoped_view_transition_name(self.on_main_thread(), self.cell())
    }

    /// The identifier strings of the computed value of view-transition-class for the element, where it is associated with
    /// the document of the element.
    pub(super) fn view_transition_classes(&self) -> Vec<Utf16FlyString> {
        view_transition::view_transition_classes(self.on_main_thread(), self.cell())
    }

    /// https://drafts.csswg.org/css-contain-2/#skips-its-contents
    pub(super) fn skips_its_contents(&self) -> bool {
        element_visibility::skips_its_contents(self.on_main_thread(), self.cell())
    }

    /// https://drafts.csswg.org/css-scoping-1/#flat-tree
    pub(super) fn flat_tree_parent_element(&self) -> Option<CppElement> {
        let parent = view_transition::flat_tree_parent_element(self.on_main_thread(), self.cell())?;
        // SAFETY: The parent is a live element.
        Some(unsafe { CppElement::from_raw(parent.as_ptr().cast()) })
    }

    /// https://drafts.csswg.org/css-view-transitions-1/#captured-in-a-view-transition
    pub(super) fn set_captured_in_a_view_transition(&self, value: bool) {
        element_visibility::set_captured_in_a_view_transition(self.on_main_thread(), self.cell(), value);
    }
}
