/*
 * Copyright (c) 2018-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The img element, https://html.spec.whatwg.org/multipage/embedded-content.html#the-img-element
//!
//! An img element whose image is known not to render shows its alternative text in a shadow tree instead. Its image
//! requests are in image.rs.

use core::ptr::NonNull;

use crate::css::style::bridge::ElementBoxKind;
use crate::css::style::element_facts::ELEMENT_FACTS_BOX_KIND;
use crate::css::style::element_facts::record_element_facts;
use crate::dom::element::Element;
use crate::dom::element::as_element;
use crate::dom::element_factory;
use crate::dom::element_factory::CreatedElementName;
use crate::dom::entry_node::EntryNode;
use crate::dom::hooks;
use crate::dom::hooks::IMAGE_REQUEST_STATE_BROKEN;
use crate::dom::hooks::IMAGE_REQUEST_STATE_UNAVAILABLE;
use crate::dom::layout_invalidation::set_needs_layout_tree_update;
use crate::dom::node_objects::create_text;
use crate::dom::node_ref::NodeRef;
use crate::dom::strings::BorrowedString;
use crate::dom::strings::StringField;
use crate::html::html_element::set_attribute_value;
use crate::html::image::current_image_data;
use crate::html::image::image_core;
use crate::html::image_provider::shared_resource_request_is_fetching;
use crate::html::presentational_hints::attribute_in_no_namespace;
use crate::html::presentational_hints::has_attribute;
use crate::html::select_rendering::append;
use crate::html::text_control::set_text_node_data;
use crate::stage::MainThread;

fn alt(img: Element<'_>) -> Option<&StringField> {
    attribute_in_no_namespace(img, ak::fly_string_raw!("alt"))
}

fn alt_text_node(img: NodeRef) -> Option<NodeRef> {
    // SAFETY: The img element keeps the text node alive.
    unsafe { NodeRef::from_member(&image_core(&img).alt_text_node) }
}

fn is_image_pending(img: Element<'_>) -> bool {
    // INTEROP: An image whose fetch is still in progress, or whose lazy load is deferred, is expected to produce image
    //          data later, so the element renders as blank space instead of its alt text while waiting.
    let node: NodeRef = img.node().into();
    let core = image_core(&node);
    // SAFETY: The core keeps a reference to its current request, which lives as long as the core names it.
    let current_request = unsafe { core.current_request.get().as_ref() };
    let state = current_request.map_or(IMAGE_REQUEST_STATE_UNAVAILABLE, |request| request.state.get());
    if state == IMAGE_REQUEST_STATE_BROKEN {
        return false;
    }
    if !core.pending_request.get().is_null() || !core.lazy_load_resumption_steps.get().is_null() {
        return true;
    }
    if current_request
        .and_then(|request| NonNull::new(request.shared_resource_request.get()))
        // SAFETY: The img element keeps the shared resource request of its request alive.
        .is_some_and(|request| unsafe { shared_resource_request_is_fetching(request) })
    {
        return true;
    }
    // Every failure path of "update the image data" sets the broken state synchronously, so an unavailable request on an
    // element with a source is never final: it is either awaiting the fetch, fetching, or awaiting delivery of a finished
    // fetch's data (the successful-fetch callback is deferred through a queued task, during which the request is already
    // not fetching anymore). A picture parent alone does not count: an img with neither attribute never runs "update the
    // image data", so it must keep rendering its alt text.
    state == IMAGE_REQUEST_STATE_UNAVAILABLE
        && (attribute_in_no_namespace(img, ak::fly_string_raw!("src")).is_some_and(|src| !src.is_empty())
            || has_attribute(img, ak::fly_string_raw!("srcset")))
}

/// https://html.spec.whatwg.org/multipage/rendering.html#images-3
fn renders_as_alt_text(img: Element<'_>) -> bool {
    current_image_data(img.node().into()).0.is_none() && !is_image_pending(img)
}

fn shows_alternative_text(img: Element<'_>) -> bool {
    alt(img).is_some_and(|alt| !alt.is_empty()) && renders_as_alt_text(img)
}

pub(crate) fn box_kind(img: Element<'_>) -> ElementBoxKind {
    if shows_alternative_text(img) {
        ElementBoxKind::FromDisplay
    } else {
        ElementBoxKind::Image
    }
}

/// Publishes which box `img` asks for. A box of the kind it asked for before is built again.
fn record_box_kind(main_thread: &mut MainThread<'_>, img: NodeRef) {
    record_element_facts(main_thread, img, ELEMENT_FACTS_BOX_KIND);
    let box_kind = box_kind(as_element(main_thread, img)) as u8;
    if image_core(&img).recorded_box_kind.replace(box_kind) != box_kind {
        set_needs_layout_tree_update(main_thread, img);
    }
}

fn create_alt_text_shadow_tree(main_thread: &mut MainThread<'_>, img: NodeRef) {
    assert!(img.shadow_root().is_none());
    let shadow_root = hooks::create_user_agent_shadow_root(main_thread, img, false);

    let wrapper = element_factory::create_html_element(main_thread, img.document(), CreatedElementName::Div);
    // Keep the wrapper from introducing a block or a bidi isolate so the fallback behaves as ordinary phrasing content.
    let style = ak::Utf16String::from_ascii(b"display: inline; unicode-bidi: normal;");
    set_attribute_value(main_thread, wrapper, const { BorrowedString::constant("style") }, style);
    let alternative_text =
        alt(as_element(main_thread, img)).map_or_else(Default::default, StringField::to_utf16_string);
    let text = create_text(main_thread, img, alternative_text);
    image_core(&img).alt_text_node.set(Some(text.pointer()));
    append(main_thread, wrapper, text);
    append(main_thread, shadow_root, wrapper);
}

pub(super) fn remove_alt_text_shadow_tree(main_thread: &mut MainThread<'_>, img: NodeRef) {
    // A new request can stop the image rendering as its alternative text, which changes the box it asks for.
    record_box_kind(main_thread, img);
    if alt_text_node(img).is_none() {
        return;
    }

    hooks::remove_shadow_root(main_thread, img);
    image_core(&img).alt_text_node.set(None);
}

pub(super) fn update_alt_text_shadow_tree(main_thread: &mut MainThread<'_>, img: NodeRef) {
    // Whether the image renders as its alternative text decides which box it asks for.
    record_box_kind(main_thread, img);
    if !shows_alternative_text(as_element(main_thread, img)) {
        remove_alt_text_shadow_tree(main_thread, img);
        return;
    }

    let Some(text) = alt_text_node(img) else {
        // OPTIMIZATION: Only a connected image is rendered, so one that is not connected gets its alternative text as it
        //               is prepared for style computation once it connects. An image that the parser or a script gives
        //               an alt attribute before a src attribute, which makes it pending, never needs it then.
        if img.is_connected() {
            create_alt_text_shadow_tree(main_thread, img);
        }
        return;
    };

    let alternative_text =
        alt(as_element(main_thread, img)).map_or_else(Default::default, StringField::to_utf16_string);
    set_text_node_data(main_thread, text, &alternative_text);
}

pub(crate) fn needs_preparation_for_style_computation(main_thread: &MainThread<'_>, img: NodeRef) -> bool {
    alt_text_node(img).is_none() && shows_alternative_text(as_element(main_thread, img))
}

/// Makes the shadow tree that shows the alternative text of `img`, if it needs one and has none yet. C++ calls this as
/// it prepares the element for style computation.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_image_create_alt_text_shadow_tree_if_needed(img: EntryNode<'_>) {
    let (mut main_thread, img) = img.enter();
    if needs_preparation_for_style_computation(&main_thread, img) {
        create_alt_text_shadow_tree(&mut main_thread, img);
    }
}
