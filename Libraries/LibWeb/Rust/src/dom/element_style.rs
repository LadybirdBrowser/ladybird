/*
 * Copyright (c) 2018-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022-2023, Sam Atkins <atkinssj@serenityos.org>
 * Copyright (c) 2025, Simon Farre <simon.farre.cx@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::abstract_element::{AbstractElement, NO_PSEUDO_ELEMENT};
use super::anchor_name_map;
use super::cssom_view::{document_element, forced_read, host_of};
use super::document::{is_running_update_layout, layout_is_up_to_date};
use super::element::{
    clear_custom_highlight_styles, note_style_moved_for_animations, set_subtree_style_generation,
    sync_custom_highlight_styles,
};
use super::element_core::{
    ELEMENT_CHILD_STYLE_USES_TREE_COUNTING_FUNCTION, ELEMENT_STYLE_DEPENDS_ON_SIZE_CONTAINER_QUERY,
    ELEMENT_STYLE_DEPENDS_ON_STYLE_CONTAINER_QUERY, ELEMENT_STYLE_DEPENDS_ON_VIEWPORT_METRICS,
    ELEMENT_STYLE_IS_SIZE_QUERY_CONTAINER, ELEMENT_STYLE_IS_STYLE_QUERY_CONTAINER,
    ELEMENT_STYLE_USES_ATTR_CSS_FUNCTION, ELEMENT_STYLE_USES_CUSTOM_FUNCTION, ELEMENT_STYLE_USES_IF_CSS_FUNCTION,
    ELEMENT_STYLE_USES_TREE_COUNTING_FUNCTION, InstalledStyleField,
};
use super::entry_node::EntryNode;
use super::layout_invalidation::{
    LayoutTreeUpdateReason, UPDATE_LAYOUT_DEBUG, has_display_contents, may_have_layout_box,
    set_needs_layout_tree_update,
};
use super::node_class::NodeClassId;
use super::node_core::{CPP_NODE_CHILD_STYLE_ARRIVALS_WAIT, CPP_NODE_DESCENDANT_STYLE_ARRIVAL_PENDING, NodeType};
use super::node_ref::{NodeRef, RawNodeRef};
use super::pseudo_element::{self, ensure_synthetic_pseudo_element, referenced_element, synthetic_pseudo_elements};
use super::slots::{is_slot, slot_core};
use super::tree::for_each_shadow_including_descendant;
use super::view_transition_tree::view_transition_tree_root;
use crate::animations::element_animations::AnimationOwnerSlot;
use crate::css::computed_value_types::AnimationValues;
use crate::css::custom_properties::CustomPropertyStore;
use crate::css::scroll_state::scroll_state_container_queried;
use crate::css::selector::PseudoElementType;
use crate::css::style::arrivals::{queue_change_of_document, record_waiting_children_may_be_revealed};
use crate::css::style::boundary::StyleChange;
use crate::css::style::bridge::{
    ContainerEffectKind, LayoutTreeRebuildRoot, MainEffects, host_record_custom_property_environment,
    host_record_identity, retain_host_record, take_container_effects,
};
use crate::css::style::computed_style_read::{
    display_is_none, display_is_none_ignoring_animations, has_inclusive_ancestor_hidden_by_display_none,
};
use crate::css::style::custom_property_environments::environment_identity;
use crate::css::style::engine_calls::{
    held_environment, set_element_custom_property_data, set_pseudo_element_custom_property_data,
};
use crate::css::style::input_types::{STYLE_REACTION_PUBLISHED_STYLE, STYLE_REACTION_RECOMPUTE_STYLE};
use crate::css::style::pipeline::Record;
use crate::css::style::reaction_application::Application;
use crate::css::style::scope_sheets::layout_node_arena_host;
use crate::css::style::sheet_input;
use crate::css::style::style_computer::{
    self, engine_custom_property_declarations_over, engine_custom_property_environment, environment_engine_hands_down,
    inheritable_custom_property_environment, is_engine_custom_property_environment, note_custom_property_environments,
    optional_identity, record_published_style_to_recompute,
};
use crate::css::style::style_invalidation::StyleInvalidation;
use crate::css::style::style_nodes::node_for_style_node;
use crate::css::style::tree::StyleNodeID;
use crate::css::style_compute::{declare_timelines, timeline_declarations_equal};
use crate::html::document_accessibility;
use crate::layout::layout_changes::render_state_record_partial_relayout_escape;
use crate::layout::render_state_reinherit_display_contents_text;
use crate::layout::shell_reads::layout_row_bound_shell;
use crate::layout::tree_update_marks::{
    layout_tree_update_reuse_reason, render_state_layout_tree_update_reuse_reasons,
};
use crate::painting::paint_changes::render_state_sync_highlight_pseudo_styles;
use crate::render_state::{ArenaChange, BegunRead, DocumentHost};
use crate::stage::MainThread;
use crate::svg::referrers::followed_shape_changed;
use crate::svg::{style_references, svg_element};
use std::ffi::c_void;
use std::sync::Arc;

#[expect(improper_ctypes, reason = "C++ holds the read opaque, by pointer")]
unsafe extern "C" {
    // NB: Each of these is about the layout node of an element, or of its pseudo-element `pseudo_element` where it
    //     names one, and does nothing where there is none.
    fn web_dom_layout_node_take_installed_style(element: RawNodeRef, pseudo_element: u8, read: &BegunRead);
    fn web_dom_layout_node_pin_style_record(element: RawNodeRef, pseudo_element: u8, read: &BegunRead);
    fn web_dom_layout_node_apply_style(element: RawNodeRef, pseudo_element: u8, read: &BegunRead, damage: u32);
    fn web_dom_layout_node_attach_style_resources(element: RawNodeRef, pseudo_element: u8, read: &BegunRead);

    /// Answers whether `node` has a committed box.
    fn web_dom_repaint_committed_box_subtree(node: RawNodeRef, read: &BegunRead) -> bool;

    fn web_dom_element_cancel_css_animations_and_transitions(element: RawNodeRef);
    fn web_dom_element_cancel_css_animations_and_transitions_of(element: RawNodeRef, pseudo_element: u8);
    fn web_dom_element_play_or_pause_css_animations(element: RawNodeRef);

    fn web_dom_document_add_element_with_viewport_dependent_style(element: RawNodeRef);
    fn web_dom_document_did_change_timeline_declarations(document: RawNodeRef);
    fn web_dom_document_schedule_scroll_container_resnap(document: RawNodeRef);
}

pub(crate) const COMPUTED_PSEUDO_ELEMENTS: [u8; 9] = [
    PseudoElementType::Before as u8,
    PseudoElementType::After as u8,
    PseudoElementType::FirstLetter as u8,
    PseudoElementType::Selection as u8,
    PseudoElementType::SearchText as u8,
    PseudoElementType::SearchTextCurrent as u8,
    PseudoElementType::SpellingError as u8,
    PseudoElementType::Backdrop as u8,
    PseudoElementType::Marker as u8,
];

impl AbstractElement {
    pub(crate) fn of_element(element: NodeRef) -> Self {
        Self {
            element,
            pseudo_element: None,
        }
    }

    pub(crate) fn of_pseudo_element(element: NodeRef, pseudo_element: u8) -> Self {
        Self {
            element,
            pseudo_element: Some(pseudo_element),
        }
    }

    pub(crate) fn held_style(self, main_thread: &MainThread<'_>) -> Option<Arc<Record>> {
        let record = self.installed_style(main_thread)?;
        // SAFETY: An installed record lives in an Arc.
        unsafe { retain_host_record(std::ptr::from_ref(record).cast()) }
    }

    // NB: C++ passes the pseudo-element in 32 bits. rustc takes the upper bits of a narrower parameter to be zero, which
    //     GCC does not hold to.
    pub(crate) fn from_host(element: NodeRef, pseudo_element: u32) -> Self {
        let pseudo_element = u8::try_from(pseudo_element).expect("a pseudo-element fits in a byte");
        Self {
            element,
            pseudo_element: (pseudo_element != NO_PSEUDO_ELEMENT).then_some(pseudo_element),
        }
    }

    /// The custom properties of an element-reference pseudo-element are held by the element it stands for.
    pub(super) fn custom_property_data_holder(self) -> Option<Self> {
        match self.pseudo_element {
            Some(pseudo_element) if !self.is_synthetic_pseudo_element() => Some(Self {
                element: referenced_element(self.element, pseudo_element)?,
                pseudo_element: None,
            }),
            _ => Some(self),
        }
    }

    pub(crate) fn installed_custom_property_environment(self, main_thread: &MainThread<'_>) -> u64 {
        self.installed_style(main_thread)
            .map_or(0, host_record_custom_property_environment)
    }

    pub(crate) fn custom_property_data_is_animation_overlay(self, main_thread: &MainThread<'_>) -> bool {
        let Some(holder) = self.custom_property_data_holder() else {
            return false;
        };
        let (Some(style_node), Some(host)) = (holder.element.style_node_id(), host_of(main_thread, holder.element))
        else {
            return false;
        };
        held_environment(host, style_node, holder.pseudo_element).is_animation_overlay()
    }

    pub(crate) fn set_custom_property_data(
        self,
        main_thread: &mut MainThread<'_>,
        read: &BegunRead,
        data: Option<Arc<CustomPropertyStore>>,
    ) {
        // The element's animations keep sampling their values over whatever its style resolves to.
        if self.custom_property_data_is_animation_overlay(main_thread) {
            let current = self
                .custom_property_data(main_thread)
                .expect("an animation overlay has custom properties");
            if data.as_ref().is_some_and(|data| Arc::ptr_eq(data, &current)) {
                self.install_custom_property_data(main_thread, read, data, true);
                return;
            }
            if current.chain_parent().map(Arc::as_ptr) == data.as_ref().map(Arc::as_ptr) {
                return;
            }
            let overlay = current.laid_over(data);
            self.install_custom_property_data(main_thread, read, Some(overlay), true);
            return;
        }
        self.install_custom_property_data(main_thread, read, data, false);
    }

    /// An element and its synthetic pseudo-elements hold the custom-property environment of their records. The style
    /// engine keeps the ones lying over that; the element keeps no copy of its own. This is the only place they move.
    pub(crate) fn install_custom_property_data(
        self,
        main_thread: &mut MainThread<'_>,
        read: &BegunRead,
        data: Option<Arc<CustomPropertyStore>>,
        is_animation_overlay: bool,
    ) {
        assert!(data.is_some() || !is_animation_overlay);

        // FIXME: In the case that an originating element doesn't support a given element-reference pseudo-element
        //        we will end up here, we can't create an element-reference pseudo-element on demand to store the
        //        custom property data so we just ignore it.
        //
        //        The issue with this is it means the relevant custom properties aren't included in
        //        getComputedStyle, which would be fixed if we stored CustomPropertyData on the computed style
        //        instead of on the Element/PseudoElement directly. Chrome displays this same (presumably broken)
        //        behavior whereas Firefox includes the properties in getComputedStyle.
        let Some(holder) = self.custom_property_data_holder() else {
            return;
        };
        let Some(style_node) = holder.element.style_node_id() else {
            assert!(data.is_none());
            return;
        };
        // NB: What the record holds already lies over nothing.
        let environment = holder.installed_custom_property_environment(main_thread);
        let data = data.filter(|data| is_animation_overlay || environment_identity(data) != environment);

        let document = holder.element.document();
        let host: &DocumentHost = document
            .document_core()
            .style_engine_host()
            .expect("a document with style nodes has a style engine");
        let Some(pseudo_element) = holder.pseudo_element else {
            if let Some(data) = &data {
                note_custom_property_environments(document, host, read, data, is_animation_overlay);
            }
            set_element_custom_property_data(host, style_node, data, is_animation_overlay);
            return;
        };
        if let Some(data) = &data {
            ensure_synthetic_pseudo_element(main_thread, holder.element, pseudo_element);
            // An animation overlay names the environment it lies over, which the engine resolves the pseudo-element's
            // own custom properties over as the animated values replace theirs.
            if is_animation_overlay {
                note_custom_property_environments(document, host, read, data, true);
            }
        }
        set_pseudo_element_custom_property_data(host, style_node, pseudo_element, data, is_animation_overlay);
    }

    fn inherited_custom_property_environment(
        self,
        main_thread: &MainThread<'_>,
        host: &DocumentHost,
        read: &BegunRead,
    ) -> Option<Arc<CustomPropertyStore>> {
        let parent = self.element_to_inherit_style_from(main_thread)?;
        let parent_data = parent.custom_property_data(main_thread)?;
        inheritable_custom_property_environment(self.element.document(), host, read, &parent_data)
    }

    /// The custom-property environment of the style record that the element holds: what the element inherits, or its own
    /// custom declarations over that.
    fn style_custom_property_environment(
        self,
        main_thread: &MainThread<'_>,
        host: &DocumentHost,
        read: &BegunRead,
        identity: u64,
    ) -> Option<Arc<CustomPropertyStore>> {
        let inherited = self.inherited_custom_property_environment(main_thread, host, read);
        if identity == optional_identity(inherited.as_ref()) {
            return inherited;
        }
        if let Some(data) = engine_custom_property_environment(host, read, identity, inherited.as_ref()) {
            return Some(data);
        }
        // NB: Where the animations of the element's parent sample custom properties, the parent holds their composition
        //     over the environment the style engine resolved the element's over. The element inherits the composition,
        //     and its own declarations stand over it, as when the animations move the parent's environment.
        // NB: An environment names the environment it was resolved over last, which a descendant holding the store can
        //     have moved. So this also comes to the root, whose declarations stand over nothing.
        if let Some(parent) = self.element_to_inherit_style_from(main_thread) {
            let parent_identity = parent.installed_custom_property_environment(main_thread);
            if identity == environment_engine_hands_down(host, read, parent_identity) {
                return inherited;
            }
        }
        let declarations = engine_custom_property_declarations_over(host, read, identity, inherited);
        assert!(declarations.is_some());
        declarations
    }

    /// The custom-property environment `identity` of the style record that the pseudo-element holds: its element's
    /// inheritable environment, or the one its own custom declarations resolved to over that.
    fn engine_pseudo_element_custom_property_data(
        self,
        main_thread: &MainThread<'_>,
        host: &DocumentHost,
        read: &BegunRead,
        identity: u64,
    ) -> Option<Arc<CustomPropertyStore>> {
        let inherited = self.inherited_custom_property_environment(main_thread, host, read);
        if identity == optional_identity(inherited.as_ref())
            || !is_engine_custom_property_environment(host, read, identity)
        {
            return inherited;
        }
        // NB: Where the engine resolved the environment over another one than the pseudo-element inherits now, as a
        //     store shared with an element under another parent names the one it was resolved over last, its
        //     declarations stand over what the pseudo-element inherits, as for an element.
        engine_custom_property_environment(host, read, identity, inherited.as_ref())
            .or_else(|| engine_custom_property_declarations_over(host, read, identity, inherited))
    }

    pub(crate) fn install_engine_pseudo_element_custom_property_data(
        self,
        main_thread: &mut MainThread<'_>,
        read: &BegunRead,
        environment: u64,
    ) {
        let document = self.element.document();
        let host = document
            .document_core()
            .style_engine_host()
            .expect("a document with style records has a style engine");
        let data = self.engine_pseudo_element_custom_property_data(main_thread, host, read, environment);
        self.set_custom_property_data(main_thread, read, data);
    }
}

/// The environment the record was published with: what the element inherits, or what the engine resolved its own custom
/// declarations to over that, and those of the pseudo-elements over the element's.
fn install_custom_property_environments_of_records(
    main_thread: &mut MainThread<'_>,
    read: &BegunRead,
    element: NodeRef,
    held_style_before: bool,
) {
    let abstract_element = AbstractElement::of_element(element);
    let is_animation_overlay = abstract_element.custom_property_data_is_animation_overlay(main_thread);
    let current_identity = abstract_element.custom_property_data(main_thread).map_or(0, |current| {
        if is_animation_overlay {
            current.chain_parent().map_or(0, environment_identity)
        } else {
            environment_identity(&current)
        }
    });
    let environment = abstract_element.installed_custom_property_environment(main_thread);
    if !held_style_before || current_identity != environment {
        let document = element.document();
        let host = document
            .document_core()
            .style_engine_host()
            .expect("a document with style records has a style engine");
        let data = abstract_element.style_custom_property_environment(main_thread, host, read, environment);
        abstract_element.set_custom_property_data(main_thread, read, data);
    }
    for pseudo_element in COMPUTED_PSEUDO_ELEMENTS {
        let abstract_element = AbstractElement::of_pseudo_element(element, pseudo_element);
        if abstract_element.installed_style(main_thread).is_some() {
            let environment = abstract_element.installed_custom_property_environment(main_thread);
            abstract_element.install_engine_pseudo_element_custom_property_data(main_thread, read, environment);
        }
    }
}

pub(crate) fn is_svg_element(element: NodeRef) -> bool {
    element.class_id().is_a(NodeClassId::SVGElement)
}

fn replace_held_style(
    _: &mut MainThread<'_>,
    field: &InstalledStyleField,
    record: Option<Arc<Record>>,
) -> Option<Arc<Record>> {
    // SAFETY: A borrow of an installed record borrows the main thread, which is borrowed mutably here.
    unsafe { field.replace(record) }
}

fn replace_held_style_of_element(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    record: Option<Arc<Record>>,
) -> Option<Arc<Record>> {
    let core = element.element_core().expect("only an element holds a style");
    replace_held_style(main_thread, core.installed_style(), record)
}

fn identity_of(record: Option<&Arc<Record>>) -> u64 {
    record.map_or(0, |record| host_record_identity(record))
}

fn may_name_svg_resource(record: Option<&Arc<Record>>) -> bool {
    record.is_some_and(|record| style_references::may_name_svg_resource(record.computed_values().mask()))
}

pub(super) fn host_with_layout_arena<'a>(main_thread: &'a MainThread<'_>, node: NodeRef) -> Option<&'a DocumentHost> {
    host_of(main_thread, node).filter(|host| host.host_tables().has_layout_arena())
}

fn has_layout_node(main_thread: &MainThread<'_>, element: NodeRef, read: &BegunRead) -> bool {
    host_with_layout_arena(main_thread, element)
        .zip(element.style_node_id())
        .is_some_and(|(host, style_node)| !layout_row_bound_shell(host, read, style_node.raw()).is_null())
}

fn queue_style_change(main_thread: &MainThread<'_>, element: NodeRef, change: StyleChange) {
    host_of(main_thread, element)
        .expect("a document with style nodes has a style engine")
        .queue_change(ArenaChange::Style(change));
}

pub(super) fn record_partial_relayout_escape(main_thread: &MainThread<'_>, element: NodeRef, reason: &str) {
    if UPDATE_LAYOUT_DEBUG {
        ak::dbgln!("Pending updates escape partial relayout boundaries ({reason})");
    }
    // A document without an arena has no layout root either, and the full pass that builds one clears the bit before any
    // boundary can be registered.
    if let Some(host) = host_with_layout_arena(main_thread, element) {
        render_state_record_partial_relayout_escape(host);
    }
}

pub(crate) fn schedule_scroll_container_resnap(document: NodeRef) {
    // SAFETY: The document is live.
    unsafe { web_dom_document_schedule_scroll_container_resnap(document) };
}

pub(crate) fn set_needs_layout_tree_rebuild(
    main_thread: &mut MainThread<'_>,
    read: &BegunRead,
    element: NodeRef,
    mut reason: LayoutTreeUpdateReason,
    rebuild_root: LayoutTreeRebuildRoot,
) {
    // The element's box is built again as an entry of the child list of its layout parent, which the layout tree build
    // plans again around it: the viewport's for a member of the top layer.
    // NB: Called outside layout tree construction.
    // A newly inserted element already has its entire subtree scheduled for construction. Its
    // initial style computation cannot require rebuilding an existing principal box, so keep
    // the insertion-specific invalidation on its parent instead of widening it to StyleChange.
    // An existing display:none element can have the same marker after a child insertion; its box
    // presence change must still schedule the new box for insertion into the retained parent.
    if may_reuse_layout_node_for_child_list_insertion(main_thread, element)
        && rebuild_root != LayoutTreeRebuildRoot::BOX_PRESENCE_CHANGE
        && (!may_have_layout_box(element) || !has_layout_node(main_thread, element, read))
    {
        return;
    }
    if rebuild_root == LayoutTreeRebuildRoot::PSEUDO_ELEMENTS {
        set_needs_layout_tree_update(main_thread, element, LayoutTreeUpdateReason::PseudoElementChange);
        return;
    }
    // A style change leaves the box in place where a fresh build gives the element a box of the same kind. The boxes of
    // SVG elements, which lend their resources to others, are built again.
    if reason == LayoutTreeUpdateReason::StyleChange && !is_svg_element(element) {
        reason = LayoutTreeUpdateReason::StyleRebuild;
    }
    set_needs_layout_tree_update(main_thread, element, reason);
}

fn may_reuse_layout_node_for_child_list_insertion(main_thread: &MainThread<'_>, element: NodeRef) -> bool {
    host_with_layout_arena(main_thread, element)
        .zip(element.style_node_id())
        .is_some_and(|(host, style_node)| {
            render_state_layout_tree_update_reuse_reasons(host, style_node.raw())
                & layout_tree_update_reuse_reason::CHILD_LIST_INSERTION
                != 0
        })
}

fn apply_display_contents_style_to_text_boxes(
    main_thread: &MainThread<'_>,
    element: NodeRef,
    invalidation: StyleInvalidation,
) {
    if invalidation.damages_nothing() {
        return;
    }
    if let Some(host) = host_with_layout_arena(main_thread, element) {
        render_state_reinherit_display_contents_text(host, element.style_node_id().map_or(0, StyleNodeID::raw));
    }
}

fn apply_computed_style_to_layout_node_if_needed(
    main_thread: &mut MainThread<'_>,
    read: &BegunRead,
    element: NodeRef,
    invalidation: StyleInvalidation,
) {
    if invalidation.needs_layout_tree_rebuild() {
        // NB: A build of only the pseudo-elements of a `display: contents` element keeps the boxes of its texts, which
        //     take its new style as they do where nothing is built again.
        if invalidation.layout_tree_rebuild_root() == LayoutTreeRebuildRoot::PSEUDO_ELEMENTS
            && !has_layout_node(main_thread, element, read)
            && has_display_contents(main_thread, element)
        {
            apply_display_contents_style_to_text_boxes(main_thread, element, invalidation);
        }
        return;
    }

    if !has_layout_node(main_thread, element, read) {
        if has_display_contents(main_thread, element) {
            apply_display_contents_style_to_text_boxes(main_thread, element, invalidation);
        }
        apply_computed_pseudo_element_styles_to_layout_nodes_if_needed(main_thread, read, element, invalidation);
        return;
    }

    // If we're keeping the layout tree, we can just apply the new style to the existing layout tree.
    assert!(
        AbstractElement::of_element(element)
            .installed_style(main_thread)
            .is_some()
    );
    // SAFETY: The element is live.
    unsafe { web_dom_layout_node_apply_style(element, NO_PSEUDO_ELEMENT, read, invalidation.pack()) };

    apply_computed_pseudo_element_styles_to_layout_nodes_if_needed(main_thread, read, element, invalidation);
}

fn apply_computed_pseudo_element_styles_to_layout_nodes_if_needed(
    main_thread: &mut MainThread<'_>,
    read: &BegunRead,
    element: NodeRef,
    invalidation: StyleInvalidation,
) {
    if invalidation.needs_layout_tree_rebuild() {
        return;
    }

    if invalidation.repaint_highlights {
        repaint_highlights(main_thread, read, element);
    }

    for pseudo_element in synthetic_pseudo_elements(element) {
        if AbstractElement::of_pseudo_element(element, pseudo_element)
            .installed_style(main_thread)
            .is_none()
        {
            continue;
        }

        // SAFETY: The element is live.
        unsafe { web_dom_layout_node_apply_style(element, pseudo_element, read, invalidation.pack()) };
    }
}

fn repaint_highlights(main_thread: &mut MainThread<'_>, read: &BegunRead, element: NodeRef) {
    push_highlight_pseudo_styles(main_thread, element);
    // NB: A display:contents element has no box of its own. Invalidate the nearest
    //     painted ancestor's subtree so cached text commands take the new highlight.
    let mut node = Some(element);
    while let Some(current) = node {
        // SAFETY: The node is live.
        if unsafe { web_dom_repaint_committed_box_subtree(current, read) } {
            break;
        }
        node = current.parent_or_shadow_host();
    }
}

fn push_highlight_pseudo_styles(main_thread: &MainThread<'_>, element: NodeRef) {
    let Some(host) = host_with_layout_arena(main_thread, element) else {
        return;
    };
    let style_record = |pseudo_element: PseudoElementType| {
        AbstractElement::of_pseudo_element(element, pseudo_element as u8)
            .installed_style(main_thread)
            .map_or(0, host_record_identity)
    };
    render_state_sync_highlight_pseudo_styles(
        host,
        element.style_node_id().map_or(0, StyleNodeID::raw),
        style_record(PseudoElementType::Selection),
        style_record(PseudoElementType::SearchText),
        style_record(PseudoElementType::SearchTextCurrent),
        style_record(PseudoElementType::SpellingError),
    );
    sync_custom_highlight_styles(element);
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_element_push_highlight_pseudo_styles(element: EntryNode<'_>) {
    let (main_thread, element) = element.enter();
    push_highlight_pseudo_styles(&main_thread, element);
}

/// Answers whether `flag` was not set before.
fn set_style_flag(element: NodeRef, flag: u16) -> bool {
    let core = element.element_core().expect("only an element has style flags");
    let flags = core.style_flags();
    core.set_style_flags(flags | flag);
    flags & flag == 0
}

/// Tell the style engine what this element's styles asked of size query containers, which is what finds the dependents a
/// container's new box moves.
fn publish_size_container_query_facts(main_thread: &MainThread<'_>, element: NodeRef) {
    let Some(style_node) = element.style_node_id() else {
        return;
    };
    let flags = element
        .element_core()
        .expect("only an element has style flags")
        .style_flags();
    queue_style_change(
        main_thread,
        element,
        StyleChange::SetElementSizeContainerQueryFacts {
            node: style_node,
            is_queried_container: flags & ELEMENT_STYLE_IS_SIZE_QUERY_CONTAINER != 0,
            depends_on_size_container_query: flags & ELEMENT_STYLE_DEPENDS_ON_SIZE_CONTAINER_QUERY != 0,
        },
    );
}

fn set_style_depends_on_size_container_query(main_thread: &MainThread<'_>, element: NodeRef) {
    if set_style_flag(element, ELEMENT_STYLE_DEPENDS_ON_SIZE_CONTAINER_QUERY) {
        publish_size_container_query_facts(main_thread, element);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_element_set_style_depends_on_size_container_query(element: EntryNode<'_>) {
    let (main_thread, element) = element.enter();
    set_style_depends_on_size_container_query(&main_thread, element);
}

// Set on the element a container query selected as its query container, so a change on it knows
// whether anything under it was ever asking. Neither is ever cleared: a dependent that stops
// asking republishes nothing, and answering "maybe" costs the scan the element used to pay
// unconditionally.
fn set_is_style_query_container(element: NodeRef) {
    set_style_flag(element, ELEMENT_STYLE_IS_STYLE_QUERY_CONTAINER);
}

fn set_is_size_query_container(main_thread: &MainThread<'_>, element: NodeRef) {
    if set_style_flag(element, ELEMENT_STYLE_IS_SIZE_QUERY_CONTAINER) {
        publish_size_container_query_facts(main_thread, element);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_element_set_is_size_query_container(element: EntryNode<'_>) {
    let (main_thread, element) = element.enter();
    set_is_size_query_container(&main_thread, element);
}

fn set_style_depends_on_viewport_metrics(element: NodeRef) {
    if set_style_flag(element, ELEMENT_STYLE_DEPENDS_ON_VIEWPORT_METRICS) {
        // SAFETY: The element is live.
        unsafe { web_dom_document_add_element_with_viewport_dependent_style(element) };
    }
}

pub(crate) fn set_style_uses_attr_css_function(element: NodeRef) {
    set_style_flag(element, ELEMENT_STYLE_USES_ATTR_CSS_FUNCTION);
}

pub(crate) fn set_style_uses_if_css_function(element: NodeRef) {
    if set_style_flag(element, ELEMENT_STYLE_USES_IF_CSS_FUNCTION) {
        // SAFETY: The element is live.
        unsafe { web_dom_document_add_element_with_viewport_dependent_style(element) };
    }
}

// A custom function's declarations may be gated by @media conditions, which a viewport change
// moves, as it moves an if() condition.
pub(crate) fn set_style_uses_custom_function(element: NodeRef) {
    if set_style_flag(element, ELEMENT_STYLE_USES_CUSTOM_FUNCTION) {
        // SAFETY: The element is live.
        unsafe { web_dom_document_add_element_with_viewport_dependent_style(element) };
    }
}

// A tree-counting function is answered from the element's position among its siblings, so what
// has to be remembered is on the parent: a child list mutation there moves the answer.
pub(crate) fn set_style_uses_tree_counting_function(element: NodeRef) {
    set_style_flag(element, ELEMENT_STYLE_USES_TREE_COUNTING_FUNCTION);
    if let Some(parent) = element.parent()
        && let Some(core) = parent.element_core()
    {
        core.set_flag(ELEMENT_CHILD_STYLE_USES_TREE_COUNTING_FUNCTION, true);
    }
}

pub(super) fn invalidate_style_after_children_changed(main_thread: &MainThread<'_>, element: NodeRef) {
    // NB: The style update that flew counted the children as they were when it was sealed, and a child whose
    //     style it found to read its place among them is known to only once its drain installs that style.
    let document = element.document();
    if document.document_core().has_flown_style_update()
        && let Some(style_node) = element.style_node_id()
    {
        sheet_input::host_of(document)
            .engine_memo()
            .parents_whose_children_changed_beside_flown_transaction
            .borrow_mut()
            .insert(style_node);
    }
    restyle_children_reading_sibling_position(main_thread, element);
}

/// Has the engine recompute the children of `parent` whose style reads their place among their siblings.
fn restyle_children_reading_sibling_position(main_thread: &MainThread<'_>, parent: NodeRef) {
    let child_style_uses_tree_counting_function = parent
        .element_core()
        .is_some_and(|core| core.flags() & ELEMENT_CHILD_STYLE_USES_TREE_COUNTING_FUNCTION != 0);
    if !child_style_uses_tree_counting_function {
        return;
    }
    for child in parent.children() {
        if child
            .element_core()
            .is_some_and(|core| core.style_flags() & ELEMENT_STYLE_USES_TREE_COUNTING_FUNCTION != 0)
        {
            record_published_style_to_recompute(main_thread, child);
        }
    }
}

/// Counts the children again that changed beside the transaction that flew, behind the writes made beside it.
pub(crate) fn restyle_children_changed_beside_flown_transaction(main_thread: &MainThread<'_>, document: NodeRef) {
    let parents = sheet_input::host_of(document)
        .engine_memo()
        .parents_whose_children_changed_beside_flown_transaction
        .take();
    for parent in parents {
        if let Some(parent) = node_for_style_node(document, parent.raw()) {
            restyle_children_reading_sibling_position(main_thread, parent);
        }
    }
}

pub(crate) fn invalidate_descendant_styles_depending_on_style_container_query(
    main_thread: &MainThread<'_>,
    element: NodeRef,
) {
    let has_style_flag = |node: NodeRef, flag| node.element_core().is_some_and(|core| core.style_flags() & flag != 0);
    // Only an element some style container query resolved against can be what a dependent under it
    // was asking about, and most documents have no style container queries at all.
    if !has_style_flag(element, ELEMENT_STYLE_IS_STYLE_QUERY_CONTAINER) {
        return;
    }
    for_each_shadow_including_descendant(element, &mut |node| {
        if has_style_flag(node, ELEMENT_STYLE_DEPENDS_ON_STYLE_CONTAINER_QUERY)
            && let Some((host, style_node)) = host_of(main_thread, node).zip(node.style_node_id())
        {
            let change = StyleChange::RecordContainerQueryInput { node: style_node };
            queue_change_of_document(host, node.document(), change);
        }
    });
}

/// https://drafts.csswg.org/css-anchor-position-1/#determining
// Update the anchor name registry when anchor-name changes, from whichever record the element installs.
fn update_anchor_name_registry(main_thread: &MainThread<'_>, element: NodeRef, old_style: Option<&Arc<Record>>) {
    if !element.is_connected() {
        return;
    }
    let root = element.root();
    let old_names = old_style.map_or_else(Vec::new, |style| anchor_name_map::anchor_names(style.computed_values()));
    for name in &old_names {
        anchor_name_map::unregister(element, root, name);
    }
    let new_names = anchor_name_map::anchor_names_of_installed_style(main_thread, element);
    let element_has_anchor_names = !new_names.is_empty();
    for name in new_names {
        anchor_name_map::register(element, root, name);
    }

    // Anchor names that vanish here become invisible to the partial relayout planner's
    // subtree check, while positioned boxes anywhere may hold geometry resolved against them.
    if !old_names.is_empty() && !element_has_anchor_names {
        record_partial_relayout_escape(main_thread, element, "AnchorNamesUnregisteredByStyleChange");
    }
}

/// What the container conditions the style engine decided for the record read of the containers.
pub(crate) fn record_engine_container_query_effects(
    main_thread: &mut MainThread<'_>,
    read: &BegunRead,
    element: NodeRef,
) {
    let document = element.document();
    let Some(style_node) = element.style_node_id() else {
        return;
    };
    let taken = {
        let host = host_of(main_thread, element).expect("a document with style nodes has a style engine");
        take_container_effects(host, read, style_node)
    };
    let set_needs_container_query_evaluation_after_layout = |main_thread: &MainThread<'_>, container: NodeRef| {
        queue_style_change(
            main_thread,
            element,
            StyleChange::NoteSizeContainerNeedsEvaluationAfterLayout {
                node: container.style_node_id(),
            },
        );
    };
    for &(node, kind) in &taken.effects {
        let Some(container) = node_for_style_node(document, node.raw()).filter(|node| node.is_element()) else {
            continue;
        };
        match kind {
            ContainerEffectKind::SizeContainerUsage => set_is_size_query_container(main_thread, container),
            // A style query's value may resolve against the root, as `style(--length: 10rem)` does.
            ContainerEffectKind::StyleContainerUsage => {
                set_is_style_query_container(container);
                if let Some(root) = document_element(document) {
                    set_is_style_query_container(root);
                }
            }
            ContainerEffectKind::ScrollStateContainerUsage => scroll_state_container_queried(main_thread, container),
            ContainerEffectKind::NeedsEvaluationAfterLayout => {
                if !layout_is_up_to_date(document) {
                    set_needs_container_query_evaluation_after_layout(main_thread, container);
                }
            }
            // A running partial relayout reports layout as up to date, but a container with no box yet still needs the
            // post-layout evaluation, which routes the follow-up pass to the full layout that sizes the container.
            ContainerEffectKind::UnitsNeedEvaluationAfterLayout => {
                if !layout_is_up_to_date(document) || is_running_update_layout(document) {
                    set_needs_container_query_evaluation_after_layout(main_thread, container);
                }
            }
            ContainerEffectKind::SubjectViewportDependency => set_style_depends_on_viewport_metrics(element),
        }
    }
    if taken.depends_on_size {
        set_style_depends_on_size_container_query(main_thread, element);
    }
    if taken.depends_on_style {
        set_style_flag(element, ELEMENT_STYLE_DEPENDS_ON_STYLE_CONTAINER_QUERY);
    }
}

// NB: The render side noted that the element holds the record as it published it, so the swap tells it nothing, but
//     where the installation cleared the element's styles before, which the render side learns after the swap. The
//     generations of the element's ancestors move with its main-side effects, as only those move what an animation
//     reads of the subtree beside its own element.
pub(crate) fn note_subtree_style_moved(element: NodeRef) {
    let host = sheet_input::host_of(element.document());
    let generation = host.engine_memo().style_computer.subtree_style_generation_for_move();
    set_subtree_style_generation(element, generation);
}

fn cancel_css_animations_and_transitions(_: &mut MainThread<'_>, element: NodeRef) {
    // SAFETY: The element is live.
    unsafe { web_dom_element_cancel_css_animations_and_transitions(element) };
}

fn cancel_css_animations_and_transitions_of(_: &mut MainThread<'_>, element: NodeRef, pseudo_element: u8) {
    // SAFETY: The element is live.
    unsafe { web_dom_element_cancel_css_animations_and_transitions_of(element, pseudo_element) };
}

/// Swaps in the style record the render side installed for the element, or for one of its synthetic pseudo-elements, in
/// its box too. The side effects of the move are left to [`apply_style_main_effects`].
pub(crate) fn swap_in_style_record(
    main_thread: &mut MainThread<'_>,
    read: &BegunRead,
    element: NodeRef,
    pseudo_element: Option<u8>,
    record: Option<Arc<Record>>,
) {
    if let Some(pseudo_element) = pseudo_element {
        // NB: The compositor animations of a pseudo-element keep the values they took from its style for as long as
        //     the generation of its element stays the same.
        note_style_moved_for_animations(element);
        if let Some(record) = record {
            replace_synthetic_pseudo_element_style(
                main_thread,
                read,
                element,
                pseudo_element,
                record,
                TellStyleEngine::No,
            );
            return;
        }
        clear_synthetic_pseudo_element_style(main_thread, read, element, pseudo_element);
        // https://drafts.csswg.org/css-animations-2/#owning-element-section
        // If the display property of an element is set to none and its display value would compute to none when
        // ignoring the Transitions and Animations cascade origins, then terminate running animations with this owning
        // element.
        // NB: A pseudo-element that holds no style any more is no longer rendered, as an element under display: none
        //     is not.
        cancel_css_animations_and_transitions_of(main_thread, element, pseudo_element);
        return;
    }
    note_style_moved_for_animations(element);
    assert!(record.is_some());
    drop(replace_held_style_of_element(main_thread, element, record));
    // A new style can change the states and the text formatting the accessibility tree reports for the element.
    if element.document().document_core().accessibility_interested() {
        document_accessibility::invalidate_after_style_change(main_thread, element);
    }
    // The render side installed the record in a box it styles itself, which the box adopts.
    // On the first style installation there is usually no box yet. A frame in flight can
    // have built one since the host last heard of the element's box.
    if may_have_layout_box(element) {
        // SAFETY: The element is live.
        unsafe { web_dom_layout_node_take_installed_style(element, NO_PSEUDO_ELEMENT, read) };
    }
}

/// The pseudo-elements that a style installation has the host compose, each a bit at its kind.
#[derive(Clone, Copy)]
pub(crate) struct ComposedPseudoElements {
    pub(crate) composed: u16,
    /// Of those, the ones that owe the transition step.
    pub(crate) transition_steps: u16,
    /// The ones that were displayed before their records were swapped in, ignoring animations.
    pub(crate) displayed_before: u16,
}

/// Composes the style records swapped in for those of the element's pseudo-elements that `pseudo_elements` names:
/// applies the plan each record decides, samples the animations over it, and runs the transition step for those that owe
/// it, against the record each held before, which `before_change_styles` has in the order of
/// [`COMPUTED_PSEUDO_ELEMENTS`]. A pseudo-element that was displayed before its record was swapped in ends the CSS
/// animations and transitions it owns where the record is `display: none`.
pub(crate) fn compose_style_pseudo_element_records(
    main_thread: &mut MainThread<'_>,
    read: &BegunRead,
    application: Application<'_>,
    element: NodeRef,
    pseudo_elements: ComposedPseudoElements,
    before_change_styles: &[Option<Arc<Record>>; COMPUTED_PSEUDO_ELEMENTS.len()],
) -> StyleInvalidation {
    let mut invalidation = StyleInvalidation::default();
    for (pseudo_element, before_change) in COMPUTED_PSEUDO_ELEMENTS.into_iter().zip(before_change_styles) {
        let bit = 1u16 << pseudo_element;
        let abstract_element = AbstractElement::of_pseudo_element(element, pseudo_element);
        if pseudo_elements.composed & bit == 0 || abstract_element.installed_style(main_thread).is_none() {
            continue;
        }
        // The transition step of a pseudo-element runs where its record is installed, against the record it moved
        // away from, or its starting style where it held none.
        style_computer::compose_installed_engine_record(main_thread, read, abstract_element, before_change.clone());
        if pseudo_elements.transition_steps & bit != 0 {
            application.sample_transition_step(main_thread, abstract_element, before_change.clone());
            invalidation.merge(application.publish_transition_steps(main_thread));
        }
        // https://drafts.csswg.org/css-animations-2/#owning-element-section
        // If the display property of an element is set to none and its display value would compute to none when
        // ignoring the Transitions and Animations cascade origins, then terminate running animations with this owning
        // element.
        // NB: As for an element, this applies once the record holds the pseudo-element's animations and its transition
        //     step has run, and only as its display turns to none: a transition of display that starts from there keeps
        //     the pseudo-element displayed until it ends.
        let slot = AnimationOwnerSlot(pseudo_element + 1);
        if pseudo_elements.displayed_before & bit != 0
            && abstract_element
                .installed_style(main_thread)
                .is_none_or(display_is_none_ignoring_animations)
            && element.element_animations().is_some_and(|animations| {
                !animations.css_animations(slot).is_empty() || !animations.transitions(slot).is_empty()
            })
        {
            cancel_css_animations_and_transitions_of(main_thread, element, pseudo_element);
            // NB: The animations and transitions this terminated compose no more over the record.
            style_computer::compose_installed_engine_record(main_thread, read, abstract_element, None);
        }
    }
    apply_computed_pseudo_element_styles_to_layout_nodes_if_needed(main_thread, read, element, invalidation);
    invalidation
}

/// Performs the main-side effects of the element's move from `old_style`, if it held one, to the style record it holds,
/// which damages `invalidation`.
pub(crate) fn apply_style_main_effects(
    main_thread: &mut MainThread<'_>,
    read: &BegunRead,
    element: NodeRef,
    effects: MainEffects,
    rebuild_root: LayoutTreeRebuildRoot,
    invalidation: StyleInvalidation,
    old_style: Option<&Arc<Record>>,
) {
    let document = element.document();
    let abstract_element = AbstractElement::of_element(element);
    if effects.intersects(MainEffects::CONTAINER_EFFECTS) {
        record_engine_container_query_effects(main_thread, read, element);
    }

    // A style change that needs a relayout can change which nodes render and what generated content they have, and so
    // the accessible names that come from them. Of the changes that need just a repaint, only one that hides or shows
    // content can: Hidden content is left out of a name that comes from content.
    if document.document_core().accessibility_interested() {
        let visibility_changed = || {
            old_style.is_some_and(|old_style| {
                let style = abstract_element
                    .installed_style(main_thread)
                    .expect("the element holds the record it moved to");
                old_style.computed_values().visibility() != style.computed_values().visibility()
            })
        };
        let hides_or_shows_its_subtree =
            effects.intersects(MainEffects::DISPLAY_NONE_FLIP | MainEffects::CONTENT_VISIBILITY_HIDDEN_FLIP);
        if invalidation.needs_relayout() || hides_or_shows_its_subtree || visibility_changed() {
            document_accessibility::invalidate_node(main_thread, element);
        }
        if hides_or_shows_its_subtree {
            document_accessibility::invalidate_names_from_subtree(main_thread, element);
        }
    }

    if effects.intersects(MainEffects::CUSTOM_PROPERTIES) {
        install_custom_property_environments_of_records(main_thread, read, element, old_style.is_some());
    }

    if effects.intersects(MainEffects::ANCHOR_NAMES) {
        update_anchor_name_registry(main_thread, element, old_style);
    }

    // Root-relative units read document-global font metrics rather than inherited style.
    if effects.intersects(MainEffects::ROOT_FONT_METRICS) {
        document.document_core().bump_style_environment_version();
    }

    // Children that wait to arrive in a display:none subtree may be revealed as the element stops being display:none.
    if effects.intersects(MainEffects::REVEAL_WAITING)
        && has_children_waiting_to_arrive(element)
        && !abstract_element
            .installed_style(main_thread)
            .is_some_and(display_is_none)
    {
        record_waiting_children_may_be_revealed(element);
    }

    if effects.intersects(MainEffects::SVG_REFERENCES) {
        // The resources an SVG graphics element's `mask`, `clip-path`, `fill` and `stroke` name are published beside its
        // attributes for the layout tree build to resolve, so they follow every record the element takes.
        publish_style_references(main_thread, read, element, old_style);
    }

    if effects.intersects(MainEffects::SVG_REFERENCES | MainEffects::HOST_BOX_FACTS) && is_svg_element(element) {
        svg_element::note_paint_resource_description_may_have_changed(element);
        if effects.intersects(MainEffects::SVG_REFERENCES) {
            let style = abstract_element.held_style(main_thread);
            svg_element::update_boxes_clipped_by_enclosing_clip_path(
                main_thread,
                element,
                read,
                old_style.map(|style| &**style),
                style.as_deref(),
            );
        }
    }

    // NB: Text that follows the element takes its geometry and its own transform.
    if element.class_id().is_a(NodeClassId::SVGGeometryElement) {
        let transform = |style: &Arc<Record>| std::ptr::from_ref(style.computed_values().transform());
        let style = abstract_element.held_style(main_thread);
        if invalidation.needs_relayout() || old_style.map(transform) != style.as_ref().map(transform) {
            followed_shape_changed(main_thread, element);
        }
    }

    // https://drafts.csswg.org/scroll-animations-1/#timeline-scoping
    if effects.intersects(MainEffects::TIMELINES) {
        // SAFETY: The document is live.
        unsafe { web_dom_document_did_change_timeline_declarations(document) };
    }

    // The host styles the boxes of the element and its pseudo-elements the render side left to it.
    if effects.intersects(MainEffects::HOST_BOX_FACTS) {
        apply_computed_style_to_layout_node_if_needed(main_thread, read, element, invalidation);
        return;
    }

    if effects.intersects(MainEffects::SCROLL_SNAP) && invalidation.resnap_scroll_container {
        schedule_scroll_container_resnap(document);
    }

    if effects.intersects(MainEffects::REBUILD) {
        set_needs_layout_tree_rebuild(
            main_thread,
            read,
            element,
            LayoutTreeUpdateReason::StyleChange,
            rebuild_root,
        );
    }

    if effects.intersects(MainEffects::IMAGES) {
        if may_have_layout_box(element) {
            // SAFETY: The element is live.
            unsafe { web_dom_layout_node_attach_style_resources(element, NO_PSEUDO_ELEMENT, read) };
        }
        for pseudo_element in synthetic_pseudo_elements(element) {
            // SAFETY: As above.
            unsafe { web_dom_layout_node_attach_style_resources(element, pseudo_element, read) };
        }
    }

    if effects.intersects(MainEffects::HIGHLIGHTS)
        && invalidation.repaint_highlights
        && !invalidation.needs_layout_tree_rebuild()
    {
        repaint_highlights(main_thread, read, element);
    }
}

fn has_children_waiting_to_arrive(element: NodeRef) -> bool {
    let flags = element.cpp_flags();
    flags.has(CPP_NODE_CHILD_STYLE_ARRIVALS_WAIT) || flags.has(CPP_NODE_DESCENDANT_STYLE_ARRIVAL_PENDING)
}

fn publish_style_references(
    main_thread: &mut MainThread<'_>,
    read: &BegunRead,
    element: NodeRef,
    old_style: Option<&Arc<Record>>,
) {
    let host = layout_node_arena_host(element.document(), true).expect("a document makes its layout node arena");
    if style_references::publish_style_references(main_thread, host, element, old_style.map(|style| &**style)) {
        set_needs_layout_tree_rebuild(
            main_thread,
            read,
            element,
            LayoutTreeUpdateReason::SVGResourceReferenceChange,
            LayoutTreeRebuildRoot::SELF,
        );
    }
}

#[derive(Clone, Copy)]
pub(crate) struct DisplayNoneState {
    pub(crate) display_is_none: bool,
    pub(crate) display_ignoring_animations_is_none: bool,
}

impl DisplayNoneState {
    pub(crate) fn of(style: &Record) -> Self {
        Self {
            display_is_none: style.computed_values().display().is_none(),
            display_ignoring_animations_is_none: display_is_none_ignoring_animations(style),
        }
    }
}

pub(crate) fn display_none_state(main_thread: &MainThread<'_>, element: NodeRef) -> Option<DisplayNoneState> {
    AbstractElement::of_element(element)
        .installed_style(main_thread)
        .map(DisplayNoneState::of)
}

/// Visits `root` and the elements below it in the flat tree, where `display: none` reaches: a host's slottables are below
/// the slots they are assigned to, and not reached from the host.
fn for_each_inclusive_descendant_element_in_flat_tree(root: NodeRef, callback: &mut dyn FnMut(NodeRef)) {
    fn visit(node: NodeRef, root: NodeRef, callback: &mut dyn FnMut(NodeRef)) {
        if node.is_element() {
            if node != root && node.assigned_slot().is_some() {
                return;
            }
            callback(node);
            if is_slot(node) {
                for index in 0..slot_core(&node).assigned_nodes().len() {
                    let assigned_node = slot_core(&node).assigned_nodes().get(index);
                    if assigned_node.is_element() {
                        for_each_inclusive_descendant_element_in_flat_tree(assigned_node, callback);
                    }
                }
            }
        }
        if let Some(shadow_root) = node.shadow_root() {
            visit(shadow_root, root, callback);
        }
        // NB: The view transition tree hangs off the document element, but is no shadow tree of it.
        if node
            .parent()
            .is_some_and(|parent| parent.node_type() == NodeType::DOCUMENT_NODE)
            && let Some(view_transition_tree_root) = view_transition_tree_root(node.document())
        {
            visit(view_transition_tree_root, root, callback);
        }
        let mut child = node.first_child();
        while let Some(current) = child {
            visit(current, root, callback);
            child = current.next_sibling();
        }
    }
    visit(root, root, callback);
}

/// Terminates or resumes the animations of a subtree whose display, ignoring animations, left or entered none since
/// `before`.
pub(crate) fn apply_display_none_change(main_thread: &mut MainThread<'_>, element: NodeRef, before: DisplayNoneState) {
    let after = display_none_state(main_thread, element).expect("the element has a style");
    if before.display_ignoring_animations_is_none == after.display_ignoring_animations_is_none {
        return;
    }
    // NB: A transition that displays the element until it ends keeps the animations below it running, but not its own.
    if after.display_ignoring_animations_is_none {
        cancel_css_animations_and_transitions(main_thread, element);
    }
    // Terminates or resumes the animations of the element and of what is below it in the flat tree.
    for_each_inclusive_descendant_element_in_flat_tree(element, &mut |element| {
        play_or_cancel_animations_after_display_property_change(main_thread, element);
    });
}

/// Terminates the animations of what is below the element in the flat tree, which its animations display no more.
pub(crate) fn cancel_animations_of_hidden_flat_tree_descendants(main_thread: &mut MainThread<'_>, root: NodeRef) {
    for_each_inclusive_descendant_element_in_flat_tree(root, &mut |element| {
        if element != root {
            play_or_cancel_animations_after_display_property_change(main_thread, element);
        }
    });
}

/// Terminates or resumes the animations of the element and of what is below it in the flat tree, for a subtree that may
/// have entered the flat tree, whose animations a record that did not move has yet to plan.
pub(crate) fn settle_animations_of_flat_tree_subtree(
    main_thread: &mut MainThread<'_>,
    read: &BegunRead,
    element: NodeRef,
) {
    for_each_inclusive_descendant_element_in_flat_tree(element, &mut |element| {
        play_or_cancel_animations_after_display_property_change(main_thread, element);
        if AbstractElement::of_element(element)
            .installed_style(main_thread)
            .is_some()
        {
            style_computer::apply_settled_animation_plan(main_thread, read, AbstractElement::of_element(element));
            // The animations a slot change terminated compose no more over the record.
            style_computer::sample_installed_style_if_animated(main_thread, element);
        }
    });
}

/// Clears the style of a descendant of a display:none element, which has no box: a CSSOM read or the subtree's reveal
/// materializes it again. The style of an SVG element visible content can reference is computed again.
pub(crate) fn clear_computed_style_below_display_none(
    main_thread: &mut MainThread<'_>,
    read: &BegunRead,
    element: NodeRef,
) {
    if AbstractElement::of_element(element)
        .installed_style(main_thread)
        .is_none()
    {
        return;
    }

    // Anchor names are registered outside the style record, so unregister them before discarding the only record
    // that identifies them. Rematerializing the element's style will register its current names again.
    if element.is_connected() && anchor_name_map::unregister_names_of(main_thread, element, element.root()) {
        record_partial_relayout_escape(main_thread, element, "AnchorNamesUnregisteredByStyleChange");
    }

    // The layout tree is torn down after the style update. Keep its style alive until then without
    // retaining the record as the descendant's current computed style.
    // SAFETY: The element is live.
    unsafe { web_dom_layout_node_pin_style_record(element, NO_PSEUDO_ELEMENT, read) };
    let held_before = replace_held_style_of_element(main_thread, element, None);
    let document = element.document();
    if !is_svg_element(element) && may_name_svg_resource(held_before.as_ref()) {
        let host = layout_node_arena_host(document, true).expect("a document makes its layout node arena");
        style_references::publish_style_references(main_thread, host, element, held_before.as_deref());
    }

    // NB: SVG resources can still affect rendering when a DOM ancestor has display:none.
    //     Restore their styles in this style update, so painting never needs to materialize
    //     styles for referenced resources. The engine still holds their records and settles
    //     the reaction from them.
    if is_svg_element(element)
        && svg_element::is_referenceable_in_display_none_subtree(element)
        && let Some(style_node) = element.style_node_id()
    {
        let host = host_of(main_thread, element).expect("a document with style nodes has a style engine");
        queue_change_of_document(
            host,
            document,
            StyleChange::RecordDerivedElementStyleInput {
                node: Some(style_node),
                reaction: STYLE_REACTION_PUBLISHED_STYLE | STYLE_REACTION_RECOMPUTE_STYLE,
                inherited_style_groups: 0,
            },
        );
    }

    for pseudo_element in synthetic_pseudo_elements(element) {
        clear_synthetic_pseudo_element_style(main_thread, read, element, pseudo_element);
    }
    clear_custom_highlight_styles(element);
}

pub(super) fn clear_styles(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let read = sheet_input::host_of(element.document()).begun_read_of_script_call(forced_read());
    replace_installed_style(main_thread, read, element, None);
    for pseudo_element in synthetic_pseudo_elements(element) {
        note_subtree_style_moved(element);
        clear_synthetic_pseudo_element_style(main_thread, read, element, pseudo_element);
    }
}

/// Whether two installed styles differ in the timelines they declare by name, or the timeline names they scope.
fn timeline_declarations_differ(old_style: Option<&Arc<Record>>, new_style: Option<&Arc<Record>>) -> bool {
    let animation_values =
        |style: Option<&Arc<Record>>| style.map(|style| std::ptr::from_ref(style.computed_values().animation()));
    if animation_values(old_style) == animation_values(new_style) {
        return false;
    }
    fn declaring(style: Option<&Arc<Record>>) -> Option<&AnimationValues> {
        style
            .map(|style| style.computed_values().animation())
            .filter(|values| declare_timelines(values))
    }
    match (declaring(old_style), declaring(new_style)) {
        (None, None) => false,
        (Some(old_values), Some(new_values)) => !timeline_declarations_equal(old_values, new_values),
        _ => true,
    }
}

fn replace_installed_style(
    main_thread: &mut MainThread<'_>,
    read: &BegunRead,
    element: NodeRef,
    style: Option<Arc<Record>>,
) {
    let style_node = element.style_node_id();
    let style_record_identity = identity_of(style.as_ref());
    assert!(style_record_identity == 0 || style_node.is_some());
    let installed_identity = AbstractElement::of_element(element)
        .installed_style(main_thread)
        .map_or(0, host_record_identity);
    if installed_identity == style_record_identity {
        return;
    }
    let document = element.document();
    let held_before = replace_held_style_of_element(main_thread, element, style.clone());
    // Every new style, an animation's included, can change the states and the text formatting the accessibility tree
    // reports for the element.
    if document.document_core().accessibility_interested() {
        document_accessibility::invalidate_after_style_change(main_thread, element);
    }
    // The element holds the record it installed before until the engine takes the new one in, so the layout node reads
    // what it moves from, and everything below that compares against the old record is read from it, before the
    // element lets go of it. The engine keeps the old record until it takes the new one in.
    // SAFETY: The element is live.
    unsafe { web_dom_layout_node_take_installed_style(element, NO_PSEUDO_ELEMENT, read) };
    let was_display_none = held_before.as_deref().is_none_or(display_is_none);
    // https://drafts.csswg.org/scroll-animations-1/#timeline-scoping
    let timeline_declarations_changed = timeline_declarations_differ(held_before.as_ref(), style.as_ref());
    if let Some(style_node) = style_node {
        queue_style_change(
            main_thread,
            element,
            StyleChange::SetHeldStyleRecord {
                node: style_node,
                record: style.clone().into(),
            },
        );
    }
    // Children that wait to arrive in a display:none subtree may be revealed as the subtree's root, or an element
    // between it and them, stops being display:none.
    if has_children_waiting_to_arrive(element)
        && style.as_deref().is_some_and(|style| !display_is_none(style))
        && was_display_none
    {
        record_waiting_children_may_be_revealed(element);
    }
    // The resources an SVG graphics element's `mask`, `clip-path`, `fill` and `stroke` name are published beside its
    // attributes for the layout tree build to resolve, so they follow every record the element takes.
    // OPTIMIZATION: An SVG element that takes no record, as one that leaves the tree, publishes none, so the records it
    //               held are not read for that. A CSS box that named a mask or a clip path stops referring to it.
    let publishes_style_references = if element.class_id().is_a(NodeClassId::SVGGraphicsElement) {
        style.is_some()
    } else {
        !is_svg_element(element)
            && (may_name_svg_resource(held_before.as_ref()) || may_name_svg_resource(style.as_ref()))
    };
    if publishes_style_references {
        publish_style_references(main_thread, read, element, held_before.as_ref());
    }
    if is_svg_element(element) {
        svg_element::update_boxes_clipped_by_enclosing_clip_path(
            main_thread,
            element,
            read,
            held_before.as_deref(),
            style.as_deref(),
        );
    }
    if timeline_declarations_changed {
        // SAFETY: The document is live.
        unsafe { web_dom_document_did_change_timeline_declarations(document) };
    }
}

pub(crate) fn set_synthetic_pseudo_element_style(
    main_thread: &mut MainThread<'_>,
    read: &BegunRead,
    element: NodeRef,
    pseudo_element: u8,
    style: Option<Arc<Record>>,
) {
    note_subtree_style_moved(element);
    // NB: As for a pseudo-element's style record, see swap_in_style_record().
    note_style_moved_for_animations(element);
    match style {
        Some(style) => replace_synthetic_pseudo_element_style(
            main_thread,
            read,
            element,
            pseudo_element,
            style,
            TellStyleEngine::Yes,
        ),
        None => clear_synthetic_pseudo_element_style(main_thread, read, element, pseudo_element),
    }
}

/// `style` composes the style that `target` holds with what its animations sampled.
pub(crate) fn refresh_computed_style(
    main_thread: &mut MainThread<'_>,
    read: &BegunRead,
    target: AbstractElement,
    style: Arc<Record>,
) {
    let element = target.element;
    let Some(pseudo_element) = target.pseudo_element else {
        replace_installed_style(main_thread, read, element, Some(style));
        return;
    };
    if !target.is_synthetic_pseudo_element() {
        let referenced_element =
            referenced_element(element, pseudo_element).expect("a pseudo-element with a style has its element");
        replace_installed_style(main_thread, read, referenced_element, Some(style));
        return;
    }
    assert!(pseudo_element::installed_style(element, pseudo_element).is_some());
    replace_synthetic_pseudo_element_style(main_thread, read, element, pseudo_element, style, TellStyleEngine::Yes);
}

fn republish_clip_path_references_if_needed(
    main_thread: &mut MainThread<'_>,
    originating_element: NodeRef,
    pseudo_element: u8,
    old_style: Option<&Arc<Record>>,
    new_style: Option<&Arc<Record>>,
) {
    const BEFORE: u8 = PseudoElementType::Before as u8;
    const AFTER: u8 = PseudoElementType::After as u8;
    if !matches!(pseudo_element, BEFORE | AFTER) {
        return;
    }
    if !may_name_svg_resource(old_style) && !may_name_svg_resource(new_style) {
        return;
    }
    let host =
        layout_node_arena_host(originating_element.document(), true).expect("a document makes its layout node arena");
    let [before, after] = [BEFORE, AFTER].map(|pseudo_element| {
        AbstractElement::of_pseudo_element(originating_element, pseudo_element).held_style(main_thread)
    });
    style_references::publish_pseudo_element_clip_paths(
        main_thread,
        host,
        originating_element,
        old_style.map(|style| &**style),
        before.as_deref(),
        after.as_deref(),
    );
}

/// The style engine already knows of a style that it installed itself.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TellStyleEngine {
    No,
    Yes,
}

fn set_held_pseudo_style_record(
    main_thread: &MainThread<'_>,
    element: NodeRef,
    style_node: StyleNodeID,
    pseudo_element: u8,
    style_record: u64,
    released: Option<Arc<Record>>,
) {
    queue_style_change(
        main_thread,
        element,
        StyleChange::SetHeldPseudoStyleRecord {
            node: style_node,
            pseudo_kind: pseudo_element,
            highlight_name: Default::default(),
            style_record,
            released: released.into(),
        },
    );
}

fn replace_synthetic_pseudo_element_style(
    main_thread: &mut MainThread<'_>,
    read: &BegunRead,
    element: NodeRef,
    pseudo_element: u8,
    style: Arc<Record>,
    tell_style_engine: TellStyleEngine,
) {
    let installed_style = ensure_synthetic_pseudo_element(main_thread, element, pseudo_element);
    let style_record = host_record_identity(&style);
    let installed_identity = AbstractElement::of_pseudo_element(element, pseudo_element)
        .installed_style(main_thread)
        .map_or(0, host_record_identity);
    if installed_identity == style_record {
        return;
    }
    // The pseudo-element holds the record it installed before until the engine takes the new one in, so the layout node
    // reads what it moves from before the pseudo-element lets go of it.
    let held_before = replace_held_style(main_thread, installed_style, Some(style.clone()));
    // SAFETY: The element is live.
    unsafe { web_dom_layout_node_take_installed_style(element, pseudo_element, read) };
    if tell_style_engine == TellStyleEngine::Yes
        && let Some(style_node) = element.style_node_id()
    {
        set_held_pseudo_style_record(
            main_thread,
            element,
            style_node,
            pseudo_element,
            style_record,
            held_before.clone(),
        );
    }
    republish_clip_path_references_if_needed(main_thread, element, pseudo_element, held_before.as_ref(), Some(&style));
}

fn clear_synthetic_pseudo_element_style(
    main_thread: &mut MainThread<'_>,
    read: &BegunRead,
    element: NodeRef,
    pseudo_element: u8,
) {
    let Some(installed_style) = pseudo_element::installed_style(element, pseudo_element) else {
        return;
    };
    // SAFETY: The element is live.
    unsafe { web_dom_layout_node_pin_style_record(element, pseudo_element, read) };
    let held_before = replace_held_style(main_thread, installed_style, None);
    if held_before.is_some()
        && let Some(style_node) = element.style_node_id()
    {
        set_held_pseudo_style_record(main_thread, element, style_node, pseudo_element, 0, held_before.clone());
    }
    republish_clip_path_references_if_needed(main_thread, element, pseudo_element, held_before.as_ref(), None);
}

pub(crate) fn play_or_cancel_animations_after_display_property_change(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
) {
    // OPTIMIZATION: We don't care about animations in disconnected subtrees. This is checked first, as it is a flag of
    //               the node, while the check below asks the element's animations, which every removed element would.
    if !element.is_connected() {
        return;
    }

    // OPTIMIZATION: We don't care about elements with no CSS animations or transitions.
    if !element
        .element_animations()
        .is_some_and(|animations| animations.has_css_animations_or_transitions())
    {
        return;
    }

    // https://drafts.csswg.org/css-animations-2/#owning-element-section
    // If the display property of an element is set to none and its display value would compute to none when ignoring
    // the Transitions and Animations cascade origins, then terminate running animations with this owning element. If
    // an element has a display of none and its display value had computed to none when ignoring the Transitions and
    // Animations cascade origins, updating display to a value other than none will start all animations applied to
    // the element by the animation-name property.

    // FIXME: What does it mean that "is set to none" is separate from "would compute to none...", do we need to check
    //        the cascaded value as well?

    // AD-HOC: Other browsers also check for ancestors which meet the above criteria, so we do that as well.
    // FIXME: Do we need to open a spec issue for this?

    if has_inclusive_ancestor_hidden_by_display_none(main_thread, element) {
        cancel_css_animations_and_transitions(main_thread, element);
        return;
    }

    // SAFETY: The element is live.
    unsafe { web_dom_element_play_or_pause_css_animations(element) };
}

/// The caller takes over a reference to the store.
#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_element_custom_property_data(element: EntryNode<'_>, pseudo_element: u32) -> *const c_void {
    let (main_thread, element) = element.enter();
    AbstractElement::from_host(element, pseudo_element)
        .custom_property_data(&main_thread)
        .map_or(std::ptr::null(), |data| Arc::into_raw(data).cast())
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_dom_element_custom_property_data_is_animation_overlay(
    element: EntryNode<'_>,
    pseudo_element: u32,
) -> bool {
    let (main_thread, element) = element.enter();
    AbstractElement::from_host(element, pseudo_element).custom_property_data_is_animation_overlay(&main_thread)
}
