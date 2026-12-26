/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Whether elements are visible, skip their contents or are relevant to the user, as their style and layout have it.

use libcompositing_rust::css_pixels::CssPixelRect;
use libcompositing_rust::node_slot_id::NodeSlotId;

use crate::css::css_enums::{content_visibility, visibility};
use crate::css::style::bridge::ElementBoxKind;
use crate::css::style::computed_style_read::{
    container_query_style_awaits_layout, update_style_stopping_at_display_none,
};
use crate::css::style::element_facts::box_kind_for_layout;
use crate::css::style::pipeline::Record;
use crate::dom::bindings::{OnMainThread, main_thread_and_node};
use crate::dom::box_description::dom_node_of_row;
use crate::dom::cssom_view::{document_element, host_of, layout_node, viewport_rect};
use crate::dom::dispatch;
use crate::dom::document::{UpdateLayoutReason, update_layout, update_layout_if_needed_for_node};
use crate::dom::element::as_element;
use crate::dom::element_core::{
    ELEMENT_STATE_CAPTURED_IN_A_VIEW_TRANSITION, ELEMENT_STATE_IS_CLOSE_TO_THE_VIEWPORT,
    ELEMENT_STATE_PROXIMITY_TO_THE_VIEWPORT_IS_DETERMINED,
};
use crate::dom::entry_node::EntryNode;
use crate::dom::hooks::{self, FocusStep};
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::dom::queries::flat_tree_parent;
use crate::dom::rare_extras::{ensure_rare_extras, rare_extras};
use crate::dom::top_layer::is_in_top_layer;
use crate::html::event_loop::task::{TaskSource, queue_an_element_task_with_discard_steps};
use crate::html::focus::focused_area;
use crate::html::offset_parent::flat_tree_parent_element;
use crate::layout::node_data::NodeFlag;
use crate::layout::node_kind_for_element_box_kind;
use crate::layout::tree_plan::planner::kind_can_have_children;
use crate::painting::ffi::render_state_has_paintable_row;
use crate::painting::paintable_geometry::page_rect_or_default;
use crate::render_state::BegunRead;
use crate::selection::core::selection_object_of;
use crate::stage::MainThread;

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

pub(crate) fn update_style_for_rendering(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    if !element.is_connected() {
        return false;
    }
    let has_style = update_style_stopping_at_display_none(main_thread, element);
    // NB: The display that a size container query decides is only known once layout is up to date.
    if container_query_style_awaits_layout(main_thread, element) {
        update_layout(
            main_thread,
            element.document(),
            UpdateLayoutReason::ElementFocusableAreaRendering,
        );
        return update_style_stopping_at_display_none(main_thread, element);
    }
    has_style
}

