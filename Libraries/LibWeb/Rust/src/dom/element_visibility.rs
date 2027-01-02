/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Whether elements are visible, skip their contents or are relevant to the user, as their style and layout have it.

use ak::time::MonotonicTime;
use libcompositing_rust::css_pixels::{CssPixelRect, CssPixels};
use libcompositing_rust::node_slot_id::NodeSlotId;
use smallvec::{SmallVec, smallvec};

use crate::css::css_enums::{content_visibility, visibility};
use crate::css::style::bridge::ElementBoxKind;
use crate::css::style::computed_style_read::update_style_stopping_at_display_none;
use crate::css::style::element_facts::box_kind_for_layout;
use crate::css::style::pipeline::Record;
use crate::css::style::sheet_input::host_if_made;
use crate::css::style::style_update::container_query_style_awaits_layout;
use crate::dom::abstract_element::AbstractElement;
use crate::dom::bindings::main_thread_and_node;
use crate::dom::bindings::{OnMainThread, may_run_script_and_node};
use crate::dom::box_description::dom_node_of_row;
use crate::dom::cssom_view::{
    document_element, first_and_stop_node_of_range, forced_read, host_of, layout_node, next_in_pre_order, page_scales,
    principal_box, viewport_rect,
};
use crate::dom::dispatch;
use crate::dom::document::{
    UpdateLayoutReason, begin_layout_read, request_rendering_update, update_layout, update_layout_if_needed_for_node,
};
use crate::dom::element::as_element;
use crate::dom::element_core::{
    ELEMENT_STATE_CAPTURED_IN_A_VIEW_TRANSITION, ELEMENT_STATE_IS_CLOSE_TO_THE_VIEWPORT,
    ELEMENT_STATE_PROXIMITY_TO_THE_VIEWPORT_IS_DETERMINED,
};
use crate::dom::element_kind_facts::kind_facts;
use crate::dom::entry_node::EntryNode;
use crate::dom::flat_tree::FlatRange;
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::DocumentCell;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::flat_tree_parent;
use crate::dom::rare_extras::{ensure_rare_extras, rare_extras};
use crate::dom::top_layer::{top_layer_element, top_layer_len};
use crate::html::event_loop::task::{TaskSource, queue_an_element_task_with_discard_steps};
use crate::html::focus::focused_area;
use crate::html::navigable_container::container_of_node_navigable;
use crate::html::offset_parent::flat_tree_parent_element;
use crate::layout::node_data::NodeFlag;
use crate::layout::tree_plan::planner::kind_can_have_children;
use crate::layout::{content_image_replaces_element, node_kind_for_element_box_kind};
use crate::painting::client_rects;
use crate::painting::ffi::{document_host_has_boxes_with_auto_content_visibility, render_state_has_paintable_row};
use crate::painting::intersection_observer::intersection_rect;
use crate::painting::paint_read::{GeometryRead as _, PaintRead};
use crate::painting::viewport_mapping::{ViewportMapping, resolved_viewport_mapping_sampled_at};
use crate::render_state::BegunRead;
use crate::selection::core::selection_object_of;
use crate::stage::MainThread;
use crate::stage::MayRunScript;

/// https://drafts.csswg.org/cssom-view/#dictdef-checkvisibilityoptions
#[derive(Clone, Copy, Default)]
pub struct CheckVisibilityOptions {
    pub check_opacity: bool,
    pub check_visibility_css: bool,
    pub content_visibility_auto: bool,
    pub opacity_property: bool,
    pub visibility_property: bool,
}

/// https://drafts.csswg.org/css-contain/#proximity-to-the-viewport
#[derive(Clone, Copy, PartialEq)]
enum ProximityToTheViewport {
    CloseToTheViewport,
    FarAwayFromTheViewport,
    NotDetermined,
}

/// `element` and its ancestors in the flat tree.
fn flat_tree_inclusive_ancestor_elements(element: NodeRef) -> impl Iterator<Item = NodeRef> {
    core::iter::successors(Some(element), |&ancestor| flat_tree_parent_element(ancestor))
}

fn installed_style<'a>(main_thread: &'a MainThread<'_>, element: NodeRef) -> Option<&'a Record> {
    as_element(main_thread, element).installed_style()
}

pub(crate) fn update_style_for_rendering(main_thread: &mut MayRunScript<'_>, element: NodeRef) -> bool {
    if !element.is_connected() {
        return false;
    }
    let has_style = update_style_stopping_at_display_none(main_thread, element);
    // NB: The display that a size container query decides is only known once layout is up to date.
    if container_query_style_awaits_layout(main_thread, AbstractElement::of_element(element)) {
        update_layout(
            main_thread,
            element.document(),
            UpdateLayoutReason::ElementFocusableAreaRendering,
        );
        return update_style_stopping_at_display_none(main_thread, element);
    }
    has_style
}

