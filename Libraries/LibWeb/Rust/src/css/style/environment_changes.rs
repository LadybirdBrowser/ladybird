/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a document restyles and evaluates again as its environment changes: its viewport, its media features and the
//! color schemes it supports.

use super::arrivals::queue_change_of_document;
use super::boundary::StyleChange;
use super::document_style::{
    forget_matching_dark_color_scheme_query, holds_live_element, insert_element, style_of, visit_connected_elements,
};
use super::engine_calls::viewport_dependent_nodes;
use super::input_types::{
    STYLE_REACTION_PUBLISHED_STYLE, STYLE_REACTION_RECOMPUTE_STYLE, STYLE_REACTION_VIEWPORT_MOVED, StyleEnvironment,
};
use super::inputs::ENVIRONMENT_CHANGE_EVERYTHING;
use super::media_rules::evaluate_media_queries_of_sheets;
use super::reaction_application::{DisplayListInvalidation, request_document_repaint};
use super::scope_sheets::{invalidate_counter_styles_that_read_the_viewport, invalidate_style_caches};
use super::style_nodes::node_for_style_node;
use super::tree::StyleNodeID;
use crate::animations::rendering_trace::note_rendering_trace_event;
use crate::css::custom_property_registration::invalidate_registered_initial_values_for_viewport_change;
use crate::css::parser::query_parser::SteadyViewport;
use crate::css::style::sheet_input::flush_deferred_style_change_event;
use crate::dom::bindings::main_thread_and_node;
use crate::dom::bindings::{OnMainThread, may_run_script_and_node};
use crate::dom::cssom_view::{forced_read, viewport_rect};
use crate::dom::element_core::{
    ELEMENT_STYLE_DEPENDS_ON_VIEWPORT_METRICS, ELEMENT_STYLE_USES_CUSTOM_FUNCTION, ELEMENT_STYLE_USES_IF_CSS_FUNCTION,
};
use crate::dom::entry_node::EntryNode;
use crate::dom::node::NodeCell;
use crate::dom::node_core::PageDarkness;
use crate::dom::node_directory::node_from_unique_id;
use crate::dom::node_ref::NodeRef;
use crate::render_state::{ArenaChange, BegunRead};
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use libcompositing_rust::css_pixels::FfiCssPixelSize;
use std::cell::Cell;

/// Restyles the elements whose style computed from what `changes` names of the environment of `document`, as
/// StyleEnvironmentChange bits.
#[unsafe(no_mangle)]
pub extern "C" fn rust_css_record_style_environment_change(document: EntryNode<'_>, changes: u8) {
    record_style_environment_change(document.enter().1, changes);
}

fn record_style_environment_change(document: NodeRef, changes: u8) {
    let core = document.document_core();
    core.bump_style_environment_version();
    note_rendering_trace_event("style environment changed");
    let parts = StyleEnvironment::from_bits(changes);
    if parts.intersects(StyleEnvironment::COLOR_SCHEME) {
        core.page_darkness.set(PageDarkness::Unknown);
    }
    if parts.intersects(StyleEnvironment::MEDIA_FEATURES) {
        core.set_needs_media_query_evaluation();
    }
    // NB: An engine that tracks no elements yet starts from the environment as it is then.
    if let Some(host) = core.style_engine_host() {
        host.queue_change(ArenaChange::Style(StyleChange::RecordEnvironmentChange { changes }));
    }
}

/// Restyles all of `document` as its mode changed, which only the parser and document.open() do, before the document
/// holds an element.
pub(crate) fn document_mode_changed(document: NodeRef) {
    let core = document.document_core();
    // The mode also changes which case a rule cache buckets id and class selectors under, and brings a user agent
    // stylesheet with it, so no scope's rule cache and no element's style survives it either.
    if let Some(host) = core.style_engine_host() {
        host.queue_change(ArenaChange::Style(StyleChange::SetFoldIdAndClassNameCase {
            fold: core.in_quirks_mode(),
        }));
    }
    invalidate_style_caches(document);
    record_style_environment_change(document, ENVIRONMENT_CHANGE_EVERYTHING);
}

