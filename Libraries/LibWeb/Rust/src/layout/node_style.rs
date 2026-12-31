/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Giving a box the style of the element or pseudo-element it is generated for, and what follows from that.

use super::document_of;
use super::host_tables::ShellFacts;
use super::layout_changes::{LayoutChange, queue, render_state_set_node_flag};
use super::layout_node_arena::main_thread_entries::{
    render_state_propagate_root_styles_to_viewport, render_state_reinherit_anonymous_descendants,
};
use super::node_data::{LayoutStyleRef, NodeFlag, NodeKind, NodeSlotId};
use super::node_facts::kind_and_style_make_scroll_container;
use super::row_reads::RowIdentities;
use super::style_images;
use super::tree_builder::{DerivedBoxStyle, box_can_show_style};
use super::tree_update_marks::{FfiBoxMarks, render_state_mark_row_box};
use crate::css::computed_value_views::{ComputedValuesView, StyleRecordGroups};
use crate::css::css_enums::scroll_snap_strictness;
use crate::css::scroll_state::forget_snapped_areas;
use crate::css::style::bridge::{FfiAnimationInvalidation, host_record_identity};
use crate::css::style::reaction_application::{DisplayListInvalidation, request_document_repaint};
use crate::css::style::style_invalidation::StyleInvalidation;
use crate::dom::abstract_element::AbstractElement;
use crate::dom::cssom_view::document_element;
use crate::dom::element_style::push_highlight_pseudo_styles_if_any;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::PageDarkness;
use crate::dom::node_ref::NodeRef;
use crate::dom::pseudo_element::{referenced_element, synthetic_pseudo_elements};
use crate::html::press_targets::uses_button_layout;
use crate::painting::ffi::{is_scroll_snap_container, render_state_has_paintable_row};
use crate::painting::paint_changes::{queue_paint_facts_of_node, render_state_note_visual_context_style_change};
use crate::render_state::{BegunRead, DocumentHost};
use crate::stage::MainThread;

crate::render_state::held_node_entries!();

/// The style a box shows, as far as the main thread knows: a frame may have given the row of the box another since,
/// which the main thread hears of as the frame lands. A box is given a style by a write that waits for the next job,
/// which this answers for meanwhile.
#[derive(Clone, Copy)]
pub(crate) struct ShownStyle {
    style: PublishedStyle,
    /// Whether the arena derived the style from the one its element or pseudo-element holds, such as that of a body
    /// whose overflow went to the viewport. Only applying a style derives it again.
    is_derived: bool,
    /// Whether the row holds a pin of the record, for the box to keep it when its element lets go of it.
    is_pinned: bool,
}

/// A style as a row takes it.
#[derive(Clone, Copy)]
struct PublishedStyle {
    record: u64,
    groups: LayoutStyleRef,
}

impl PublishedStyle {
    /// The style `target` holds, which has one where it has a box.
    fn installed(main_thread: &MainThread<'_>, target: AbstractElement) -> Self {
        let record = target
            .installed_style(main_thread)
            .expect("an element or pseudo-element with a box has a style");
        Self {
            record: host_record_identity(record),
            groups: LayoutStyleRef::of(record.computed_values().record_groups()),
        }
    }

    fn view<'a>(self) -> ComputedValuesView<'a> {
        // SAFETY: The row, or the element it is generated for, keeps the style alive while the box shows it.
        unsafe { self.groups.view() }
    }
}

/// What a row of a layout stands for.
pub(super) struct NodesOfBox {
    pub(super) is_anonymous: bool,
    /// The node the box stands for, none for an anonymous box or where the node left the tree since.
    pub(super) node: Option<NodeRef>,
    /// The element that generated the box, where it is one of a pseudo-element.
    pub(super) generator: Option<NodeRef>,
}

impl NodesOfBox {
    pub(super) fn of(host: &DocumentHost, identities: &RowIdentities, facts: ShellFacts) -> Self {
        let styled_node = identities
            .style_node(facts.id)
            .and_then(|style_node| host.engine_memo().style_nodes.node(style_node));
        let is_anonymous = identities.identity_flags(facts.id) & NodeFlag::Anonymous as u32 != 0;
        Self {
            is_anonymous,
            node: match facts.kind {
                _ if is_anonymous => None,
                // The viewport stands for the document, which has no StyleNodeID there.
                NodeKind::Viewport => Some(document_of(host)),
                _ => styled_node,
            },
            generator: styled_node.filter(|_| identities.generated_for(facts.id) != 0),
        }
    }
}