fn can_generate_boxes_in_flat_tree(main_thread: &mut MayRunScript<'_>, element: NodeRef) -> bool {
    // NB: Use the layout tree builder's rules without forcing layout during focus navigation.
    let mut node = element;
    while let Some(parent) = flat_tree_parent(node) {
        if parent.is_document() {
            // NB: A child navigable can have its own layout even when its container is not being rendered.
            return container_of_node_navigable(parent)
                .is_none_or(|container| is_being_rendered(main_thread, container));
        }
        node = parent;
        let box_kind = box_kind_for_layout(main_thread, parent);
        let Some(style) = installed_style(main_thread, parent) else {
            return false;
        };
        if content_visibility_hidden_skips_contents(parent, style) {
            return false;
        }
        let values = style.computed_values();
        let display = values.display();
        if display.is_contents() {
            continue;
        }
        if display.is_none() || display.is_table_column() {
            return false;
        }
        if values.content_is_single_image()
            && content_image_replaces_element(kind_facts(as_element(main_thread, parent)).adjustment)
        {
            return false;
        }
        if box_kind == ElementBoxKind::FromDisplay {
            continue;
        }
        let Some(kind) = node_kind_for_element_box_kind(box_kind, display, values.appearance()) else {
            return false;
        };
        let flags = if parent.shadow_root().is_some() {
            NodeFlag::ReplacedBoxCanHaveChildren as u32
        } else {
            0
        };
        if !kind_can_have_children(kind, flags) {
            return false;
        }
    }
    false
}

/// https://html.spec.whatwg.org/multipage/rendering.html#being-rendered
pub(crate) fn is_being_rendered(main_thread: &mut MayRunScript<'_>, element: NodeRef) -> bool {
    // An element is being rendered if it has any associated CSS layout boxes, SVG layout boxes, or some equivalent
    // in other styling languages.
    update_style_for_rendering(main_thread, element)
        && installed_style(main_thread, element).is_some_and(|style| {
            let display = style.computed_values().display();
            !display.is_none() && !display.is_contents()
        })
        && can_generate_boxes_in_flat_tree(main_thread, element)
}

/// https://html.spec.whatwg.org/multipage/rendering.html#delegating-its-rendering-to-its-children
pub(crate) fn is_delegating_its_rendering_to_its_children(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
) -> bool {
    // An element is delegating its rendering to its children if it is not being rendered but its children (if any)
    // could be rendered, as a result of CSS 'display: contents', or some equivalent in other styling languages.
    installed_style(main_thread, element).is_some_and(|style| style.computed_values().display().is_contents())
        && can_generate_boxes_in_flat_tree(main_thread, element)
}

/// https://drafts.csswg.org/cssom-view/#dom-element-checkvisibility
fn check_visibility_steps(
    main_thread: &mut MayRunScript<'_>,
    element: NodeRef,
    options: CheckVisibilityOptions,
) -> bool {
    // NOTE: Ensure that layout is up-to-date before looking at metrics.
    update_layout_if_needed_for_node(main_thread, element, UpdateLayoutReason::ElementCheckVisibility);
    let main_thread = &*main_thread;

    // 1. If this does not have an associated box, return false.
    let has_box = host_of(main_thread, element).is_some_and(|host| {
        // NB: An element in skipped contents has a box, though one that is not laid out.
        layout_node(main_thread, host, element).is_some_and(|slot| {
            render_state_has_paintable_row(host, slot)
                || crate::layout::is_in_skipped_contents(host, host.begun_read_of_script_call(forced_read()), slot)
        })
    });
    if !has_box {
        return false;
    }

    // 2. If an ancestor of this in the flat tree has content-visibility: hidden, return false.
    let has_content_visibility = |ancestor: NodeRef, value: u8| {
        installed_style(main_thread, ancestor)
            .is_some_and(|style| style.computed_values().content_visibility() == value)
    };
    if flat_tree_inclusive_ancestor_elements(element)
        .skip(1)
        .any(|ancestor| has_content_visibility(ancestor, content_visibility::HIDDEN))
    {
        return false;
    }

    // 3. If either the opacityProperty or the checkOpacity dictionary members of options are true, and this, or an
    //    ancestor of this in the flat tree, has a computed opacity value of 0, return false.
    if (options.opacity_property || options.check_opacity)
        && flat_tree_inclusive_ancestor_elements(element).any(|ancestor| {
            installed_style(main_thread, ancestor).is_some_and(|style| style.computed_values().effects().opacity == 0.0)
        })
    {
        return false;
    }

    // 4. If either the visibilityProperty or the checkVisibilityCSS dictionary members of options are true, and this
    //    is invisible, return false.
    if (options.visibility_property || options.check_visibility_css)
        && installed_style(main_thread, element)
            .is_some_and(|style| style.computed_values().visibility() != visibility::VISIBLE)
    {
        return false;
    }

    // 5. If the contentVisibilityAuto dictionary member of options is true and an ancestor of this in the flat tree
    //    skips its contents due to content-visibility: auto, return false.
    // NB: The boxes of an ancestor with content-visibility: hidden were ruled out above, so any that skips its contents
    //     has content-visibility: auto.
    if options.content_visibility_auto
        && host_of(main_thread, element).is_some_and(|host| {
            layout_node(main_thread, host, element).is_some_and(|slot| {
                crate::layout::is_in_skipped_contents(host, host.begun_read_of_script_call(forced_read()), slot)
            })
        })
    {
        return false;
    }

    // 6. Return true.
    true
}