pub(super) fn supported_color_schemes_changed(document: NodeRef) {
    record_style_environment_change(document, StyleEnvironment::COLOR_SCHEME.bits());
    document.document_core().set_needs_media_query_evaluation();
}

/// Has the engine settle `reaction` for the element of `document` that `style_node` names.
fn record_style_reaction(
    main_thread: &mut MayRunScript<'_>,
    document: NodeRef,
    style_node: Option<StyleNodeID>,
    reaction: u8,
) {
    let (Some(node), Some(host)) = (style_node, document.document_core().style_engine_host()) else {
        return;
    };
    let change = StyleChange::RecordDerivedElementStyleInput {
        node,
        reaction,
        inherited_style_groups: 0,
    };
    flush_deferred_style_change_event(main_thread, document);
    queue_change_of_document(host, document, change);
}

/// Computes the style of `element` again, for something of its own that its style is computed from and that the engine
/// does not know of.
pub(crate) fn recompute_style_of_element(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    let document = element.document();
    document.document_core().bump_style_environment_version();
    note_rendering_trace_event("style environment changed");
    record_style_reaction(
        main_thread,
        document,
        element.style_node_id(),
        STYLE_REACTION_PUBLISHED_STYLE | STYLE_REACTION_RECOMPUTE_STYLE,
    );
}

/// Whether the style of `element` may read the viewport in a way the engine does not know of: container query
/// conditions that resolved a container unit against the viewport, and the @media conditions of if() and custom
/// functions, leave no computed value that depends on it.
fn style_may_read_viewport_unnoticed(element: NodeRef) -> bool {
    const FLAGS: u16 = ELEMENT_STYLE_DEPENDS_ON_VIEWPORT_METRICS
        | ELEMENT_STYLE_USES_IF_CSS_FUNCTION
        | ELEMENT_STYLE_USES_CUSTOM_FUNCTION;
    element
        .element_core()
        .is_some_and(|core| core.style_flags() & FLAGS != 0)
}

/// Has `document` keep `element` with the elements it restyles as its viewport changes, if the style of the element
/// needs it to.
pub(crate) fn note_element_whose_style_may_read_viewport(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    element: NodeRef,
) {
    if style_may_read_viewport_unnoticed(element) {
        let elements = &style_of(&document).elements_with_viewport_dependent_style;
        insert_element(main_thread, elements, element);
    }
}

/// Notes that the viewport of `document`, whose size was `previous_size`, was given a size, which may be the same.
#[unsafe(no_mangle)]
pub extern "C" fn rust_css_viewport_size_was_set(document: EntryNode<'_>, previous_size: &FfiCssPixelSize) {
    let (mut main_thread, document) = document.enter_to_run_script();
    let viewport = viewport_rect(document);
    let mut moved_axes = StyleEnvironment::default();
    if viewport.width != previous_size.width {
        moved_axes |= StyleEnvironment::VIEWPORT_WIDTH;
    }
    if viewport.height != previous_size.height {
        moved_axes |= StyleEnvironment::VIEWPORT_HEIGHT;
    }
    if !moved_axes.is_empty() {
        restyle_readers_of_viewport(&mut main_thread, document, moved_axes);
    }

    let core = document.document_core();
    let style = style_of(&document);
    let is_steady = |steady: &Cell<SteadyViewport>| {
        document.window().is_some()
            && steady
                .get()
                .contains(viewport.width.to_int().into(), viewport.height.to_int().into())
    };
    if !is_steady(&style.steady_viewport_for_media_query_lists) {
        core.set_needs_media_query_list_evaluation();
    }
    if !is_steady(&style.steady_viewport_for_media_rules) {
        core.set_needs_media_rule_evaluation(true);
    }
}