/// The host of the layout of `document`, if it has one.
fn layout_host(document: &NodeRef) -> Option<&DocumentHost> {
    document
        .document_core()
        .style_engine_host()
        .filter(|host| host.host_tables().has_layout_arena())
}

/// The box of `target`, if it has one.
pub(crate) fn box_of(host: &DocumentHost, read: &BegunRead, target: AbstractElement) -> Option<ShellFacts> {
    let (element, synthetic_pseudo_element) = match target.pseudo_element {
        Some(pseudo_element) if target.is_synthetic_pseudo_element() => (target.element, Some(pseudo_element)),
        // An element of the shadow tree stands for any other pseudo-element.
        Some(pseudo_element) => (referenced_element(target.element, pseudo_element)?, None),
        None => (target.element, None),
    };
    // NB: An element that left the tree has no StyleNodeID, and so no box, which takes no wait for a frame to tell.
    let style_node = element.style_node_id()?;
    let identities = host.row_identities(read);
    let row = match synthetic_pseudo_element {
        // NB: The generated content inside the box carries the same pair, so only this binding tells the box from its
        //     content.
        Some(pseudo_element) => identities.bound_pseudo_element_row(style_node, pseudo_element + 1),
        None => identities.bound_row(style_node),
    }?;
    identities.shell_facts(row)
}

/// Whether applying a style attaches the images it asks for, which the box has already where only other values moved.
#[derive(Clone, Copy, PartialEq, Eq)]
enum AttachImages {
    Yes,
    UnlessUnchanged,
}

/// A box that can show a style of its own.
struct StyledBox<'a> {
    host: &'a DocumentHost,
    row: NodeSlotId,
    kind: NodeKind,
    node: Option<NodeRef>,
    generator: Option<NodeRef>,
}

impl<'a> StyledBox<'a> {
    fn of_row(host: &'a DocumentHost, facts: ShellFacts) -> Self {
        let read = host.begun_read_of_held_node(node_read());
        let NodesOfBox { node, generator, .. } = NodesOfBox::of(host, &host.row_identities(read), facts);
        Self {
            host,
            row: facts.id,
            kind: facts.kind,
            node,
            generator,
        }
    }

    fn of(document: &'a NodeRef, read: &BegunRead, target: AbstractElement) -> Option<Self> {
        let host = layout_host(document)?;
        Some(Self::of_row(host, box_of(host, read, target)?))
    }

    fn element(&self) -> Option<NodeRef> {
        self.node.filter(|node| node.is_element())
    }

    fn shown(&self) -> ShownStyle {
        shown_style(self.host, self.row)
    }

    fn set_shown(&self, shown: ShownStyle) {
        self.host
            .host_tables()
            .shown_styles
            .borrow_mut()
            .insert(self.row, shown);
    }

    /// Whether the render side installed `style` in the row ahead of the host, with everything below that follows from
    /// it in the layout tree, and the relayout and the repaint it asks for.
    fn render_state_installed(&self, style: PublishedStyle) -> bool {
        style.record != 0 && self.host.render_state_installed_box_record(self.row) == Some(style.record)
    }

    /// The element holds `style` from now on, so a box that can't show it pins the record that it keeps, until the
    /// layout tree update that the display change marks replaces or removes the box. A record the render side installed
    /// in the box already passed its own check.
    fn keeps_style_until_rebuilt(&self, shown: ShownStyle, style: PublishedStyle) -> bool {
        let flags = self
            .host
            .row_identities(self.host.begun_read_of_held_node(node_read()))
            .identity_flags(self.row);
        let derived_style = if !shown.is_derived {
            DerivedBoxStyle::None
        } else if self.generator.is_some() {
            DerivedBoxStyle::OfPseudoElement
        } else if flags & NodeFlag::IsReplacedElement as u32 != 0 {
            DerivedBoxStyle::OfReplacedElement
        } else {
            DerivedBoxStyle::OfElement
        };
        if box_can_show_style(self.kind, derived_style, shown.style.view(), style.view()) {
            return false;
        }
        self.pin_style();
        true
    }

