/*
 * Copyright (c) 2018-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The img element, https://html.spec.whatwg.org/multipage/embedded-content.html#the-img-element
//!
//! An img element whose image is known not to render shows its alternative text in a shadow tree instead. The img element
//! of an image document fits its viewport, and a click shows it at its natural size. Its image requests are in image.rs.

use crate::dom::shadow_root::create_user_agent_shadow_root;
use crate::dom::shadow_root::remove_shadow_root;
use core::cell::RefCell;
use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::HashSet;

use crate::css::css_pixels::CssPixelSize;
use crate::css::css_pixels::CssPixels;
use crate::css::css_pixels::FfiCssPixelSize;
use crate::css::property_metadata::property_id;
use crate::css::style::bridge::ElementBoxKind;
use crate::css::style::element_facts::ELEMENT_FACTS_BOX_KIND;
use crate::css::style::element_facts::record_element_facts;
use crate::dom::element::Element;
use crate::dom::element::as_element;
use crate::dom::element_factory;
use crate::dom::element_factory::CreatedElementName;
use crate::dom::entry_node::EntryNode;
use crate::dom::hooks;
use crate::dom::hooks::GeometryRead;
use crate::dom::hooks::IMAGE_REQUEST_STATE_BROKEN;
use crate::dom::hooks::IMAGE_REQUEST_STATE_UNAVAILABLE;
use crate::dom::hooks::ImageStep;
use crate::dom::hooks::IsSubtreeRoot;
use crate::dom::layout_invalidation::LayoutTreeUpdateReason;
use crate::dom::layout_invalidation::set_needs_layout_tree_update;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::NodePointer;
use crate::dom::node_objects::create_text;
use crate::dom::node_ref::NodeRef;
use crate::dom::node_ref::RawNodeRef;
use crate::dom::rare_extras::ensure_rare_extras;
use crate::dom::rare_extras::rare_extras;
use crate::dom::rooted_nodes::with_rooted_nodes;
use crate::dom::strings::BorrowedString;
use crate::dom::strings::StringField;
use crate::html::html_element::set_attribute_value;
use crate::html::image;
use crate::html::image::IMAGE_IS_CHILD_OF_PICTURE;
use crate::html::image::IMAGE_SHOWS_AT_NATURAL_SIZE;
use crate::html::image::current_image_data;
use crate::html::image::image_core;
use crate::html::image::update_the_image_data_for_relevant_mutation;
use crate::html::navigable::is_top_level_traversable;
use crate::html::navigable_container::node_navigable;
use crate::html::navigable_container::retarget_document_observer;
use crate::html::presentational_hints::attribute_in_no_namespace;
use crate::html::presentational_hints::has_attribute;
use crate::html::select_rendering::append;
use crate::html::source::is_picture;
use crate::html::source_set;
use crate::html::text_control::set_text_node_data;
use crate::stage::MainThread;

unsafe extern "C" {
    /// Has the img element of an image document hand each click event at it to
    /// rust_html_image_toggle_image_document_zoom().
    fn web_html_image_element_listen_for_image_document_click(img: RawNodeRef);
    /// Returns a new DOM::DocumentObserver that calls rust_html_image_document_became_inactive() each time the node
    /// document of the img element stops being fully active.
    fn web_html_image_element_observe_document_activity(img: RawNodeRef) -> NonNull<c_void>;
}

/// The img elements whose node document a document is, which react as its viewport or the results of its media queries
/// change. The set keeps none of them alive: each leaves it in its finalizer.
#[derive(Default)]
pub(crate) struct ImageElementsField(RefCell<HashSet<NodePointer>>);

fn register_with_document(main_thread: &mut MainThread<'_>, img: NodeRef, document: NodeRef) {
    let images = &ensure_rare_extras(main_thread, document)
        .ensure_rarer()
        .image_elements
        .0;
    let is_new = images.borrow_mut().insert(img.pointer());
    assert!(is_new);
}

fn image_elements<'a>(document: NodeRef) -> Option<&'a RefCell<HashSet<NodePointer>>> {
    Some(&rare_extras(document)?.rarer()?.image_elements.0)
}

fn unregister_from_document(img: NodeRef, document: NodeRef) {
    let was_removed = image_elements(document).is_some_and(|images| images.borrow_mut().remove(&img.pointer()));
    assert!(was_removed);
}

/// Runs `steps` for each img element whose node document is `document`, except one that leaves it before its turn.
fn for_each_image_element_of(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    mut steps: impl FnMut(&mut MainThread<'_>, NodeRef),
) {
    let Some(images) = image_elements(document) else {
        return;
    };
    with_rooted_nodes(main_thread, |main_thread, rooted_images| {
        for &img in &*images.borrow() {
            // SAFETY: An img element leaves the set before it dies.
            rooted_images.push(unsafe { NodeRef::from_pointer(img) });
        }
        for index in 0..rooted_images.len() {
            let img = rooted_images.get(index);
            if img.document() == document {
                steps(main_thread, img);
            }
        }
    });
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#concept-img-dimension-attribute-source
pub(super) fn dimension_attribute_source(img: NodeRef) -> NodeRef {
    // SAFETY: The img element keeps its dimension attribute source alive.
    unsafe { NodeRef::from_member(&image_core(&img).dimension_attribute_source) }.unwrap_or(img)
}

/// Sets the dimension attribute source of `img` to `source`, a source element, or to `img` itself where `source` is
/// none.
pub(super) fn set_dimension_attribute_source(main_thread: &mut MainThread<'_>, img: NodeRef, source: Option<NodeRef>) {
    let source = source.map(NodeRef::pointer);
    let core = image_core(&img);
    if core.dimension_attribute_source.get() != source {
        core.dimension_attribute_source.set(source);
        republish_presentational_hints(main_thread, img);
    }
}

/// Has the dimension attribute source of `img` follow the source elements of its picture element.
pub(super) fn update_dimension_attribute_source(main_thread: &mut MainThread<'_>, img: NodeRef) {
    let source = source_set::select_dimension_attribute_source(main_thread, img);
    set_dimension_attribute_source(main_thread, img, source);
}

/// Has style map the width and height attributes of the dimension attribute source of `img` again.
pub(super) fn republish_presentational_hints(main_thread: &mut MainThread<'_>, img: NodeRef) {
    hooks::image_step(main_thread, img, ImageStep::RepublishPresentationalHints, 0, None);
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#concept-img-dimension-attribute-source
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_image_dimension_attribute_source(img: EntryNode<'_>) -> &NodeCell {
    let (_, img) = img.enter();
    // SAFETY: The img element keeps its dimension attribute source alive.
    unsafe { &*core::ptr::from_ref(dimension_attribute_source(img).cell()) }
}

pub(crate) fn creation_steps(main_thread: &mut MainThread<'_>, img: NodeRef) {
    register_with_document(main_thread, img, img.document());

    // AD-HOC: Create a DocumentObserver eagerly to handle document lifecycle changes.
    //         The document_became_inactive callback handles the navigation case by clearing the load event delayer.
    //         A document_became_active callback is set lazily by update_the_image_data() when
    //         needed to restart image loading after the document becomes active again.
    // SAFETY: The element is live.
    let observer = unsafe { web_html_image_element_observe_document_activity(img) };
    image_core(&img).document_observer.set(observer);
}

/// Has `img` stop loading as its node document stops being fully active.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_image_document_became_inactive(img: EntryNode<'_>) {
    let (mut main_thread, img) = img.enter();
    image::document_became_inactive(&mut main_thread, img);
}

// NB: Pending image-data microtasks and fetch callbacks already retain the element;
//     detached-image-load-survives-gc.html exercises that ownership directly.
pub(crate) fn finalize(img: NodeRef) {
    image::finalize(img);
    unregister_from_document(img, img.document());
}

pub(crate) fn adopting_steps(main_thread: &mut MainThread<'_>, img: NodeRef, old_document: NodeRef) {
    unregister_from_document(img, old_document);
    register_with_document(main_thread, img, img.document());
    image_core(&img).image_document_zoom_level.set(0.0);
    image::forget_associated_map_element(img);
    retarget_document_observer(img, &image_core(&img).document_observer);
    image::continue_loading_in_new_document(main_thread, img);
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#the-img-element:html-element-insertion-steps
pub(crate) fn insertion_steps(main_thread: &mut MainThread<'_>, inserted_node: NodeRef) {
    update_dimension_attribute_source(main_thread, inserted_node);

    // 1. If insertedNode's parent is a picture element, then, count this as a relevant mutation for insertedNode.
    // INTEROP: Other browsers and WPT only count this for an img that is inserted into its picture, not for one whose
    //          picture is inserted somewhere else.
    let core = image_core(&inserted_node);
    if inserted_node.parent().is_some_and(is_picture) && !core.has(IMAGE_IS_CHILD_OF_PICTURE) {
        core.set(IMAGE_IS_CHILD_OF_PICTURE, true);
        update_the_image_data_for_relevant_mutation(main_thread, inserted_node, 0);
    }

    // AD-HOC: Paint timing only records an image that finished loading while it was in a document, so one that loaded
    //         while it was not is recorded once it is inserted into one. Other engines note an image's load once it
    //         is first painted, so its load time is no earlier than its insertion.
    if inserted_node.root().class_id().is_a(NodeClassId::Document) {
        image::process_shown_image_that_finished_loading(main_thread, inserted_node);
    }
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#the-img-element:html-element-moving-steps
pub(crate) fn moving_steps(
    main_thread: &mut MainThread<'_>,
    moved_node: NodeRef,
    is_subtree_root: IsSubtreeRoot,
    old_ancestor: NodeRef,
) {
    // 1. If isSubtreeRoot is true and oldAncestor is a picture element, then count this as a relevant mutation for
    //    movedNode.
    if is_subtree_root == IsSubtreeRoot::Yes && is_picture(old_ancestor) {
        update_the_image_data_for_relevant_mutation(main_thread, moved_node, 0);
    } else {
        update_dimension_attribute_source(main_thread, moved_node);
    }
}

/// https://html.spec.whatwg.org/multipage/embedded-content.html#the-img-element:html-element-removing-steps
pub(crate) fn removing_steps(
    main_thread: &mut MainThread<'_>,
    removed_node: NodeRef,
    is_subtree_root: IsSubtreeRoot,
    old_ancestor: NodeRef,
    _old_root: NodeRef,
) {
    let core = image_core(&removed_node);

    // 1. If isSubtreeRoot is true and oldAncestor is a picture element, then count this as a relevant mutation for
    //    removedNode.
    if is_subtree_root == IsSubtreeRoot::Yes && is_picture(old_ancestor) {
        core.set(IMAGE_IS_CHILD_OF_PICTURE, false);
        update_the_image_data_for_relevant_mutation(main_thread, removed_node, 0);
    }

    // 2. Set removedNode's last auto-sizes width to null.
    core.last_auto_sizes_width.set(None);
}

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
    let current_request = core.current_request_if_made();
    let state = current_request
        .as_ref()
        .map_or(IMAGE_REQUEST_STATE_UNAVAILABLE, |request| request.state());
    if state == IMAGE_REQUEST_STATE_BROKEN {
        return false;
    }
    if core.pending_request().is_some() || image::has_lazy_load_resumption_steps(node) {
        return true;
    }
    if current_request.is_some_and(|request| request.is_fetching()) {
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
        set_needs_layout_tree_update(main_thread, img, LayoutTreeUpdateReason::StyleChange);
    }
}

fn create_alt_text_shadow_tree(main_thread: &mut MainThread<'_>, img: NodeRef) {
    assert!(img.shadow_root().is_none());
    let shadow_root = create_user_agent_shadow_root(main_thread, img, false);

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

    remove_shadow_root(main_thread, img);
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

fn viewport_size(main_thread: &mut MainThread<'_>, img: NodeRef) -> CssPixelSize {
    let facts = hooks::prepare_geometry_read(main_thread, img, GeometryRead::DocumentState);
    CssPixelSize::new(
        CssPixels::from_raw(facts.viewport_width),
        CssPixels::from_raw(facts.viewport_height),
    )
}

pub(super) fn note_viewport_size(main_thread: &mut MainThread<'_>, img: NodeRef) {
    let size = viewport_size(main_thread, img);
    image_core(&img).last_seen_viewport_size.set(size.into());
}

/// How many times larger the image of `img`, the img element of an image document, is at its natural size than where it
/// fits the viewport, or 1 where that is not known.
fn image_document_zoom_factor(main_thread: &mut MainThread<'_>, img: NodeRef) -> f64 {
    let core = image_core(&img);
    let zoom_level = core.image_document_zoom_level.get();
    if zoom_level == 0.0
        || !node_navigable(img).is_some_and(is_top_level_traversable)
        || !core.current_request_is_available()
    {
        return 1.0;
    }

    let viewport = viewport_size(main_thread, img);
    let (viewport_width, viewport_height) = (viewport.width.to_double(), viewport.height.to_double());
    if viewport_width <= 0.0 || viewport_height <= 0.0 {
        return 1.0;
    }

    let natural = image::density_corrected_natural_width_and_height(main_thread, img);
    let width_factor = natural.width.to_double() / viewport_width;
    let height_factor = natural.height.to_double() / viewport_height;
    width_factor.max(height_factor) / zoom_level
}

/// Has `img`, the img element of an image document, fit the viewport, or shows it at its natural size, whichever it did
/// not do before a click at the given offset from it.
#[unsafe(no_mangle)]
pub extern "C" fn rust_html_image_toggle_image_document_zoom(img: EntryNode<'_>, offset_x: f64, offset_y: f64) {
    let (mut main_thread, img) = img.enter();
    let main_thread = &mut main_thread;
    let factor = image_document_zoom_factor(main_thread, img);
    if factor <= 1.0 || !hooks::is_fully_active(main_thread, img.document()) {
        return;
    }

    let core = image_core(&img);
    let show_at_natural_size = !core.has(IMAGE_SHOWS_AT_NATURAL_SIZE);
    core.set(IMAGE_SHOWS_AT_NATURAL_SIZE, show_at_natural_size);
    update_image_document_zoom(main_thread, img);

    let viewport = viewport_size(main_thread, img);
    let window = img.document().window().expect("a fully active document has a Window");
    let (x, y) = if show_at_natural_size {
        (
            offset_x * factor - viewport.width.to_double() / 2.0,
            offset_y * factor - viewport.height.to_double() / 2.0,
        )
    } else {
        (0.0, 0.0)
    };
    hooks::scroll_window(main_thread, window, x, y, None, core::ptr::null_mut());
}

fn update_image_document_zoom(main_thread: &mut MainThread<'_>, img: NodeRef) {
    let core = image_core(&img);
    let zoom_level = hooks::prepare_geometry_read(main_thread, img, GeometryRead::DocumentState).zoom_level;
    core.image_document_zoom_level.set(zoom_level);

    // Fit against the viewport at 100% page zoom. Viewport units keep the fit responsive to window resizing.
    let shows_at_natural_size = core.has(IMAGE_SHOWS_AT_NATURAL_SIZE);
    let cursor = if image_document_zoom_factor(main_thread, img) <= 1.0 {
        "auto"
    } else if shows_at_natural_size {
        "zoom-out"
    } else {
        "zoom-in"
    };
    let (max_width, max_height) = if shows_at_natural_size {
        ("none".to_owned(), "none".to_owned())
    } else {
        (format!("{}vw", 100.0 * zoom_level), format!("{}vh", 100.0 * zoom_level))
    };
    for (property, value) in [
        (property_id::CURSOR, cursor),
        (property_id::MAX_WIDTH, &max_width),
        (property_id::MAX_HEIGHT, &max_height),
    ] {
        let value = ak::Utf16String::from_ascii(value.as_bytes());
        hooks::set_inline_style_property(main_thread, img, property, Some(&value));
    }
}

pub(super) fn update_image_document_zoom_if_needed(main_thread: &mut MainThread<'_>, img: NodeRef) {
    if image_core(&img).image_document_zoom_level.get() != 0.0 {
        update_image_document_zoom(main_thread, img);
    }
}

/// Has `img`, the img element of an image document, present `resource`, the HTML::SharedResourceRequest that the response
/// of the navigation fills, instead of fetching the image with the next update of its image data.
///
/// # Safety
///
/// `resource` must be a live shared resource request.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_html_image_set_resource_from_navigation_response(
    img: EntryNode<'_>,
    resource: NonNull<c_void>,
) {
    let (mut main_thread, img) = img.enter();
    image_core(&img).resource_from_navigation_response.set(resource);
    update_image_document_zoom(&mut main_thread, img);
    // SAFETY: The element is live.
    unsafe { web_html_image_element_listen_for_image_document_click(img) };
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_images_did_set_viewport_rect(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter();
    let facts = hooks::prepare_geometry_read(&mut main_thread, document, GeometryRead::DocumentState);
    let size = FfiCssPixelSize {
        width: CssPixels::from_raw(facts.viewport_width),
        height: CssPixels::from_raw(facts.viewport_height),
    };
    for_each_image_element_of(&mut main_thread, document, |main_thread, img| {
        let core = image_core(&img);
        let size_changed = size != core.last_seen_viewport_size.get();
        let zoom_level = core.image_document_zoom_level.get();
        if zoom_level != 0.0 && (size_changed || zoom_level != facts.zoom_level) {
            update_image_document_zoom(main_thread, img);
        }

        if !size_changed {
            return;
        }
        core.last_seen_viewport_size.set(size);
        update_dimension_attribute_source(main_thread, img);
        image::queue_reaction_to_changes_in_the_environment(main_thread, img);
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_html_images_did_evaluate_media_queries(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter();
    for_each_image_element_of(&mut main_thread, document, |main_thread, img| {
        update_dimension_attribute_source(main_thread, img);
        image::queue_reaction_to_changes_in_the_environment(main_thread, img);
    });
}