fn restyle_readers_of_viewport(main_thread: &mut MayRunScript<'_>, document: NodeRef, moved_axes: StyleEnvironment) {
    invalidate_registered_initial_values_for_viewport_change(document);
    invalidate_counter_styles_that_read_the_viewport(document);

    let core = document.document_core();
    let Some(host) = core.style_engine_host() else {
        return;
    };
    // NB: The render clock's lanes tick the document's animations in the layout of the last rendering update, which
    //     was made for the previous viewport. Frames of that size are of no use any more, and animated values that
    //     depend on the viewport no longer stand, so the lanes stop until the next rendering update plans them again.
    host.note_animation_change();

    // Several resizes can arrive before style is updated. Readers of an axis we already invalidated
    // will resolve against the latest viewport when the style computer takes the new rect.
    let invalidated_axes = StyleEnvironment::from_bits(core.invalidated_viewport_axes().get());
    let moved_axes = moved_axes.without(invalidated_axes);
    if moved_axes.is_empty() {
        return;
    }
    core.invalidated_viewport_axes()
        .set((invalidated_axes | moved_axes).bits());

    // The viewport is one of the document's published inputs, and the style engine drives a record
    // that read it again once it moves, so the readers are rows the engine settles. They are still
    // named here: what moved is in none of their winners.
    let read = host.begun_read_of_script_call(forced_read());
    for style_node in viewport_dependent_nodes(host, read, moved_axes) {
        if node_for_style_node(document, style_node.raw())
            .is_some_and(|node| node.is_element() && node.is_connected() && node.document() == document)
        {
            record_style_reaction(
                main_thread,
                document,
                Some(style_node),
                STYLE_REACTION_PUBLISHED_STYLE | STYLE_REACTION_VIEWPORT_MOVED,
            );
        }
    }

    // Descendants that inherit changed values are reached by the normal inherited-style reaction path.
    let ids = {
        let mut ids = style_of(&document).elements_with_viewport_dependent_style.borrow_mut();
        ids.retain(|id| {
            node_from_unique_id(main_thread, *id)
                .is_some_and(|element| element.document() == document && style_may_read_viewport_unnoticed(element))
        });
        ids.clone()
    };
    visit_connected_elements(main_thread, document, ids, &mut |main_thread, element| {
        record_style_reaction(
            main_thread,
            document,
            element.style_node_id(),
            STYLE_REACTION_PUBLISHED_STYLE | STYLE_REACTION_RECOMPUTE_STYLE,
        );
    });
}

/// Whether the style of an element of `document` or a media rule reads the size of the viewport.
#[unsafe(no_mangle)]
pub extern "C" fn rust_css_style_follows_viewport(document: EntryNode<'_>, read: &BegunRead) -> bool {
    let (mut main_thread, document) = document.enter();
    let style = style_of(&document);
    style.steady_viewport_for_media_rules.get() != SteadyViewport::EVERYWHERE
        || holds_live_element(&mut main_thread, &style.elements_with_viewport_dependent_style)
        || document
            .document_core()
            .style_engine_host()
            .is_some_and(|host| !viewport_dependent_nodes(host, read, StyleEnvironment::VIEWPORT).is_empty())
}

/// Begins an evaluation of the media query lists of `document` where one is needed, and answers whether it is.
pub fn begin_evaluation_of_media_query_lists(cx: impl OnMainThread, document: &NodeCell) -> bool {
    let (_, document) = main_thread_and_node(cx, document);
    let needs_evaluation = document.document_core().take_needs_media_query_list_evaluation();
    if needs_evaluation {
        style_of(&document)
            .steady_viewport_for_media_query_lists
            .set(SteadyViewport::EVERYWHERE);
    }
    needs_evaluation
}

pub fn evaluate_media_rules_if_needed(cx: impl OnMainThread, document: &NodeCell) {
    let (mut main_thread, document) = may_run_script_and_node(cx, document);
    if document.document_core().needs_media_rule_evaluation() {
        evaluate_media_rules(&mut main_thread, document);
    }
}

pub(super) fn evaluate_media_rules(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    document.document_core().set_needs_media_rule_evaluation(false);
    style_of(&document)
        .steady_viewport_for_media_rules
        .set(SteadyViewport::EVERYWHERE);
    evaluate_media_queries_of_sheets(main_thread, document);
    if forget_matching_dark_color_scheme_query(document) {
        request_document_repaint(main_thread, document, DisplayListInvalidation::PaintCommands);
    }
}