    /// Has the row show `style`, which the render side may have installed in it already.
    fn show(&self, style: PublishedStyle, is_installed: bool) {
        self.set_shown(ShownStyle {
            style,
            is_derived: false,
            is_pinned: self.shown().is_pinned,
        });
        if is_installed {
            return;
        }
        // A row the render side styled is never published with another record behind its back.
        debug_assert!(self.host.render_state_installed_box_record(self.row).is_none());
        let change = LayoutChange::SetNodeStyle {
            node: self.row,
            record: style.record,
            payloads: Some(style.groups),
        };
        queue(self.host, change);
    }

    fn pin_style(&self) {
        let shown = self.shown();
        // A row holds one such pin, so pinning again keeps the record pinned first.
        if shown.is_pinned {
            return;
        }
        let change = LayoutChange::PinNodeStyleRecordForHost {
            node: self.row,
            record: shown.style.record,
        };
        queue(self.host, change);
        self.set_shown(ShownStyle {
            is_pinned: true,
            ..shown
        });
    }

    /// Answers whether the row held a pin.
    fn release_pinned_style(&self) -> bool {
        let shown = self.shown();
        if shown.is_pinned {
            queue(
                self.host,
                LayoutChange::ReleaseNodeStyleRecordPinForHost { node: self.row },
            );
            self.set_shown(ShownStyle {
                is_pinned: false,
                ..shown
            });
        }
        shown.is_pinned
    }

    fn apply_style(&self, main_thread: &mut MainThread<'_>, style: PublishedStyle, attach_images: AttachImages) {
        let shown = self.shown();
        let is_installed = self.render_state_installed(style);
        let changes_shown_style = shown.style.record != style.record || shown.is_derived;
        // When the box already shows this record, the display check would compare the record with itself.
        if changes_shown_style && !is_installed && self.keeps_style_until_rebuilt(shown, style) {
            return;
        }
        // OPTIMIZATION: Taking the style its element installed already gave it to a box that follows its element.
        //               Applying its rendering consequences need not enqueue the same record again.
        if changes_shown_style {
            self.show(style, is_installed);
        }
        self.did_change_style(main_thread);
        self.release_pinned_style();
        let is_viewport_propagation_source = self.element().is_some_and(is_viewport_propagation_source);
        if !is_installed {
            render_state_set_node_flag(self.host, self.row, NodeFlag::HasAnimatedOpacityOrTransform, false);
            // NB: The viewport propagation derives the new style of a source again first, so the relayout the reinherit
            //     below decides compares it with the derived style it replaces, and not with the record the source
            //     publishes.
            if is_viewport_propagation_source {
                render_state_propagate_root_styles_to_viewport(main_thread, self.host);
            }
            // A style change can introduce the properties that make a node carry replaced-content facts,
            // such as size containment arriving on a kept layout node.
            let is_table_box = self.shown().style.view().display().is_table_inside();
            render_state_reinherit_anonymous_descendants(main_thread, self.host, self.row, is_table_box);
        }
        // Viewport propagation and anonymous box inheritance can give the box a different record.
        if attach_images == AttachImages::UnlessUnchanged
            && !changes_shown_style
            && !self.shown().is_derived
            && !is_viewport_propagation_source
        {
            queue_paint_facts_of_node(main_thread, self.host, self.row, self.kind, self.node);
        } else {
            self.attach_images(main_thread);
        }
        // The box of a pseudo-element can outlive replacement of the pseudo-element's record until the layout
        // tree is rebuilt. Root its record across that gap, including metadata-only style changes that
        // keep the existing box.
        if self.generator.is_some() {
            self.pin_style();
        }
    }

    fn attach_images(&self, main_thread: &mut MainThread<'_>) {
        let style = self.shown().style.view();
        style_images::attach_style_resources(
            main_thread,
            self.host,
            self.row,
            self.kind,
            Some(style),
            self.node,
            self.generator,
        );
    }

