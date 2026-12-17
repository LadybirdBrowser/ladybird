/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::ffi::c_void;

use ak::{Utf16FlyString, Utf16String};

use crate::dom::document::CppDocument;
use crate::dom::element::CppElement;
use crate::html::navigable::CppNavigable;

unsafe extern "C" {
    fn web_dom_document_ensure_dynamic_view_transition_style_sheet(document: *mut c_void);
    fn web_dom_document_set_dynamic_view_transition_style_sheet_rules(document: *mut c_void, rules: usize);
    fn web_dom_document_set_rendering_suppression_for_view_transitions(document: *mut c_void, value: bool);
    fn web_view_transition_document_request_rendering_update(document: *mut c_void);
    fn web_view_transition_document_set_captured_classes(
        document: *mut c_void,
        names: *const usize,
        classes: *const usize,
        count: usize,
    );
    fn web_view_transition_update_layout_for_capture(document: *mut c_void);
    fn web_view_transition_update_layout_for_pseudo_element_styles(document: *mut c_void);
    fn web_view_transition_snapshot_containing_block_size(navigable: *mut c_void, size: *mut Size);
    fn web_view_transition_element_is_rendered(element: *mut c_void) -> bool;
    fn web_view_transition_element_has_more_than_one_box_fragment(element: *mut c_void) -> bool;
    fn web_view_transition_element_border_box_size(element: *mut c_void, size: *mut Size);
    fn web_view_transition_element_document_scoped_view_transition_name(element: *mut c_void, name: *mut usize)
    -> bool;
    fn web_view_transition_element_view_transition_classes(
        element: *mut c_void,
        classes: *mut c_void,
        append: unsafe extern "C" fn(*mut c_void, usize),
    );
    fn web_view_transition_element_skips_its_contents(element: *mut c_void) -> bool;
    fn web_view_transition_element_flat_tree_parent_element(element: *mut c_void) -> *mut c_void;
    fn web_view_transition_element_set_captured_in_a_view_transition(element: *mut c_void, value: bool);
    fn web_view_transition_element_computed_value(element: *mut c_void, property: CapturedProperty) -> usize;
}

/// A property whose computed value a view transition captures, numbered as ViewTransition.cpp expects.
#[derive(Clone, Copy)]
#[repr(u8)]
pub(super) enum CapturedProperty {
    WritingMode,
    Direction,
    TextOrientation,
    MixBlendMode,
    BackdropFilter,
    ColorScheme,
}

#[derive(Clone, Copy, Default, PartialEq)]
#[repr(C)]
pub(super) struct Size {
    pub(super) width: f64,
    pub(super) height: f64,
}

impl CppDocument {
    pub(super) fn ensure_dynamic_view_transition_style_sheet(&self) {
        // SAFETY: The Document is live.
        unsafe { web_dom_document_ensure_dynamic_view_transition_style_sheet(self.as_ptr()) };
    }

    /// Replaces the rules of the dynamic view transition style sheet with those `rules` is the text of.
    /// https://drafts.csswg.org/css-view-transitions-1/#document-dynamic-view-transition-style-sheet
    pub(super) fn set_dynamic_view_transition_style_sheet_rules(&self, rules: Utf16String) {
        // SAFETY: The Document is live and has the style sheet, and the text is handed over.
        unsafe {
            web_dom_document_set_dynamic_view_transition_style_sheet_rules(self.as_ptr(), rules.into_raw());
        }
    }

    /// https://drafts.csswg.org/css-view-transitions-1/#document-rendering-suppression-for-view-transitions
    pub(super) fn set_rendering_suppression_for_view_transitions(&self, value: bool) {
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
        let names: Vec<usize> = classes.iter().map(|(name, _)| name.raw_identity()).collect();
        let classes: Vec<usize> = classes.iter().map(|(_, class)| class.raw_identity()).collect();
        // SAFETY: The Document is live, and LibWeb reads the names and the classes for the call alone.
        unsafe {
            web_view_transition_document_set_captured_classes(
                self.as_ptr(),
                names.as_ptr(),
                classes.as_ptr(),
                names.len(),
            );
        }
    }