/// https://drafts.csswg.org/cssom-view/#dom-element-checkvisibility
pub fn check_visibility(cx: impl OnMainThread, element: &NodeCell, options: CheckVisibilityOptions) -> bool {
    let (mut main_thread, element) = may_run_script_and_node(cx, element);
    check_visibility_steps(&mut main_thread, element, options)
}

/// See [`check_visibility`], with the default options, for C++.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_check_visibility(element: EntryNode<'_>) -> bool {
    let (mut main_thread, element) = element.enter_to_run_script();
    check_visibility_steps(&mut main_thread, element, CheckVisibilityOptions::default())
}

fn proximity_to_the_viewport(element: NodeRef) -> ProximityToTheViewport {
    let has_flag = |flag| element.element_core().is_some_and(|core| core.has_state_flag(flag));
    if !has_flag(ELEMENT_STATE_PROXIMITY_TO_THE_VIEWPORT_IS_DETERMINED) {
        ProximityToTheViewport::NotDetermined
    } else if has_flag(ELEMENT_STATE_IS_CLOSE_TO_THE_VIEWPORT) {
        ProximityToTheViewport::CloseToTheViewport
    } else {
        ProximityToTheViewport::FarAwayFromTheViewport
    }
}

fn set_proximity_to_the_viewport(element: NodeRef, proximity: ProximityToTheViewport) {
    if let Some(core) = element.element_core() {
        core.set_state_flag(
            ELEMENT_STATE_PROXIMITY_TO_THE_VIEWPORT_IS_DETERMINED,
            proximity != ProximityToTheViewport::NotDetermined,
        );
        core.set_state_flag(
            ELEMENT_STATE_IS_CLOSE_TO_THE_VIEWPORT,
            proximity == ProximityToTheViewport::CloseToTheViewport,
        );
    }
}

/// Determines the proximity to the viewport of `element`, whose box is `slot`.
/// https://drafts.csswg.org/css-contain/#proximity-to-the-viewport
fn determine_proximity_to_the_viewport(
    element: NodeRef,
    rows: &impl PaintRead,
    slot: NodeSlotId,
    viewport_size: CssPixelRect,
    viewport_mapping: &ViewportMapping<'_>,
) {
    // An element that has content-visibility: auto is in one of three states when it comes to its proximity to the viewport:

    // - The element is close to the viewport: In this state, the element is considered "on-screen": its paint
    //   containment box's overflow clip edge intersects with the viewport, or a user-agent defined margin around the
    //   viewport.
    // NOTE: This margin is meant to allow the user agent to begin preparing for an element to be in the
    // viewport soon. A margin of 50% is suggested as a reasonable default.
    // NB: Scroll containers get the margin too, so that an element is ready before it is scrolled into view in one.
    let with_margin =
        |rect: CssPixelRect| rect.inflated(rect.height / 2, rect.width / 2, rect.height / 2, rect.width / 2);
    // FIXME: We don't have paint containment or the overflow clip edge yet, so this is just using the bounding box for now.
    // NB: As with an intersection observer, an empty box that touches the viewport is close to it.
    let is_close = intersection_rect(
        rows,
        slot,
        client_rects::bounding_client_rect(rows, principal_box(rows, slot), viewport_mapping),
        NodeSlotId::INVALID,
        with_margin(viewport_size),
        viewport_mapping,
        with_margin,
    )
    .is_some();
    if is_close {
        set_proximity_to_the_viewport(element, ProximityToTheViewport::CloseToTheViewport);
        return;
    }

    // FIXME: If a filter (see [FILTER-EFFECTS-1]) with non local effects includes the element as part of its input, the user
    //        agent should also treat the element as relevant to the user when the filter's output can affect the rendering
    //        within the viewport (or within the user-agent defined margin around the viewport), even if the element itself is
    //        still off-screen.

    // - The element is far away from the viewport: In this state, the element's proximity to the viewport has been
    //   computed and is not close to the viewport.
    set_proximity_to_the_viewport(element, ProximityToTheViewport::FarAwayFromTheViewport);

    // - The element's proximity to the viewport is not determined: In this state, the computation to determine the
    //   element's proximity to the viewport has not been done since the last time the element was connected.
    // NOTE: This function is what does the computation to determine the element's proximity to the viewport, so this is not the case.
}

/// The elements that are relevant to the user because of what is in them, wherever they are.
#[derive(Default)]
struct ElementsWithRelevantContents {
    elements: crate::fast_hash::FastSet<NodeRef>,
    /// The nodes that the selection touches.
    selected: SmallVec<[NodeRef; 2]>,
}