    /// Takes in that the box shows the style it shows now.
    fn did_change_style(&self, main_thread: &mut MainThread<'_>) {
        let host = self.host;
        let document = document_of(host);
        let style = self.shown().style.view();
        let element = self.element();
        if let Some(element) = element {
            push_highlight_pseudo_styles_if_any(main_thread, element);
        }

        let has_snap_type = style.misc_interaction().scroll_snap_strictness != scroll_snap_strictness::NONE;
        if has_snap_type {
            document.document_core().may_have_scroll_snap_areas.set(true);
        }

        // The scroll snap properties specified on the root element apply to the viewport rather than to its own box.
        let read = host.begun_read_of_held_node(node_read());
        let is_viewport =
            self.kind == NodeKind::Viewport || (element.is_some() && element == document_element(document));
        let scroll_container = if is_viewport {
            // NB: The root element's style can be published before the layout tree gives the document a viewport to
            //     snap with, and is published again once building the layout tree binds this node's style record.
            let identities = host.row_identities(read);
            let Some(viewport) = identities
                .bound_viewport_row()
                .filter(|&row| identities.shell_facts(row).is_some())
            else {
                return;
            };
            viewport
        } else if kind_and_style_make_scroll_container(self.kind, Some(style)) {
            self.row
        } else {
            return;
        };

        // A style change can make a box a snap container without the paint tree being built again, so the box registers
        // itself here as well as when it is built.
        if (is_viewport || has_snap_type) && is_scroll_snap_container(main_thread, document, host, scroll_container) {
            host.host_tables().register_scroll_snap_container(scroll_container);
            return;
        }

        // A box that does not snap is snapped to no snap areas, so that a scroll it is given while it does not snap is
        // not undone by a re-snap once it snaps again.
        forget_snapped_areas(main_thread, document, host, read, scroll_container);
    }
}

/// The style the box in `row` shows, see [`ShownStyle`].
fn shown_style(host: &DocumentHost, row: NodeSlotId) -> ShownStyle {
    let known = host.host_tables().shown_styles.borrow().get(&row).copied();
    known.unwrap_or_else(|| {
        let styles = host.row_styles_of(row, node_read());
        let shown = ShownStyle {
            style: PublishedStyle {
                record: styles.style_record(row),
                groups: styles.style(row).expect("a box has a style"),
            },
            is_derived: styles.style_is_derived(row),
            is_pinned: false,
        };
        host.host_tables().shown_styles.borrow_mut().insert(row, shown);
        shown
    })
}

/// The style the box in `row` shows, for C++.
#[unsafe(no_mangle)]
pub extern "C" fn layout_box_style(host: &DocumentHost, row: NodeSlotId) -> *const StyleRecordGroups {
    shown_style(host, row).style.groups.as_ptr()
}

/// The root element and, for an html root, its first body child are the elements whose overflow, writing mode, and
/// direction every full layout pass reads for viewport propagation.
/// https://drafts.csswg.org/css-overflow-3/#overflow-propagation
/// https://drafts.csswg.org/css-writing-modes-4/#principal-flow
fn is_viewport_propagation_source(element: NodeRef) -> bool {
    let is_body = |node: NodeRef| node.class_id() == NodeClassId::HTMLBodyElement;
    let Some(document_element) = document_element(element.document()) else {
        return false;
    };
    element == document_element
        || (is_body(element)
            && document_element.class_id() == NodeClassId::HTMLHtmlElement
            && document_element.children().find(|&child| is_body(child)) == Some(element))
}