fn can_generate_boxes_in_flat_tree(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    // NB: Use the layout tree builder's rules without forcing layout during focus navigation.
    let mut node = element;
    while let Some(parent) = flat_tree_parent(node) {
        if parent.is_document() {
            // NB: A child navigable can have its own layout even when its container is not being rendered.
            let (_, container) = hooks::focus_step(main_thread, parent, FocusStep::ParentNavigableContainer);
            return container.is_none_or(|container| is_being_rendered(main_thread, container));
        }
        node = parent;
        let box_kind = box_kind_for_layout(main_thread, parent);
        let Some(style) = installed_style(main_thread, parent) else {
            return false;
        };
        if content_visibility_hidden_skips_contents(style) {
            return false;
        }
        let values = style.computed_values();
        let display = values.display();
        if display.is_contents() {
            continue;
        }
        if display.is_none() || display.is_table_column() || values.content_is_single_image() {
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
pub(crate) fn is_being_rendered(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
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
pub(crate) fn is_delegating_its_rendering_to_its_children(main_thread: &mut MainThread<'_>, element: NodeRef) -> bool {
    // An element is delegating its rendering to its children if it is not being rendered but its children (if any)
    // could be rendered, as a result of CSS 'display: contents', or some equivalent in other styling languages.
    installed_style(main_thread, element).is_some_and(|style| style.computed_values().display().is_contents())
        && can_generate_boxes_in_flat_tree(main_thread, element)
}

/// https://drafts.csswg.org/cssom-view/#dom-element-checkvisibility
fn check_visibility_steps(main_thread: &mut MainThread<'_>, element: NodeRef, options: CheckVisibilityOptions) -> bool {
    // NOTE: Ensure that layout is up-to-date before looking at metrics.
    update_layout_if_needed_for_node(main_thread, element, UpdateLayoutReason::ElementCheckVisibility);
    let main_thread = &*main_thread;

    // 1. If this does not have an associated box, return false.
    let has_box = host_of(main_thread, element).is_some_and(|host| {
        layout_node(main_thread, host, element).is_some_and(|slot| render_state_has_paintable_row(host, slot))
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
    // FIXME: Currently we do not skip any content if content-visibility is auto: https://drafts.csswg.org/css-contain-2/#proximity-to-the-viewport
    let skipped_contents_due_to_content_visibility_auto = false;
    if options.content_visibility_auto
        && skipped_contents_due_to_content_visibility_auto
        && flat_tree_inclusive_ancestor_elements(element)
            .skip(1)
            .any(|ancestor| has_content_visibility(ancestor, content_visibility::AUTO))
    {
        return false;
    }

    // 6. Return true.
    true
}

/// https://drafts.csswg.org/cssom-view/#dom-element-checkvisibility
pub fn check_visibility(cx: impl OnMainThread, element: &NodeCell, options: CheckVisibilityOptions) -> bool {
    let (mut main_thread, element) = main_thread_and_node(cx, element);
    check_visibility_steps(&mut main_thread, element, options)
}

/// See [`check_visibility`], with the default options, for C++.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_check_visibility(element: EntryNode<'_>) -> bool {
    let (mut main_thread, element) = element.enter();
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

/// Determines the proximity to the viewport of `element`, whose box has the rect `absolute_rect`.
/// https://drafts.csswg.org/css-contain/#proximity-to-the-viewport
fn determine_proximity_to_the_viewport(element: NodeRef, absolute_rect: CssPixelRect) {
    // An element that has content-visibility: auto is in one of three states when it comes to its proximity to the viewport:

    // - The element is close to the viewport: In this state, the element is considered "on-screen": its paint
    //   containment box's overflow clip edge intersects with the viewport, or a user-agent defined margin around the
    //   viewport.
    let viewport = viewport_rect(element.document());
    // NOTE: This margin is meant to allow the user agent to begin preparing for an element to be in the
    // viewport soon. A margin of 50% is suggested as a reasonable default.
    let viewport_with_margin = CssPixelRect::new(
        viewport.x - viewport.width / 2,
        viewport.y - viewport.height / 2,
        viewport.width + viewport.width,
        viewport.height + viewport.height,
    );
    // FIXME: We don't have paint containment or the overflow clip edge yet, so this is just using the absolute rect for now.
    // NB: As with an intersection observer, an empty box that touches the viewport is close to it.
    if absolute_rect.edge_adjacent_intersects(viewport_with_margin) {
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

/// https://drafts.csswg.org/css-contain/#relevant-to-the-user
fn is_relevant_to_the_user(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    // An element is relevant to the user if any of the following conditions are true:

    // The element is close to the viewport.
    if proximity_to_the_viewport(element) == ProximityToTheViewport::CloseToTheViewport {
        return true;
    }

    // Either the element or its contents are focused, as described in the focus section of the HTML spec.
    if focused_area(element.document()).is_some_and(|focused_area| element.is_inclusive_ancestor_of(focused_area)) {
        return true;
    }

    // Either the element or its contents are selected, where selection is described in the selection API.
    if selection_object_of(element.document())
        .is_some_and(|selection| selection.contains_node_steps(main_thread, element, true))
    {
        return true;
    }

    element
        .inclusive_descendants()
        .filter(|node| node.is_element())
        .any(|node| {
            // Either the element or its contents are placed in the top layer.
            is_in_top_layer(node)
                // The element has a flat tree descendant that is captured in a view transition.
                // FIXME: inclusive_descendants() doesn't walk the flat tree. For example, it doesn't walk from a slot to its assigned slottable.
                || (node != element
                    && node
                        .element_core()
                        .is_some_and(|core| core.has_state_flag(ELEMENT_STATE_CAPTURED_IN_A_VIEW_TRANSITION)))
        })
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
    content_visibility == content_visibility::AUTO && !is_relevant_to_the_user(&main_thread, element)
}

/// https://drafts.csswg.org/css-view-transitions-1/#captured-in-a-view-transition
pub fn set_captured_in_a_view_transition(cx: impl OnMainThread, element: &NodeCell, value: bool) {
    let (_, element) = main_thread_and_node(cx, element);
    if let Some(core) = element.element_core() {
        core.set_state_flag(ELEMENT_STATE_CAPTURED_IN_A_VIEW_TRANSITION, value);
    }
}

/// Determines the proximity to the viewport of the elements of `document` with an 'auto' used value of
/// 'content-visibility', and answers hadInitialVisibleContentVisibilityDetermination.
/// https://html.spec.whatwg.org/multipage/webappapis.html#update-the-rendering
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_determine_content_visibility(document: EntryNode<'_>, read: &BegunRead) -> bool {
    let (mut main_thread, document) = document.enter();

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
    for slot in boxes {
        let Some(element) =
            dom_node_of_row(&main_thread, document, &host.fresh_rows(read), slot).filter(|node| node.is_element())
        else {
            continue;
        };

        // 1. Let checkForInitialDetermination be true if element's proximity to the viewport is not determined and it is not relevant to the user. Otherwise, let checkForInitialDetermination be false.
        let check_for_initial_determination = proximity_to_the_viewport(element)
            == ProximityToTheViewport::NotDetermined
            && !is_relevant_to_the_user(&main_thread, element);

        // 2. Determine proximity to the viewport for element.
        let absolute_rect = host.read_rows(read, false, |rows| page_rect_or_default(rows, slot).on_page());
        determine_proximity_to_the_viewport(element, absolute_rect);

        // 3. If checkForInitialDetermination is true and element is now relevant to the user, then set hadInitialVisibleContentVisibilityDetermination to true.
        let is_relevant = is_relevant_to_the_user(&main_thread, element);
        if check_for_initial_determination && is_relevant {
            had_initial_visible_content_visibility_determination = true;
        }

        // NB: The element skips its contents exactly where it is not relevant to the user.
        queue_content_visibility_auto_state_change_event_if_needed(&mut main_thread, element, !is_relevant);
    }
    had_initial_visible_content_visibility_determination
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
            let skips_its_contents = !is_relevant_to_the_user(main_thread, element);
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
fn content_visibility_hidden_skips_contents(style: &Record) -> bool {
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
    if display.is_inline_outside() && display.is_flow_inside() {
        return false;
    }
    true
}

/// Whether `element` is in the skipped contents of a content-visibility: hidden ancestor. Style must be up to date.
/// https://drafts.csswg.org/css-contain-2/#skips-its-contents
pub(crate) fn is_in_content_visibility_hidden_skipped_contents(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    flat_tree_inclusive_ancestor_elements(element)
        .skip(1)
        .any(|ancestor| installed_style(main_thread, ancestor).is_some_and(content_visibility_hidden_skips_contents))
}

/// See [`is_in_content_visibility_hidden_skipped_contents`], for C++.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_is_in_content_visibility_hidden_skipped_contents(element: EntryNode<'_>) -> bool {
    let (main_thread, element) = element.enter();
    is_in_content_visibility_hidden_skipped_contents(&main_thread, element)
}