    pub(super) fn update_layout_for_view_transition_capture(&self) {
        // SAFETY: The Document is live.
        unsafe { web_view_transition_update_layout_for_capture(self.as_ptr()) };
    }

    pub(super) fn update_layout_for_view_transition_pseudo_element_styles(&self) {
        // SAFETY: The Document is live.
        unsafe { web_view_transition_update_layout_for_pseudo_element_styles(self.as_ptr()) };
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
    /// The serialization of the computed value of `property` for the element, which has a computed style.
    pub(super) fn computed_value(&self, property: CapturedProperty) -> Utf16String {
        // SAFETY: The element is live, and LibWeb hands over the text.
        unsafe { Utf16String::from_raw_owned(web_view_transition_element_computed_value(self.as_ptr(), property)) }
    }

    /// https://drafts.csswg.org/css-images-4/#element-not-rendered
    pub(super) fn is_rendered(&self) -> bool {
        // SAFETY: The element is live.
        unsafe { web_view_transition_element_is_rendered(self.as_ptr()) }
    }

    pub(super) fn has_more_than_one_box_fragment(&self) -> bool {
        // SAFETY: The element is live.
        unsafe { web_view_transition_element_has_more_than_one_box_fragment(self.as_ptr()) }
    }

    pub(super) fn border_box_size(&self) -> Size {
        let mut size = Size::default();
        // SAFETY: The element is live, and LibWeb writes the size.
        unsafe { web_view_transition_element_border_box_size(self.as_ptr(), &raw mut size) };
        size
    }

    /// https://drafts.csswg.org/css-view-transitions-1/#document-scoped-view-transition-name
    pub(super) fn document_scoped_view_transition_name(&self) -> Option<Utf16FlyString> {
        let mut name = 0;
        // SAFETY: The element is live, and LibWeb hands over the name if it has one.
        unsafe {
            web_view_transition_element_document_scoped_view_transition_name(self.as_ptr(), &raw mut name)
                .then(|| Utf16FlyString::from_raw_owned(name))
        }
    }

    /// The identifier strings of the computed value of view-transition-class for the element.
    pub(super) fn view_transition_classes(&self) -> Vec<Utf16FlyString> {
        unsafe extern "C" fn append(classes: *mut c_void, class: usize) {
            // SAFETY: The context is the list below, and LibWeb hands over the class.
            unsafe { (*classes.cast::<Vec<Utf16FlyString>>()).push(Utf16FlyString::from_raw_owned(class)) };
        }
        let mut classes = Vec::new();
        // SAFETY: The element is live, and LibWeb calls back with the list for the call alone.
        unsafe {
            web_view_transition_element_view_transition_classes(self.as_ptr(), (&raw mut classes).cast(), append);
        }
        classes
    }

    /// https://drafts.csswg.org/css-contain-2/#skips-its-contents
    pub(super) fn skips_its_contents(&self) -> bool {
        // SAFETY: The element is live.
        unsafe { web_view_transition_element_skips_its_contents(self.as_ptr()) }
    }

    /// https://drafts.csswg.org/css-scoping-1/#flat-tree
    pub(super) fn flat_tree_parent_element(&self) -> Option<CppElement> {
        // SAFETY: The element is live, and LibWeb returns null or a live element.
        let parent = unsafe { web_view_transition_element_flat_tree_parent_element(self.as_ptr()) };
        // SAFETY: The parent is live.
        (!parent.is_null()).then(|| unsafe { CppElement::from_raw(parent) })
    }

    /// https://drafts.csswg.org/css-view-transitions-1/#captured-in-a-view-transition
    pub(super) fn set_captured_in_a_view_transition(&self, value: bool) {
        // SAFETY: The element is live.
        unsafe { web_view_transition_element_set_captured_in_a_view_transition(self.as_ptr(), value) };
    }
}