/// Gives the box of `target`, if it has one, the style that `target` installed, where the box follows it. `target`
/// still holds the record it held before until the engine takes the new one in, so the render state compares the two.
pub(crate) fn take_installed_style(main_thread: &mut MainThread<'_>, read: &BegunRead, target: AbstractElement) {
    let document = target.element.document();
    let Some(styled_box) = StyledBox::of(&document, read, target) else {
        return;
    };
    let shown = styled_box.shown();
    // A detached or layout-derived record is independent of its DOM target's record. A
    // rendering consequence replaces and re-derives it explicitly through apply_style().
    if shown.is_derived {
        return;
    }
    let style = PublishedStyle::installed(main_thread, target);
    if shown.style.record == style.record {
        styled_box.did_change_style(main_thread);
        return;
    }
    let is_installed = styled_box.render_state_installed(style);
    if !is_installed && styled_box.keeps_style_until_rebuilt(shown, style) {
        return;
    }
    styled_box.show(style, is_installed);
    styled_box.did_change_style(main_thread);
    if styled_box.release_pinned_style() {
        styled_box.pin_style();
    }

    // The anonymous content box of a button or a fieldset also takes properties of this style that it does not inherit.
    if styled_box.kind == NodeKind::FieldSetBox
        || (styled_box.generator.is_none() && styled_box.node.is_some_and(uses_button_layout))
    {
        render_state_reinherit_anonymous_descendants(main_thread, styled_box.host, styled_box.row, false);
    }
}

/// Keeps the style that the box of `target`, if it has one, shows alive until the box is given another.
pub(crate) fn pin_style_of_box(_: &mut MainThread<'_>, read: &BegunRead, target: AbstractElement) {
    if let Some(styled_box) = StyledBox::of(&target.element.document(), read, target) {
        styled_box.pin_style();
    }
}

/// Attaches the images that the style of the box of `target`, if it has one, asks for.
pub(crate) fn attach_images_of_box(main_thread: &mut MainThread<'_>, read: &BegunRead, target: AbstractElement) {
    if let Some(styled_box) = StyledBox::of(&target.element.document(), read, target) {
        styled_box.attach_images(main_thread);
    }
}

/// Gives the box of `target`, if it has one, the style that `target` holds, with what follows from it for the boxes
/// below, and repaints the box as `damage` asks.
pub(crate) fn apply_style_to_box(
    main_thread: &mut MainThread<'_>,
    read: &BegunRead,
    target: AbstractElement,
    damage: StyleInvalidation,
) {
    let document = target.element.document();
    let Some(styled_box) = StyledBox::of(&document, read, target) else {
        return;
    };
    let style = PublishedStyle::installed(main_thread, target);
    styled_box.apply_style(main_thread, style, AttachImages::Yes);
    // The render side repainted a box it installed the record of itself, which leaves the document to record its
    // display list again.
    if styled_box.render_state_installed(styled_box.shown().style) {
        if damage.needs_repaint() {
            request_document_repaint(main_thread, document, damage.display_list_invalidation());
        }
        return;
    }
    repaint_box_after_style_change(main_thread, styled_box.host, styled_box.row, damage);
}

/// Has the box of `target`, if it has one, show the composition of its style with what its animations sampled, which
/// refresh_computed_style() published to a box that follows its element.
// NB: An inherited property like color still has to reach anonymous descendants before the next animation frame. A box
//     that derives its own style also needs to derive it again.
pub(crate) fn apply_animated_style_to_box(
    main_thread: &mut MainThread<'_>,
    read: &BegunRead,
    target: AbstractElement,
    invalidation: &FfiAnimationInvalidation,
) {
    let document = target.element.document();
    let Some(styled_box) = StyledBox::of(&document, read, target) else {
        return;
    };
    if invalidation.requires_layout_node_style_application || styled_box.shown().is_derived {
        let attach_images = if invalidation.requires_style_resource_update {
            AttachImages::Yes
        } else {
            AttachImages::UnlessUnchanged
        };
        let style = PublishedStyle::installed(main_thread, target);
        styled_box.apply_style(main_thread, style, attach_images);
    } else if invalidation.requires_style_resource_update {
        styled_box.attach_images(main_thread);
    }
}