impl ElementsWithRelevantContents {
    /// https://drafts.csswg.org/css-contain/#relevant-to-the-user
    fn of(main_thread: &MainThread<'_>, document: NodeRef) -> Self {
        let mut elements = Self::default();

        // Either the element or its contents are focused, as described in the focus section of the HTML spec.
        if let Some(focused_area) = focused_area(document) {
            elements.insert_around(focused_area);
        }

        // Either the element or its contents are selected, where selection is described in the selection API.
        if let Some((start, end)) =
            selection_object_of(document).and_then(|selection| selection.composed_points(main_thread))
        {
            let selected = nodes_touched_by_selection(main_thread, start, end);
            selected.iter().for_each(|&node| elements.insert_around(node));
            elements.selected = selected;
        }

        // Either the element or its contents are placed in the top layer.
        for index in 0..top_layer_len(document) {
            elements.insert_around(top_layer_element(document, index));
        }

        // The element has a flat tree descendant that is captured in a view transition.
        // FIXME: inclusive_descendants() doesn't walk the shadow trees of the document.
        if document.document_core().cell(DocumentCell::ViewTransitions).is_some() {
            for node in document.inclusive_descendants() {
                if node
                    .element_core()
                    .is_some_and(|core| core.has_state_flag(ELEMENT_STATE_CAPTURED_IN_A_VIEW_TRANSITION))
                    && let Some(parent) = flat_tree_parent_element(node)
                {
                    elements.insert_around(parent);
                }
            }
        }
        elements
    }

    /// Adds `node`, if it is an element, and its flat tree ancestors.
    fn insert_around(&mut self, node: NodeRef) {
        let start = if node.is_element() {
            Some(node)
        } else {
            flat_tree_parent_element(node)
        };
        for element in start.into_iter().flat_map(flat_tree_inclusive_ancestor_elements) {
            if !self.elements.insert(element) {
                break;
            }
        }
    }
}

/// https://drafts.csswg.org/css-contain/#relevant-to-the-user
fn is_relevant_to_the_user(with_relevant_contents: &ElementsWithRelevantContents, element: NodeRef) -> bool {
    // An element is relevant to the user if any of the following conditions are true:
    // The element is close to the viewport, or what is in it makes it relevant.
    proximity_to_the_viewport(element) == ProximityToTheViewport::CloseToTheViewport
        || with_relevant_contents.elements.contains(&element)
}

/// https://drafts.csswg.org/css-contain-2/#skips-its-contents
pub fn skips_its_contents(cx: impl OnMainThread, element: &NodeCell) -> bool {
    let (main_thread, element) = main_thread_and_node(cx, element);

    // https://drafts.csswg.org/css-contain-2/#valdef-content-visibility-hidden
    // The element skips its contents.
    let content_visibility = installed_style(&main_thread, element)
        .expect("an element that is asked whether it skips its contents has a style")
        .computed_values()
        .content_visibility();
    if content_visibility == content_visibility::HIDDEN {
        return true;
    }

    // https://drafts.csswg.org/css-contain-2/#valdef-content-visibility-auto
    // If the element is not relevant to the user, it also skips its contents.
    // OPTIMIZATION: What makes an element relevant for its contents takes a walk of the document to find, which one
    //               that is close to the viewport does not need.
    content_visibility == content_visibility::AUTO
        && proximity_to_the_viewport(element) != ProximityToTheViewport::CloseToTheViewport
        && !is_relevant_to_the_user(
            &ElementsWithRelevantContents::of(&main_thread, element.document()),
            element,
        )
}

/// https://drafts.csswg.org/css-contain-2/#relevant-to-the-user
/// Determines anew whether the elements with content-visibility: auto among `nodes` and their flat tree ancestors are
/// relevant to the user, as focus or the selection just moved to or from them, so that a script that reads their layout
/// next finds them skipping their contents or not as they now should. Their proximity to the viewport stays as the last
/// rendering update determined it. Elements that were relevant only for what was in them, and no longer are, need not be
/// among those: focus or the selection may have left them as nodes were removed from them.
pub(crate) fn update_relevance_to_the_user_around(
    main_thread: &MainThread<'_>,
    document: NodeRef,
    nodes: impl IntoIterator<Item = NodeRef>,
) {
    update_relevance_to_the_user(main_thread, document, nodes, false);
}

/// Does [`update_relevance_to_the_user_around`] for what the selection of `document` selects, and for what it selected
/// between `old_points` before a change of its range.
pub(crate) fn update_relevance_to_the_user_of_selection(
    main_thread: &MainThread<'_>,
    document: NodeRef,
    old_points: Option<((NodeRef, u32), (NodeRef, u32))>,
) {
    let old_nodes = old_points
        .into_iter()
        .flat_map(|(start, end)| nodes_touched_by_selection(main_thread, start, end));
    update_relevance_to_the_user(main_thread, document, old_nodes, true);
}

