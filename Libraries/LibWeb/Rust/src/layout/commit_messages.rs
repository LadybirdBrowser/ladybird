/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Applies what layout found out to the document, which layout itself doesn't write.

use super::NodeSlotId;
use super::commit::{CommitMessage, CommitMessageKind};
use super::formatting_context::BuiltScrollContainer;
use super::host_reads::read_arena;
use super::used_values::FfiCssPixelSize;
use crate::css::scroll_state::{forget_snapped_areas, record_size_container_query_dependents};
use crate::css::style::document_style::note_size_container_moved_in_stabilization_epoch;
use crate::css::style::reaction_application::FfiStyleUpdateMode;
use crate::css::style::sheet_input::flush_deferred_style_change_event;
use crate::css::style::style_nodes::node_for_style_node;
use crate::css::style::style_update::update_style_for_element;
use crate::dom::abstract_element::AbstractElement;
use crate::dom::cssom_view::effective_zoom;
use crate::dom::element_style::{
    is_size_query_container, set_is_size_query_container, set_needs_container_query_evaluation_after_layout,
    set_style_depends_on_size_container_query,
};
use crate::dom::layout_invalidation::{LayoutTreeUpdateReason, set_needs_layout_tree_update};
use crate::dom::list_item_renumbering::{did_leave_list_item_counters_stale, did_render_list_item_counter_value};
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::PageDarkness;
use crate::dom::node_ref::NodeRef;
use crate::html::navigable_container::{natural_size_of_shown_content_document, set_viewport_of_content_navigable};
use crate::painting::paintable_geometry::content_navigable_rect_or_default;
use crate::render_state::{BegunRead, DocumentHost};
use crate::stage::MainThread;
use crate::stage::MainThreadToken;
use crate::stage::MayRunScript;
use crate::svg::svg_element::register_resource_box_referencing_element;

/// The token that layout's messages are applied with.
///
/// A layout update can update style as it applies them. A tear down of the layout tree can't, as it also runs from
/// finalizers. It leaves the style to the next update, and the viewports to the next layout, which commits them again.
pub(crate) trait MessageToken<'host>: MainThreadToken<'host> {
    /// Comes before a style input of `document` is recorded.
    fn before_style_input(&mut self, document: NodeRef);
    /// Gives `element` a style, which layout found to have none.
    fn update_style_of_unstyled_element(&mut self, element: AbstractElement);
    /// Gives the content navigable of `container` the size that the box of `container` has for it.
    fn set_viewport_of_content_navigable(&mut self, container: NodeRef, size: FfiCssPixelSize, zoom: f64);
}

impl<'host> MessageToken<'host> for MayRunScript<'host> {
    fn before_style_input(&mut self, document: NodeRef) {
        flush_deferred_style_change_event(self, document);
    }

    fn update_style_of_unstyled_element(&mut self, element: AbstractElement) {
        update_style_for_element(self, element, FfiStyleUpdateMode::Normal);
    }

    fn set_viewport_of_content_navigable(&mut self, container: NodeRef, size: FfiCssPixelSize, zoom: f64) {
        set_viewport_of_content_navigable(self, container, size, zoom);
    }
}

impl<'host> MessageToken<'host> for MainThread<'host> {
    fn before_style_input(&mut self, _: NodeRef) {}

    fn update_style_of_unstyled_element(&mut self, _: AbstractElement) {}

    fn set_viewport_of_content_navigable(&mut self, _: NodeRef, _: FfiCssPixelSize, _: f64) {}
}

/// Applies `messages` to `document` in the order layout produced them. The pass that produced them reads back what they
/// change before it ends.
pub(super) fn apply<'host, T: MessageToken<'host>>(
    token: &mut T,
    document: NodeRef,
    host: &DocumentHost,
    read: &BegunRead,
    messages: &[CommitMessage],
) {
    for message in messages {
        if message.kind == CommitMessageKind::BackgroundGeometryChanged {
            document.document_core().page_darkness.set(PageDarkness::Unknown);
            continue;
        }
        // NB: Every other message is about an element. The viewport names the document, which is no size query
        //     container.
        let element_of = |style_node| node_for_style_node(document, style_node).filter(|node| node.is_element());
        if let Some(element) = element_of(message.style_node) {
            apply_to_element(token, host, read, element, message.kind, || {
                element_of(message.other_style_node)
            });
        }
    }
}