/// Takes in that a job or a frame gave the box `facts` describes `record`, whose groups are `groups`, where the main
/// thread knew of the style the box showed, or the box is owed the images its style asks for.
pub(super) fn tell_of_style_change(
    main_thread: &mut MainThread<'_>,
    facts: ShellFacts,
    record: u64,
    groups: Option<LayoutStyleRef>,
    is_derived: bool,
    attach_images: bool,
) {
    let (Some(host), Some(groups)) = (main_thread.host(), groups) else {
        return;
    };
    let host_tables = host.host_tables();
    let is_known = host_tables.shells.borrow().contains_key(&facts.id)
        || host_tables.shown_styles.borrow().contains_key(&facts.id);
    if facts.kind == NodeKind::Unset || !(is_known || attach_images) {
        return;
    }
    let styled_box = StyledBox::of_row(host, facts);
    styled_box.release_pinned_style();
    styled_box.set_shown(ShownStyle {
        style: PublishedStyle { record, groups },
        is_derived,
        is_pinned: false,
    });
    styled_box.did_change_style(main_thread);
    if attach_images {
        styled_box.attach_images(main_thread);
    }
}

/// Repaints the box in `row` as a style change with `damage` asks.
pub(crate) fn repaint_box_after_style_change(
    main_thread: &mut MainThread<'_>,
    host: &DocumentHost,
    row: NodeSlotId,
    damage: StyleInvalidation,
) {
    let document = document_of(host);
    if damage.background_visibility_changed {
        document.document_core().page_darkness.set(PageDarkness::Unknown);
    }
    let marks = FfiBoxMarks {
        repaint: damage.needs_repaint(),
        repaint_hit_testing: damage.needs_repaint() && damage.invalidates_hit_test_display_list(),
        propagated_text_decorations: damage.repaint_text_decorations,
        ..Default::default()
    };
    let rebuilds_stacking_contexts = damage.needs_stacking_context_tree_rebuild();
    if (marks.is_empty() && !rebuilds_stacking_contexts) || !render_state_has_paintable_row(host, row) {
        return;
    }
    render_state_mark_row_box(host, row, marks);
    if rebuilds_stacking_contexts {
        render_state_note_visual_context_style_change(host, row, true);
    }
    request_document_repaint(main_thread, document, marks.display_list_invalidation());
}

/// Repaints the box of `target` as a change of its animated style with `damage` asks.
pub(crate) fn repaint_box_after_animated_style_change(
    main_thread: &mut MainThread<'_>,
    read: &BegunRead,
    target: AbstractElement,
    damage: StyleInvalidation,
) {
    let document = target.element.document();
    if let Some(host) = layout_host(&document)
        && let Some(facts) = box_of(host, read, target)
    {
        repaint_box_after_style_change(main_thread, host, facts.id, damage);
    }
}

/// Repaints the box of `element` and everything below it. Answers whether `element` has a box that paints.
pub(crate) fn repaint_box_subtree(main_thread: &mut MainThread<'_>, read: &BegunRead, element: NodeRef) -> bool {
    let document = element.document();
    let Some(host) = layout_host(&document) else {
        return false;
    };
    let Some(row) = box_of(host, read, AbstractElement::of_element(element))
        .map(|facts| facts.id)
        .filter(|&row| render_state_has_paintable_row(host, row))
    else {
        return false;
    };
    let marks = FfiBoxMarks {
        repaint_subtree: true,
        ..Default::default()
    };
    render_state_mark_row_box(host, row, marks);
    request_document_repaint(main_thread, document, marks.display_list_invalidation());
    true
}

/// Has the visual contexts of the box of `target`, and for an element also those of the boxes of its pseudo-elements,
/// updated for a style change, which changes their structure or only their values.
pub(crate) fn schedule_accumulated_visual_context_update(
    main_thread: &mut MainThread<'_>,
    read: &BegunRead,
    target: AbstractElement,
    changes_structure: bool,
) {
    let document = target.element.document();
    let Some(host) = layout_host(&document) else {
        return;
    };
    let element = target.element;
    let pseudo_elements = target
        .pseudo_element
        .is_none()
        .then(|| synthetic_pseudo_elements(element))
        .into_iter()
        .flatten()
        .map(|pseudo_element| AbstractElement::of_pseudo_element(element, pseudo_element));
    let mut has_box = false;
    for target in std::iter::once(target).chain(pseudo_elements) {
        if let Some(facts) = box_of(host, read, target)
            && render_state_has_paintable_row(host, facts.id)
        {
            render_state_note_visual_context_style_change(host, facts.id, changes_structure);
            has_box = true;
        }
    }
    if has_box {
        request_document_repaint(main_thread, document, DisplayListInvalidation::No);
    }
}