/// Does [`update_relevance_to_the_user_around`], also for the nodes that the selection touches if `with_selected`.
fn update_relevance_to_the_user(
    main_thread: &MainThread<'_>,
    document: NodeRef,
    nodes: impl IntoIterator<Item = NodeRef>,
    with_selected: bool,
) {
    let Some(host) = host_if_made(document) else {
        return;
    };
    if host
        .known_arena_facts()
        .is_some_and(|facts| !facts.may_have_auto_content_visibility)
    {
        return;
    }
    let with_relevant_contents = ElementsWithRelevantContents::of(main_thread, document);
    let mut met = crate::fast_hash::FastSet::default();
    let mut relevant_for_contents = host.elements_relevant_for_their_contents().take();
    // NB: These come first, as a removed element's StyleNodeID may by now be that of one of the elements below.
    let mut relevance = Vec::new();
    if !relevant_for_contents.is_empty() {
        let still_relevant: crate::fast_hash::FastSet<_> = with_relevant_contents
            .elements
            .iter()
            .filter_map(|element| element.style_node_id())
            .collect();
        relevant_for_contents.retain(|style_node| {
            let is_relevant = still_relevant.contains(style_node);
            if !is_relevant {
                relevance.push((*style_node, false));
            }
            is_relevant
        });
    }
    let selected: &[NodeRef] = match with_selected {
        true => &with_relevant_contents.selected,
        false => &[],
    };
    for node in nodes.into_iter().chain(selected.iter().copied()) {
        let start = if node.is_element() {
            Some(node)
        } else {
            flat_tree_parent_element(node)
        };
        for element in start.into_iter().flat_map(flat_tree_inclusive_ancestor_elements) {
            if !met.insert(element) {
                break;
            }
            let has_auto_content_visibility = installed_style(main_thread, element)
                .is_some_and(|style| style.computed_values().content_visibility() == content_visibility::AUTO);
            if let (true, Some(style_node)) = (has_auto_content_visibility, element.style_node_id()) {
                let is_relevant = is_relevant_to_the_user(&with_relevant_contents, element);
                relevance.push((style_node, is_relevant));
                if is_relevant
                    && proximity_to_the_viewport(element) != ProximityToTheViewport::CloseToTheViewport
                    && !relevant_for_contents.contains(&style_node)
                {
                    relevant_for_contents.push(style_node);
                }
            }
        }
    }
    host.elements_relevant_for_their_contents()
        .replace(relevant_for_contents);
    if !relevance.is_empty() {
        crate::layout::layout_changes::set_elements_relevant_to_the_user(host, relevance);
    }
}

/// The nodes a selection from `start` to `end` touches in the flat tree: its boundary point nodes and the nodes it
/// includes.
fn nodes_touched_by_selection(
    main_thread: &MainThread<'_>,
    start: (NodeRef, u32),
    end: (NodeRef, u32),
) -> SmallVec<[NodeRef; 2]> {
    let mut nodes = smallvec![start.0, end.0];
    // OPTIMIZATION: A selection in one node without children, such as a text node, includes no nodes, so its place in
    //               the flat tree is not needed.
    let is_in_one_leaf = start.0 == end.0 && start.0.first_child().is_none();
    if !is_in_one_leaf && let Some(range) = FlatRange::between(main_thread, start, end) {
        nodes.extend_from_slice(&range.nodes());
    }
    nodes
}

/// The nodes a range from `start` to `end` touches: its boundary point nodes and the nodes it includes.
pub(crate) fn nodes_touched_by_range(start: (NodeRef, u32), end: (NodeRef, u32)) -> impl Iterator<Item = NodeRef> {
    let (first_node, stop_node) = first_and_stop_node_of_range(start, end);
    core::iter::successors(first_node, |&node| next_in_pre_order(node))
        .take_while(move |&node| Some(node) != stop_node)
        .chain([start.0, end.0])
}

/// https://drafts.csswg.org/css-view-transitions-1/#captured-in-a-view-transition
pub fn set_captured_in_a_view_transition(cx: impl OnMainThread, element: &NodeCell, value: bool) {
    let (mut main_thread, element) = main_thread_and_node(cx, element);
    if let Some(core) = element.element_core() {
        core.set_state_flag(ELEMENT_STATE_CAPTURED_IN_A_VIEW_TRANSITION, value);
        // NB: The page paints and hit tests the element depending on it.
        crate::dom::layout_invalidation::publish_dom_paint_facts(&mut main_thread, element);
    }
}