fn apply_to_element<'host, T: MessageToken<'host>>(
    token: &mut T,
    host: &DocumentHost,
    read: &BegunRead,
    element: NodeRef,
    kind: CommitMessageKind,
    other_element: impl FnOnce() -> Option<NodeRef>,
) {
    let document = element.document();
    let main_thread = token.main_thread();
    match kind {
        CommitMessageKind::BackgroundGeometryChanged => unreachable!("the message is about the document"),
        CommitMessageKind::ContentSizeChangedForContainerQueries => {
            // Layout says this of every size container, but `container-type` is set far more widely than it is asked
            // about, and one no size query or container-relative unit resolved against has no dependent to record.
            if let Some(style_node) = element.style_node_id()
                && is_size_query_container(element)
                && note_size_container_moved_in_stabilization_epoch(element, style_node)
            {
                token.before_style_input(document);
                record_size_container_query_dependents(token.main_thread(), document, style_node);
            }
        }
        CommitMessageKind::NavigableContainerViewportCommitted => {
            if element.class_id().is_a(NodeClassId::NavigableContainer)
                && let Some((size, zoom)) = committed_viewport(host, read, element)
            {
                token.set_viewport_of_content_navigable(element, size, zoom);
            }
        }
        CommitMessageKind::ListItemCounterValueRendered => did_render_list_item_counter_value(element),
        CommitMessageKind::ListItemCountersLeftStale => did_leave_list_item_counters_stale(main_thread, element),
        CommitMessageKind::SvgResourceReferenced => {
            // Either element may have left the document since the build placed the resource box; the registration only
            // matters while both are still here.
            if element.class_id().is_a(NodeClassId::SVGElement)
                && let Some(referencing_element) = other_element()
            {
                register_resource_box_referencing_element(element, referencing_element);
            }
        }
        CommitMessageKind::UnstyledElementReached => {
            // A bypass path (top-layer iteration, slot projection, SVG mask/clip-path or pattern reference) reached an
            // element no style update settled. A targeted style update seeds the style computer's ancestor filter, so
            // descendant-combinator selectors match during its lazy re-cascade, and the next tree build gives the
            // element its box.
            if !element.is_connected() {
                return;
            }
            let target = AbstractElement::of_element(element);
            if target.installed_style(main_thread).is_none() {
                token.update_style_of_unstyled_element(target);
            }
            set_needs_layout_tree_update(token.main_thread(), element, LayoutTreeUpdateReason::StyleChange);
        }
        CommitMessageKind::StyleDependsOnSizeContainerQuery => {
            set_style_depends_on_size_container_query(main_thread, element);
        }
        CommitMessageKind::SizeQueryContainerResolvedAgainst => set_is_size_query_container(main_thread, element),
        CommitMessageKind::ContainerQueryEvaluationNeededAfterLayout => {
            set_needs_container_query_evaluation_after_layout(main_thread, element);
        }
    }
}

/// The size the box of `container` gives the viewport of its content navigable, and the effective zoom of the box, or
/// none without a box.
fn committed_viewport(host: &DocumentHost, read: &BegunRead, container: NodeRef) -> Option<(FfiCssPixelSize, f64)> {
    let natural_size = natural_size_of_shown_content_document(container).unwrap_or_default();
    read_arena(
        host,
        read,
        (container.style_node_id()?, natural_size),
        |arena, (style_node, natural_size)| {
            let slot = arena.bound_row(style_node);
            arena.slot_is_live(slot).then(|| {
                let rect = content_navigable_rect_or_default(arena, slot, &natural_size);
                (rect.on_page().size().into(), effective_zoom(arena, slot))
            })
        },
    )
}

/// Takes in the scroll containers a finished layout tree build gave a style.
pub(super) fn take_built_scroll_containers(
    main_thread: &mut MainThread<'_>,
    document: NodeRef,
    host: &DocumentHost,
    read: &BegunRead,
    built: &[BuiltScrollContainer],
) {
    let is_live = |slot: NodeSlotId| read_arena(host, read, slot, |arena, slot| arena.slot_is_live(slot));
    for &BuiltScrollContainer {
        slot,
        is_scroll_snap_container,
    } in built
    {
        if is_scroll_snap_container {
            host.host_tables().register_scroll_snap_container(slot);
        }
        if !is_live(slot) {
            continue;
        }
        if is_scroll_snap_container {
            document.document_core().may_have_scroll_snap_areas.set(true);
        } else {
            // A box that does not snap is snapped to no snap areas, so that a scroll it is given while it does not snap
            // is not undone by a re-snap once it snaps again.
            forget_snapped_areas(main_thread, document, host, read, slot);
        }
    }
}