/// Determines the proximity to the viewport of the elements of `document` with an 'auto' used value of
/// 'content-visibility', and answers hadInitialVisibleContentVisibilityDetermination, or whether an element started to
/// show its contents where the rendering update `lays_out_shown_contents`.
/// https://html.spec.whatwg.org/multipage/webappapis.html#update-the-rendering
pub(crate) fn determine_content_visibility(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    read: &BegunRead,
    lays_out_shown_contents: &mut bool,
) -> bool {
    // 2. Let hadInitialVisibleContentVisibilityDetermination be false.
    let mut had_initial_visible_content_visibility_determination = false;

    // 3. For each element element with 'auto' used value of 'content-visibility':
    let Some(host) = document.document_core().style_engine_host() else {
        return false;
    };
    if document_element(document).is_none() {
        return false;
    }
    let boxes: Vec<NodeSlotId> = host.host_tables().boxes_with_auto_content_visibility.borrow().clone();
    if boxes.is_empty() {
        return false;
    }
    let with_relevant_contents = ElementsWithRelevantContents::of(main_thread, document);
    let mut starts_showing_contents = false;
    let mut relevance = Vec::with_capacity(boxes.len());
    let mut relevant_for_contents = Vec::new();
    let viewport = viewport_rect(document);
    let viewport_size = CssPixelRect::new(
        CssPixels::default(),
        CssPixels::default(),
        viewport.width,
        viewport.height,
    );
    // NB: The compositor may have moved the boxes since the main thread last sampled its animations.
    let viewport_mapping = resolved_viewport_mapping_sampled_at(
        main_thread,
        host,
        read,
        Some(MonotonicTime::now().nanoseconds()),
        page_scales(document).device_pixels_per_css_pixel as f32,
    );
    for slot in boxes {
        // NB: A box in the contents another box skips is not laid out, so it waits for that box to show them.
        if !host.read_rows(read, false, |rows| rows.paintable_row_is_populated(slot)) {
            continue;
        }
        let Some(element) =
            dom_node_of_row(main_thread, document, &host.fresh_rows(read), slot).filter(|node| node.is_element())
        else {
            continue;
        };

        // 1. Let checkForInitialDetermination be true if element's proximity to the viewport is not determined and it is not relevant to the user. Otherwise, let checkForInitialDetermination be false.
        let check_for_initial_determination = proximity_to_the_viewport(element)
            == ProximityToTheViewport::NotDetermined
            && !is_relevant_to_the_user(&with_relevant_contents, element);

        // 2. Determine proximity to the viewport for element.
        host.read_rows(read, false, |rows| {
            determine_proximity_to_the_viewport(element, rows, slot, viewport_size, &viewport_mapping.mapping());
        });

        // 3. If checkForInitialDetermination is true and element is now relevant to the user, then set hadInitialVisibleContentVisibilityDetermination to true.
        let is_relevant = is_relevant_to_the_user(&with_relevant_contents, element);
        if check_for_initial_determination && is_relevant {
            had_initial_visible_content_visibility_determination = true;
        }

        if let Some(style_node) = element.style_node_id() {
            relevance.push((style_node, is_relevant));
            if is_relevant && proximity_to_the_viewport(element) != ProximityToTheViewport::CloseToTheViewport {
                relevant_for_contents.push(style_node);
            }
        }
        starts_showing_contents |= is_relevant
            && host.read_rows(read, false, |rows| {
                rows.node(slot).is_some_and(|row| row.skips_contents)
            });

        // NB: The element skips its contents exactly where it is not relevant to the user.
        queue_content_visibility_auto_state_change_event_if_needed(main_thread, element, !is_relevant);
    }
    crate::layout::layout_changes::set_elements_relevant_to_the_user(host, relevance);
    host.elements_relevant_for_their_contents()
        .replace(relevant_for_contents);
    // AD-HOC: Contents that show for another reason than an initial determination are laid out in the same rendering
    //         update too, so that they do not miss from the frame that scrolled to them. What that layout moves into view
    //         waits for the next one, as laying out what shows could go on moving things.
    if starts_showing_contents && !had_initial_visible_content_visibility_determination {
        if core::mem::replace(lays_out_shown_contents, false) {
            return true;
        }
        request_rendering_update(document);
    }
    had_initial_visible_content_visibility_determination
}

/// Determines the above for a screenshot of `document`, which can be captured before its first rendering update. As in
/// the rendering update, laying out the contents of a newly visible box can give another box inside it its first chance
/// to show its contents.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_determine_content_visibility_for_screenshot(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter_to_run_script();
    let mut lays_out_shown_contents = true;
    while host_if_made(document).is_some_and(|host| document_host_has_boxes_with_auto_content_visibility(host)) {
        let (_, read) = begin_layout_read(document);
        let needs_another_pass =
            determine_content_visibility(&mut main_thread, document, read, &mut lays_out_shown_contents);
        update_layout(&mut main_thread, document, UpdateLayoutReason::ProcessScreenshot);
        if !needs_another_pass {
            break;
        }
    }
}

/// Has the next layout of `document`, whose layout is up to date, lay out the contents of every element with
/// content-visibility: auto, for a screenshot of more than the viewport, or for an SVG image. The next rendering update of
/// a document that has any determines which are relevant to the user again.
pub(super) fn show_contents_of_auto_content_visibility(main_thread: &mut MainThread<'_>, document: NodeRef) {
    let Some(host) = document.document_core().style_engine_host() else {
        return;
    };
    let boxes: Vec<NodeSlotId> = host.host_tables().boxes_with_auto_content_visibility.borrow().clone();
    if boxes.is_empty() {
        return;
    }
    let read = host.begun_read_of_script_call(forced_read());
    let relevance = boxes
        .into_iter()
        .filter_map(|slot| dom_node_of_row(main_thread, document, &host.fresh_rows(read), slot)?.style_node_id())
        .map(|style_node| (style_node, true))
        .collect();
    crate::layout::layout_changes::set_elements_relevant_to_the_user(host, relevance);
    if !document.document_core().is_decoded_svg() {
        request_rendering_update(document);
    }
}

/// See [`show_contents_of_auto_content_visibility`], for C++.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_show_contents_of_auto_content_visibility(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter();
    show_contents_of_auto_content_visibility(&mut main_thread, document);
}

/// Has the next layout of the document of `node` lay out the contents of the elements with content-visibility: auto that
/// `node` is in, and answers whether any of them was far away from the viewport. The next rendering update determines
/// whether they are relevant to the user again. Style must be up to date.
pub(crate) fn show_auto_content_visibility_around(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    let document = node.document();
    let Some(host) = host_if_made(document) else {
        return false;
    };
    if host
        .known_arena_facts()
        .is_some_and(|facts| !facts.may_have_auto_content_visibility)
    {
        return false;
    }
    let relevance: Vec<_> = flat_tree_parent_element(node)
        .into_iter()
        .flat_map(flat_tree_inclusive_ancestor_elements)
        .filter(|&element| {
            proximity_to_the_viewport(element) != ProximityToTheViewport::CloseToTheViewport
                && installed_style(main_thread, element)
                    .is_some_and(|style| style.computed_values().content_visibility() == content_visibility::AUTO)
        })
        .filter_map(|element| Some((element.style_node_id()?, true)))
        .collect();
    if relevance.is_empty() {
        return false;
    }
    crate::layout::layout_changes::set_elements_relevant_to_the_user(host, relevance);
    request_rendering_update(document);
    true
}

/// Whether a contentvisibilityautostatechange event was fired at the element, of its CONTENT_VISIBILITY_AUTO_* flags.
/// A task that finds the element disconnected clears them, so that the next event tells its state either way.
const CONTENT_VISIBILITY_AUTO_NOTIFIED: u8 = 1 << 0;
/// The skipped attribute of the last contentvisibilityautostatechange event that was fired at the element.
const CONTENT_VISIBILITY_AUTO_NOTIFIED_SKIPPED: u8 = 1 << 1;
/// Whether a task that fires a contentvisibilityautostatechange event at the element is queued.
const CONTENT_VISIBILITY_AUTO_TASK_QUEUED: u8 = 1 << 2;

fn content_visibility_auto_state(element: NodeRef) -> u8 {
    rare_extras(element)
        .and_then(|extras| extras.rarer())
        .map_or(0, |rarer| rarer.content_visibility_auto_state.get())
}

fn set_content_visibility_auto_state(main_thread: &mut MainThread<'_>, element: NodeRef, state: u8) {
    // NB: An element without extras has no flags.
    if state == content_visibility_auto_state(element) {
        return;
    }
    ensure_rare_extras(main_thread, element)
        .ensure_rarer()
        .content_visibility_auto_state
        .set(state);
}

/// Answers whether a contentvisibilityautostatechange event whose skipped attribute is `skipped` would tell something
/// new, given the CONTENT_VISIBILITY_AUTO_* flags `state` of its target.
fn content_visibility_auto_state_changed(state: u8, skipped: bool) -> bool {
    state & CONTENT_VISIBILITY_AUTO_NOTIFIED == 0 || (state & CONTENT_VISIBILITY_AUTO_NOTIFIED_SKIPPED != 0) != skipped
}

/// Queues a task that fires a contentvisibilityautostatechange event at `element`, which has content-visibility: auto,
/// if it starts or stops skipping its contents, as `skips_its_contents` says, or was not told yet whether it does.
/// https://drafts.csswg.org/css-contain-2/#content-visibility-auto-state-change
fn queue_content_visibility_auto_state_change_event_if_needed(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    skips_its_contents: bool,
) {
    // NB: A queued task tells the state the element is in as it runs.
    let state = content_visibility_auto_state(element);
    if state & CONTENT_VISIBILITY_AUTO_TASK_QUEUED != 0
        || !content_visibility_auto_state_changed(state, skips_its_contents)
    {
        return;
    }
    set_content_visibility_auto_state(main_thread, element, state | CONTENT_VISIBILITY_AUTO_TASK_QUEUED);

    // This event is dispatched by posting a task at the time when the state change occurs.
    queue_an_element_task_with_discard_steps(
        main_thread,
        element,
        TaskSource::DOMManipulation,
        |main_thread, element| {
            let state = content_visibility_auto_state(element) & !CONTENT_VISIBILITY_AUTO_TASK_QUEUED;

            // NB: A disconnected element gets no event.
            if !element.is_connected() {
                set_content_visibility_auto_state(main_thread, element, 0);
                return;
            }

            // NB: Script may have changed whether the element is relevant to the user, by focusing it for example,
            //     since its proximity to the viewport was determined.
            let with_relevant_contents = ElementsWithRelevantContents::of(main_thread, element.document());
            let skips_its_contents = !is_relevant_to_the_user(&with_relevant_contents, element);
            if !content_visibility_auto_state_changed(state, skips_its_contents) {
                set_content_visibility_auto_state(main_thread, element, state);
                return;
            }
            let mut state = CONTENT_VISIBILITY_AUTO_NOTIFIED;
            if skips_its_contents {
                state |= CONTENT_VISIBILITY_AUTO_NOTIFIED_SKIPPED;
            }
            set_content_visibility_auto_state(main_thread, element, state);
            dispatch::fire_content_visibility_auto_state_change_event(main_thread, element, skips_its_contents);
        },
        // NB: The next determination queues a task anew, as it does for one that ran.
        |main_thread, element| {
            let state = content_visibility_auto_state(element) & !CONTENT_VISIBILITY_AUTO_TASK_QUEUED;
            set_content_visibility_auto_state(main_thread, element, state);
        },
    );
}

// https://drafts.csswg.org/css-contain-2/#content-visibility
// content-visibility applies to elements for which size containment can apply, so a content-visibility: hidden element
// skips its contents only if it has a principal box that is not an internal table or ruby box (except a table cell),
// and not a non-atomic inline-level box.
// https://drafts.csswg.org/css-contain-2/#containment-size
fn content_visibility_hidden_skips_contents(element: NodeRef, style: &Record) -> bool {
    let style = style.computed_values();
    if style.content_visibility() != content_visibility::HIDDEN {
        return false;
    }

    let display = style.display();
    if display.is_none() || display.is_contents() {
        return false;
    }
    if display.is_internal() && !display.is_table_cell() {
        return false;
    }
    // NB: An inline fieldset behaves as an inline-block, and an <svg> element is an atomic inline-level box, as layout has
    //     it too, see LayoutNodeArena::element_box_skips_contents().
    if display.is_inline_outside() && display.is_flow_inside() {
        return element.class_id() == NodeClassId::HTMLFieldSetElement
            || element.class_id() == NodeClassId::SVGSVGElement;
    }
    true
}

/// Whether `element` skips its contents because it has content-visibility: hidden. Style must be up to date.
/// https://drafts.csswg.org/css-contain-2/#skips-its-contents
pub(crate) fn skips_contents_for_content_visibility_hidden(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    installed_style(main_thread, element).is_some_and(|style| content_visibility_hidden_skips_contents(element, style))
}

/// Whether `element` is in the skipped contents of a content-visibility: hidden ancestor. Style must be up to date.
/// https://drafts.csswg.org/css-contain-2/#skips-its-contents
pub(crate) fn is_in_content_visibility_hidden_skipped_contents(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    flat_tree_inclusive_ancestor_elements(element)
        .skip(1)
        .any(|ancestor| skips_contents_for_content_visibility_hidden(main_thread, ancestor))
}

/// Whether any of `elements` has a box that skips its contents, as last laid out. One with content-visibility: auto that
/// was not yet determined to be close to the viewport or not does not count: a rendering update may show its contents.
fn any_skips_contents(main_thread: &MainThread<'_>, element: NodeRef, elements: impl Iterator<Item = NodeRef>) -> bool {
    let Some(host) = host_of(main_thread, element) else {
        return false;
    };
    // OPTIMIZATION: Each rendering update asks this of every running CSS animation.
    if host.known_arena_facts().is_some_and(|facts| !facts.may_skip_contents) {
        return false;
    }
    let rows: Vec<NodeSlotId> = elements
        .filter(|&element| {
            proximity_to_the_viewport(element) != ProximityToTheViewport::NotDetermined
                || skips_contents_for_content_visibility_hidden(main_thread, element)
        })
        .filter_map(|element| layout_node(main_thread, host, element))
        .collect();
    !rows.is_empty()
        && host.read_rows(forced_read(), false, |read| {
            rows.iter()
                .any(|&row| read.node(row).is_some_and(|row| row.skips_contents))
        })
}

/// Whether `element` is in contents that an element around it skips. See [`any_skips_contents`].
pub(crate) fn is_in_skipped_contents(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    any_skips_contents(
        main_thread,
        element,
        flat_tree_inclusive_ancestor_elements(element).skip(1),
    )
}

/// Whether `element` skips its contents. See [`any_skips_contents`].
pub(crate) fn skips_contents(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    any_skips_contents(main_thread, element, std::iter::once(element))
}
