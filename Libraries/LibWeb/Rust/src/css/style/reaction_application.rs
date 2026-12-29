/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Applying the reactions of a style update to the elements they name.
//!
//! The engine decides what each reaction installs: the record it settled, or a record it demands now. The main thread
//! installs a record on its element, runs the element's animations and transitions, invalidates its layout, and reports
//! what the installation did, from which the engine derives the reactions of the element's children.

use super::StyleNodeID;
use super::bridge::{AnimationOverlayPublication, FfiAnimationInvalidation, MainEffects, host_record_identity};
use super::computed_style_read::{
    display_is_none_ignoring_animations, has_inclusive_ancestor_hidden_by_display_none, is_in_display_none_subtree,
};
use super::document_style::{is_in_style_stabilization_epoch, is_in_style_stabilization_feedback_epoch};
use super::engine_calls::{has_deferred_element_style_input, with_engine};
use super::index::StyleAtomID;
use super::pipeline::Record;
use super::pipeline::install::StyleInstallation;
use super::publication::PendingDemandInput;
use super::style_computer;
use super::style_invalidation::StyleInvalidation;
use super::style_nodes::node_for_style_node;
use crate::animations::element_animations::AnimationOwnerSlot;
use crate::css::computed_value_views::ComputedValuesView;
use crate::css::selector::PseudoElementType;
use crate::css::style_compute::AnimationWorkingSet;
use crate::dom::abstract_element::AbstractElement;
use crate::dom::character_data::white_space_collapse_changed;
use crate::dom::cssom_view::document_element;
use crate::dom::element::{Element, swap_in_custom_highlight_style};
use crate::dom::element_steps::run_class_computed_properties_change_steps;
use crate::dom::element_style::{
    COMPUTED_PSEUDO_ELEMENTS, ComposedPseudoElements, DisplayNoneState, apply_display_none_change,
    apply_style_main_effects, cancel_animations_of_hidden_flat_tree_descendants,
    clear_computed_style_below_display_none, compose_style_pseudo_element_records, display_none_state,
    note_subtree_style_moved, refresh_computed_style, schedule_scroll_container_resnap, set_needs_layout_tree_rebuild,
    swap_in_style_record,
};
use crate::dom::entry_node::EntryNode;
use crate::dom::layout_invalidation::{LayoutTreeUpdateReason, UPDATE_LAYOUT_DEBUG, may_have_layout_box};
use crate::dom::node::{Node, NodeCell};
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::CPP_NODE_DESCENDANT_STYLE_ARRIVAL_PENDING;
use crate::dom::node_ref::{NodeRef, RawNodeRef};
use crate::dom::slots::is_slot;
use crate::layout::layout_changes::render_state_relayout_element_after_style_change;
use crate::layout::shell_reads::layout_row_bound_shell;
use crate::render_state::{BegunRead, DocumentHost, RenderWait};
use crate::stage::MainThread;
use crate::svg::svg_element;
use std::cell::RefCell;
use std::sync::Arc;

/// A `Web::DOM::Element`, which Rust names by pointer only.
#[repr(C)]
pub struct HostElement {
    _opaque: [u8; 0],
    _not_send_or_sync: std::marker::PhantomData<*const ()>,
}

/// The host's application of style reactions to its document's elements, which Rust names by pointer only.
#[repr(C)]
pub struct HostStyleReactionApplication {
    _opaque: [u8; 0],
    _not_send_or_sync: std::marker::PhantomData<*const ()>,
}

/// The host's element held in a struct, which C++ sees as an opaque pointer: the GC plugin rejects a raw cell pointer
/// field, and a `GC::Ptr` is no C type.
#[derive(Clone, Copy)]
#[repr(transparent)]
pub struct HostElementPtr(pub *mut HostElement);

impl HostElementPtr {
    fn is_null(self) -> bool {
        self.0.is_null()
    }
}

/// The element a style node names, as the main thread holds it while it applies a reaction to it.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct FfiReactionElement {
    /// The host's element, or null where no element has the style node.
    pub element: HostElementPtr,
    pub style_node: u32,
    pub has_style: bool,
    /// Whether the style the element holds has display:none.
    pub display_none: bool,
}

impl From<Element<'_>> for FfiReactionElement {
    fn from(element: Element<'_>) -> Self {
        let style = element.installed_style();
        let node = element.node();
        Self {
            element: HostElementPtr(std::ptr::from_ref(node.cell()).cast_mut().cast()),
            style_node: node.core().style_node_id().map_or(0, StyleNodeID::raw),
            has_style: style.is_some(),
            display_none: style.is_some_and(|style| ComputedValuesView::of(&style.payloads).display().is_none()),
        }
    }
}

/// How a targeted style update of an element reads its style.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FfiStyleUpdateMode {
    /// Every element the element inherits through computes the style it owes, under display:none ancestors too.
    Normal,
    /// Only an element without style, or one that owes a style input, computes its style.
    OnlyIfNeeded,
    /// As `OnlyIfNeeded`, but a display:none ancestor stops the update: the element has no style to read.
    StopAtDisplayNone,
}

/// What a targeted style update answers a read of an element's style.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FfiTargetedStyleAnswer {
    /// The element has no style to read.
    Unstyled,
    /// The element has the style it reads.
    Styled,
    /// The element has the style it holds, if any.
    HeldStyle,
    /// The style the element reads needs a style update of its document first.
    NeedsStyleUpdate,
}

/// What the reaction passes of a style update did, for the host's counters.
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct FfiStyleReactionCounts {
    /// Whether the update had reactions to apply at all.
    pub had_reactions: bool,
    pub batch_runs: u32,
    pub reaction_elements: u32,
    pub published_reactions: u32,
    pub pass_guard_hits: u32,
    pub apply_microseconds: u64,
    /// What the update damages of the document, packed as `FfiStyleInvalidationField` names it.
    pub invalidation: u32,
}

unsafe extern "C" {
    fn web_css_run_style_update(application: *mut HostStyleReactionApplication, flown: bool);
    fn web_css_has_pending_style_update(application: *mut HostStyleReactionApplication) -> bool;
    fn web_css_note_style_update_has_reactions(application: *mut HostStyleReactionApplication);
    fn web_css_sample_animations_for_style_update(application: *mut HostStyleReactionApplication);
    fn web_css_begin_style_update_pass(application: *mut HostStyleReactionApplication, first: bool);
    #[expect(improper_ctypes, reason = "C++ holds the read opaque, by pointer")]
    fn web_css_apply_animated_style_to_layout_node(
        element: RawNodeRef,
        pseudo_element: u8,
        read: &BegunRead,
        invalidation: &FfiAnimationInvalidation,
    );
    #[expect(improper_ctypes, reason = "C++ holds the read opaque, by pointer")]
    fn web_css_repaint_layout_node_after_animated_style_change(
        element: RawNodeRef,
        pseudo_element: u8,
        read: &BegunRead,
        invalidation: u32,
    );
    fn web_css_throttled_animation_visibility_changed(document: RawNodeRef);
    #[expect(improper_ctypes, reason = "C++ holds the read opaque, by pointer")]
    fn web_css_schedule_accumulated_visual_context_update(
        element: RawNodeRef,
        pseudo_element: u8,
        read: &BegunRead,
        structure: bool,
    );
    fn web_css_request_document_repaint(document: RawNodeRef, invalidate: DisplayListInvalidation);
}

/// Matches the host's `InvalidateDisplayList`.
#[derive(Clone, Copy)]
#[repr(u8)]
pub enum DisplayListInvalidation {
    No,
    PaintCommands,
    PaintCommandsAndHitTestList,
}

pub(crate) fn request_document_repaint(_: &mut MainThread<'_>, document: NodeRef, invalidate: DisplayListInvalidation) {
    // SAFETY: The document is live.
    unsafe { web_css_request_document_repaint(document, invalidate) };
}

pub(crate) fn apply_animated_style_to_layout_node(
    _: &mut MainThread<'_>,
    read: &BegunRead,
    target: AbstractElement,
    invalidation: &FfiAnimationInvalidation,
) {
    // SAFETY: The element is live.
    unsafe {
        web_css_apply_animated_style_to_layout_node(
            target.element,
            target.pseudo_element_for_host(),
            read,
            invalidation,
        );
    }
}

pub(crate) fn repaint_layout_node_after_animated_style_change(
    _: &mut MainThread<'_>,
    read: &BegunRead,
    target: AbstractElement,
    invalidation: u32,
) {
    // SAFETY: The element is live.
    unsafe {
        web_css_repaint_layout_node_after_animated_style_change(
            target.element,
            target.pseudo_element_for_host(),
            read,
            invalidation,
        );
    }
}

pub(crate) fn schedule_accumulated_visual_context_update(
    _: &mut MainThread<'_>,
    read: &BegunRead,
    target: AbstractElement,
    structure: bool,
) {
    // SAFETY: The element is live.
    unsafe {
        web_css_schedule_accumulated_visual_context_update(
            target.element,
            target.pseudo_element_for_host(),
            read,
            structure,
        );
    }
}

fn apply_element_style_invalidation_after_style_change(
    main_thread: &mut MainThread<'_>,
    read: &BegunRead,
    element: NodeRef,
    invalidation: StyleInvalidation,
) {
    let document = element.document();
    if invalidation.updates_visual_contexts() {
        let structure = invalidation.rebuilds_visual_contexts();
        schedule_accumulated_visual_context_update(main_thread, read, AbstractElement::of_element(element), structure);
    }

    if invalidation.resnap_scroll_container {
        schedule_scroll_container_resnap(document);
    }

    let host = style_engine_host(&document);
    let style_node = element.style_node_id();
    let abstract_element = AbstractElement::of_element(element);
    // The render state installed the element's record in its box ahead of this install, and marked the relayout, or the
    // layout tree rebuild, the move asks for, which a frame's layout round, or the host's next one, runs.
    let installed_by_render_state = style_node.is_some_and(|style_node| {
        let style_record = abstract_element
            .installed_style(main_thread)
            .map_or(0, host_record_identity);
        host.render_state_installed(style_node, style_record)
    });
    let has_layout_arena = host.host_tables().has_layout_arena();
    // NB: A read of the style of an element below one that is not displayed installs it with no box to move, and leaves
    //     layout as it was for what reads it next.
    if !installed_by_render_state
        && abstract_element
            .element_to_inherit_style_from(main_thread)
            .and_then(|parent| parent.installed_style(main_thread))
            .is_some_and(is_in_display_none_subtree)
        && !(has_layout_arena
            && style_node.is_some_and(|style_node| !layout_row_bound_shell(host, read, style_node.raw()).is_null()))
    {
        return;
    }
    if has_layout_arena && invalidation.needs_relayout() && !installed_by_render_state {
        if UPDATE_LAYOUT_DEBUG {
            ak::dbgln!("NEED LAYOUT StyleChange");
        }
        // A relayout marks the element's box. The document element and body can also
        // change what propagates to the viewport even when they have no box.
        if may_have_layout_box(element)
            || document_element(document) == Some(element)
            || element.class_id().is_a(NodeClassId::HTMLBodyElement)
        {
            render_state_relayout_element_after_style_change(
                host,
                style_node.map_or(0, StyleNodeID::raw),
                invalidation.needs_layout_tree_rebuild(),
            );
        }
        request_document_repaint(main_thread, document, DisplayListInvalidation::No);
    }
    if invalidation.needs_layout_tree_rebuild() {
        if installed_by_render_state {
            // NB: The layout tree build the render state marked is a rendering update's to run.
            request_document_repaint(main_thread, document, DisplayListInvalidation::No);
        } else {
            set_needs_layout_tree_rebuild(
                main_thread,
                read,
                element,
                LayoutTreeUpdateReason::StyleChange,
                invalidation.layout_tree_rebuild_root(),
            );
        }
    } else if invalidation.white_space_collapse_changed {
        white_space_collapse_changed(main_thread, element);
    }
}

/// No style update samples the animations of an element that is not displayed, nor those of its pseudo-elements. A read
/// below it samples them for itself, over the styles they hold.
fn sample_undisplayed_animations_for_read(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let targets = std::iter::once(AbstractElement::of_element(element)).chain(
        COMPUTED_PSEUDO_ELEMENTS
            .into_iter()
            .map(|pseudo_element| AbstractElement::of_pseudo_element(element, pseudo_element)),
    );
    for target in targets {
        if target.installed_style(main_thread).is_none()
            || (!style_computer::has_animations_to_compose(main_thread, target)
                && !style_computer::composes_animations(main_thread, target))
        {
            continue;
        }
        if has_inclusive_ancestor_hidden_by_display_none(main_thread, element) {
            style_computer::sample_installed_style(main_thread, target);
        }
    }
}

struct SampledTransitionStep {
    style_node: u32,
    pseudo_element: Option<u8>,
    working_set: AnimationWorkingSet,
}

#[derive(Clone, Copy)]
pub(crate) struct Application<'a> {
    document: NodeRef,
    host: &'a DocumentHost,
    read: &'a BegunRead,
    host_application: *mut HostStyleReactionApplication,
    transitions: &'a RefCell<Vec<SampledTransitionStep>>,
}

impl Application<'_> {
    fn node(self, style_node: u32) -> Option<NodeRef> {
        node_for_style_node(self.document, style_node).filter(|node| node.is_element())
    }

    fn element(self, main_thread: &MainThread<'_>, style_node: u32) -> Option<FfiReactionElement> {
        self.node(style_node)?
            .read(main_thread)
            .as_element()
            .map(FfiReactionElement::from)
    }

    pub(crate) fn sample_transition_step(
        self,
        main_thread: &mut MainThread<'_>,
        target: AbstractElement,
        before_change: Option<Arc<Record>>,
    ) {
        let working_set = style_computer::sample_transition_step_for_installed_record(
            main_thread,
            self.host,
            self.read,
            target,
            before_change,
        );
        if let Some(working_set) = working_set {
            self.transitions.borrow_mut().push(SampledTransitionStep {
                style_node: target.element.style_node_id().map_or(0, StyleNodeID::raw),
                pseudo_element: target.pseudo_element,
                working_set,
            });
        }
    }

    /// The target of `step`, whose element stays in the document while the style update runs.
    fn target_of(self, step: &SampledTransitionStep) -> AbstractElement {
        AbstractElement {
            element: self
                .node(step.style_node)
                .expect("an element whose transition step was sampled has a style node"),
            pseudo_element: step.pseudo_element,
        }
    }

    pub(crate) fn publish_transition_steps(self, main_thread: &mut MainThread<'_>) -> StyleInvalidation {
        let mut invalidation = StyleInvalidation::default();
        let steps = self.transitions.take();
        if steps.is_empty() {
            return invalidation;
        }
        let publications = style_computer::publish_sampled_animation_overlays(
            main_thread,
            self.host,
            self.read,
            self.document,
            steps.iter().map(|step| (self.target_of(step), &step.working_set)),
        );
        for (step, publication) in steps.iter().zip(publications) {
            let target = self.target_of(step);
            invalidation.merge(self.install_transition_step(main_thread, target, publication));
        }
        invalidation
    }

    fn install_transition_step(
        self,
        main_thread: &mut MainThread<'_>,
        target: AbstractElement,
        publication: AnimationOverlayPublication,
    ) -> StyleInvalidation {
        let element = target.element;
        let style = publication
            .record
            .expect("the engine holds the record a transition step was sampled over");
        refresh_computed_style(main_thread, self.read, target, style);
        apply_animated_style_to_layout_node(main_thread, self.read, target, &publication.invalidation);
        let invalidation = StyleInvalidation::unpack(publication.invalidation.invalidation);
        if target.pseudo_element.is_none() {
            if element.class_id().is_a(NodeClassId::SVGElement) {
                svg_element::note_paint_resource_description_may_have_changed(element);
            }
            apply_element_style_invalidation_after_style_change(main_thread, self.read, element, invalidation);
        }
        invalidation
    }

    /// A targeted update of `node`: the engine computes the record it demands for the element now, which is installed
    /// as a style update's records are. Answers whether the engine could: where it could not, the element keeps what it
    /// holds until the next style update. Where the record would read an input the next transaction has yet to take, it
    /// answers that input, and the host runs a style update first.
    fn demand(
        self,
        main_thread: &mut MainThread<'_>,
        node: StyleNodeID,
        invalidation: &mut StyleInvalidation,
    ) -> Result<bool, PendingDemandInput> {
        let Some(installation) = with_engine(self.read, self.host, |engine| engine.demand_installation(node))? else {
            return Ok(false);
        };
        self.install_styles(main_thread, &installation, invalidation);
        with_engine(self.read, self.host, |engine| {
            for &record in &installation.pinned_records {
                engine.unpin_layout_style_record(record);
            }
        });
        Ok(true)
    }
}

struct StyleSwapsInOrder<'a> {
    application: Application<'a>,
    installation: &'a StyleInstallation,
    may_have_later_passes: bool,
    next_swap: usize,
}

impl StyleSwapsInOrder<'_> {
    /// Swaps in the styles up to the swap `end`, each element's at once.
    fn swap_in_until(&mut self, main_thread: &mut MainThread<'_>, end: usize, mut first_element: Option<NodeRef>) {
        let swaps = &self.installation.swaps[..end];
        while let Some(swap) = swaps.get(self.next_swap) {
            let style_node = swap.style_node;
            // An element's effects already found it to read the style it is moving from.
            let element = first_element
                .take()
                .filter(|element| element.style_node_id().map_or(0, StyleNodeID::raw) == style_node)
                .or_else(|| self.application.connected_element(style_node));
            let held_before = element
                .filter(|_| self.may_have_later_passes)
                .and_then(|element| AbstractElement::of_element(element).held_style(main_thread));
            while let Some(swap) = swaps.get(self.next_swap).filter(|swap| swap.style_node == style_node) {
                self.next_swap += 1;
                let Some(element) = element else {
                    continue;
                };
                let pseudo_element = swap.pseudo_kind();
                if pseudo_element == Some(PseudoElementType::Highlight as u8) {
                    swap_in_custom_highlight_style(
                        main_thread,
                        element,
                        StyleAtomID(swap.highlight_name),
                        swap.record(),
                    );
                    continue;
                }
                // A pseudo-element's transitions may start in a later pass too, from its starting style where it held no
                // style.
                if self.may_have_later_passes
                    && let Some(pseudo_element) = pseudo_element
                {
                    let target = AbstractElement::of_pseudo_element(element, pseudo_element);
                    let held_before = target.held_style(main_thread);
                    style_computer::record_transition_baseline_for_later_passes(
                        main_thread,
                        target,
                        held_before.clone(),
                    );
                }
                swap_in_style_record(
                    main_thread,
                    self.application.read,
                    element,
                    pseudo_element,
                    swap.record(),
                );
            }
            // A later pass of this style update may start the element's transitions, against the style the element held
            // before the update rather than this record, or from its starting style where it held none.
            if self.may_have_later_passes
                && let Some(element) = element
            {
                let target = AbstractElement::of_element(element);
                let moved = target.installed_style(main_thread).map(std::ptr::from_ref)
                    != held_before.as_ref().map(Arc::as_ptr);
                if moved {
                    style_computer::record_transition_baseline_for_later_passes(
                        main_thread,
                        target,
                        held_before.clone(),
                    );
                }
            }
        }
    }
}

/// A style update applies at most this many passes of reactions that publish new style, beyond which it stops: a
/// style change that keeps feeding back into itself would never settle.
const MAX_STYLE_UPDATE_PASSES: u32 = 8;

impl Application<'_> {
    /// Takes the next style update of the host's update_style(), the one computed beside the event loop first where it
    /// drains it, and answers the style installation the render side made of it, to swap in.
    fn take_transaction(self, flown: bool) -> StyleInstallation {
        // SAFETY: The host lends its application for the call that updates the style.
        unsafe { web_css_run_style_update(self.host_application, flown) };
        self.host.take_transaction_installation().unwrap_or_default()
    }

    /// Swaps in the styles of a style installation, which the render side installed in the layout arena, and performs
    /// the main-side effects of the elements whose styles move where they have any. Both are in tree order, and each
    /// element's effects follow its swaps, which they name: an element's effects can clear the styles of its descendants,
    /// which they name too, and whose swaps come after them. What the moves damage is merged into `invalidation`.
    fn install_styles(
        self,
        main_thread: &mut MainThread<'_>,
        installation: &StyleInstallation,
        invalidation: &mut StyleInvalidation,
    ) {
        let style_computer = &self.host.engine_memo().style_computer;
        style_computer.begin_style_installation();
        self.swap_in_styles_and_perform_effects(main_thread, installation, invalidation);
        style_computer.end_style_installation();
        crate::html::inertness::update_modal_visibility(main_thread, self.document);
        self.update_shadow_trees_of_form_controls(main_thread, installation);

        // The render side noted the boxes whose visual contexts the moves change, which the document updates ahead of
        // its next paint.
        let document_damage = StyleInvalidation::unpack(installation.document_damage);
        if self.host.host_tables().has_layout_arena()
            && (document_damage.updates_visual_contexts() || document_damage.needs_stacking_context_tree_rebuild())
        {
            self.host.paint_preparation().visual_contexts_need_update.set(true);
        }
    }

    /// Has the form controls that `installation` gave a style bring their shadow trees in line with it.
    ///
    /// This writes style attributes and can create elements, which are the input of the next style update. So it waits
    /// until the whole installation is in: The starting style of an element installed later is read with none of that
    /// pending.
    fn update_shadow_trees_of_form_controls(self, main_thread: &mut MainThread<'_>, installation: &StyleInstallation) {
        for effects in &installation.effects {
            if !effects.effects.intersects(MainEffects::FORM_CONTROL) {
                continue;
            }
            if let Some(element) = self.connected_element(effects.style_node)
                && element.class_id().is_a(NodeClassId::HTMLElement)
                && AbstractElement::of_element(element)
                    .installed_style(main_thread)
                    .is_some()
            {
                run_class_computed_properties_change_steps(main_thread, element);
            }
        }
    }

    fn connected_element(self, style_node: u32) -> Option<NodeRef> {
        self.node(style_node)
            .filter(|element| element.is_connected() && element.document() == self.document)
    }

    fn swap_in_styles_and_perform_effects(
        self,
        main_thread: &mut MainThread<'_>,
        installation: &StyleInstallation,
        invalidation: &mut StyleInvalidation,
    ) {
        let Self {
            document, host, read, ..
        } = self;
        let may_have_later_passes =
            is_in_style_stabilization_epoch(document) || is_in_style_stabilization_feedback_epoch(document);
        if may_have_later_passes {
            style_computer::make_room_for_transition_baselines(document, host, installation.swaps.len());
        }
        let mut swaps = StyleSwapsInOrder {
            application: self,
            installation,
            may_have_later_passes,
            next_swap: 0,
        };

        // NB: No element holds children waiting to arrive where the document has none below it.
        let ignored_effects = match document.cpp_flags().has(CPP_NODE_DESCENDANT_STYLE_ARRIVAL_PENDING) {
            true => MainEffects::NONE,
            false => MainEffects::REVEAL_WAITING,
        };
        for element_effects in &installation.effects {
            let main_effects = element_effects.effects.without(ignored_effects);
            let has = |effect| main_effects.intersects(effect);
            // NB: The swaps of an element with nothing else to do come with the next element's that has.
            if main_effects == MainEffects::NONE && element_effects.pseudo_elements_composed == 0 {
                continue;
            }
            let changes_subtree =
                has(MainEffects::DISPLAY_NONE_FLIP | MainEffects::CLEAR_HIDDEN_DESCENDANTS | MainEffects::REBUILD)
                    || element_effects.pseudo_elements_composed != 0;
            if changes_subtree || has(MainEffects::ANIMATION_PLAN) {
                invalidation.merge(self.publish_transition_steps(main_thread));
            }
            swaps.swap_in_until(main_thread, element_effects.swaps_begin as usize, None);
            let element = self.connected_element(element_effects.style_node);
            // https://drafts.csswg.org/css-transitions-1/#starting
            // The transition step compares the style the element held before its swaps with the record they install, so
            // the record it held has to outlive its replacement until the step has read it. A step toward a record that
            // declares no transitions still ends the ones the element runs. An element running transitions has
            // animations, which the main thread composes.
            // An element without a style to start transitions from starts them from its starting style.
            let owes_a_transition_step = has(MainEffects::ANIMATED)
                && element.is_some_and(|element| {
                    has(MainEffects::TRANSITION_STEP)
                        || element
                            .element_animations()
                            .is_some_and(|animations| !animations.transitions(AnimationOwnerSlot(0)).is_empty())
                });
            let needs_baseline =
                owes_a_transition_step || (has(MainEffects::ANIMATED) && is_in_style_stabilization_epoch(document));
            let held_before_swaps = element
                .filter(|_| needs_baseline)
                .and_then(|element| AbstractElement::of_element(element).held_style(main_thread));
            // Only pseudo-elements composed on the main thread read the previous styles.
            let mut pseudo_element_before_change = [const { None }; COMPUTED_PSEUDO_ELEMENTS.len()];
            let mut pseudo_elements = ComposedPseudoElements {
                composed: element_effects.pseudo_elements_composed,
                transition_steps: element_effects.pseudo_element_transition_steps,
                displayed_before: 0,
            };
            if let Some(element) = element
                && pseudo_elements.composed != 0
            {
                // The pseudo-elements that are displayed before their swaps, ignoring animations: one that no longer is
                // after them ends the animations it owns.
                let has_css_animations_or_transitions = element
                    .element_animations()
                    .is_some_and(|animations| animations.has_css_animations_or_transitions());
                for (pseudo_element, before_change) in COMPUTED_PSEUDO_ELEMENTS
                    .into_iter()
                    .zip(&mut pseudo_element_before_change)
                {
                    let abstract_element = AbstractElement::of_pseudo_element(element, pseudo_element);
                    let bit = 1u16 << pseudo_element;
                    if pseudo_elements.transition_steps & bit != 0 {
                        *before_change = abstract_element.held_style(main_thread);
                    }
                    if has_css_animations_or_transitions
                        && abstract_element
                            .installed_style(main_thread)
                            .is_some_and(|style| !display_is_none_ignoring_animations(style))
                    {
                        pseudo_elements.displayed_before |= bit;
                    }
                }
            }
            // The effects compare the record the element moves to with the one it moves from, which the installation pins
            // while it applies.
            let old_style = element_effects.old_record();
            swaps.swap_in_until(main_thread, element_effects.swaps_end as usize, element);

            let Some(element) = element else {
                continue;
            };
            let abstract_element = AbstractElement::of_element(element);
            if abstract_element.installed_style(main_thread).is_none() {
                continue;
            }
            note_subtree_style_moved(element);
            let element_invalidation = StyleInvalidation::unpack(element_effects.damage());
            // A change of the element's display applies once the record holds the element's animations and its transition
            // step has run.
            let display_none_before = old_style
                .as_deref()
                .filter(|_| has(MainEffects::DISPLAY_NONE_FLIP))
                .map(DisplayNoneState::of);
            apply_style_main_effects(
                main_thread,
                read,
                element,
                main_effects,
                element_effects.rebuild_root,
                element_invalidation,
                old_style.as_ref(),
            );
            if has(MainEffects::HOST_BOX_FACTS) {
                apply_element_style_invalidation_after_style_change(main_thread, read, element, element_invalidation);
            }
            // https://drafts.csswg.org/css-transitions-2/#defining-before-change-style
            // The host composes the element's animations over the record it installed, and its pseudo-elements, which
            // inherit the composition, after it.
            if has(MainEffects::ANIMATED) {
                if has(MainEffects::ANIMATION_PLAN) {
                    style_computer::apply_settled_animation_plan(main_thread, read, abstract_element);
                }

                // NB: The record the element moves from can be one the engine kept for it while the host held none, or
                //     only one below display: none, as for an element displayed again below its ancestor.
                let in_style_stabilization_epoch = is_in_style_stabilization_epoch(document);
                if in_style_stabilization_epoch {
                    style_computer::record_transition_stabilization_baseline(
                        main_thread,
                        abstract_element,
                        held_before_swaps.clone(),
                    );
                }

                // OPTIMIZATION: A transition step with no animations to sample can publish only one
                //               composition, so there is nothing to settle. Where the engine decided
                //               the step from the records alone, collect the samples of leaves whose
                //               composition no descendant or pseudo-element can read in this pass.
                let sample_animations = style_computer::has_animations_to_compose(main_thread, abstract_element);
                let batch = in_style_stabilization_epoch
                    && has(MainEffects::DECIDED_TRANSITION_STEP)
                    && !sample_animations
                    && !abstract_element.custom_property_data_is_animation_overlay(main_thread)
                    && !changes_subtree
                    && element.class_id().is_a(NodeClassId::HTMLElement)
                    && element.shadow_root().is_none()
                    && !element.children().any(|child| child.is_element())
                    && !is_slot(element);
                if !batch {
                    invalidation.merge(self.publish_transition_steps(main_thread));
                    let node = element.style_node_id().expect("a composition settles for an element");
                    with_engine(read, host, |engine| engine.begin_composition_settling(node));
                }
                if sample_animations {
                    style_computer::sample_installed_style(main_thread, abstract_element);
                } else {
                    style_computer::stop_publishing_animated_custom_properties(main_thread, read, abstract_element);
                }
                if owes_a_transition_step {
                    self.sample_transition_step(main_thread, abstract_element, held_before_swaps.clone());
                }
                if !batch {
                    invalidation.merge(self.publish_transition_steps(main_thread));
                    with_engine(read, host, |engine| engine.end_composition_settling());
                }
            }
            // The host composes the records swapped in for the element's pseudo-elements that owe the plan of their
            // animations or the transition step, or whose element has animations, as it composes those it settles.
            if pseudo_elements.composed != 0 {
                invalidation.merge(compose_style_pseudo_element_records(
                    main_thread,
                    read,
                    self,
                    element,
                    pseudo_elements,
                    &pseudo_element_before_change,
                ));
            }
            if let Some(display_none_before) = display_none_before {
                apply_display_none_change(main_thread, element, display_none_before);
                // The animations and transitions the change terminated compose no more over the record.
                style_computer::sample_installed_style_if_animated(main_thread, element);
            }
            // The render side decided whether the element's descendants hold styles while it is hidden, and which of them
            // do: those it found below the element in the tree the transaction was computed from. That can be another
            // tree than the document's now, where a write made beside a transaction that flew moved an element in it.
            if has(MainEffects::CLEAR_HIDDEN_DESCENDANTS) {
                let cleared_descendants = &installation.cleared_descendants[element_effects.cleared_descendants_begin
                    as usize
                    ..element_effects.cleared_descendants_end as usize];
                // The descendants of an element that its animations display over a record that is not displayed, as a
                // transition of display does until it ends, keep their boxes, and the styles that their transitions start
                // from.
                let display_none_after = display_none_state(main_thread, element).expect("the element has a style");
                let keeps_descendant_styles = !display_none_after.display_is_none;
                // apply_display_none_change() cancels the animations below where the element's own display: none came or
                // went.
                let own_display_none_changed = display_none_before.is_some_and(|before| {
                    before.display_ignoring_animations_is_none != display_none_after.display_ignoring_animations_is_none
                });
                if !keeps_descendant_styles && !own_display_none_changed {
                    cancel_animations_of_hidden_flat_tree_descendants(main_thread, element);
                }
                for &style_node in cleared_descendants {
                    let Some(descendant) = self.connected_element(style_node) else {
                        continue;
                    };
                    if keeps_descendant_styles {
                        let node = descendant.style_node_id().expect("a kept style is an element's");
                        let record = AbstractElement::of_element(descendant).held_style(main_thread);
                        with_engine(read, host, |engine| engine.keep_descendant_style(node, record));
                    } else {
                        clear_computed_style_below_display_none(main_thread, read, descendant);
                    }
                }
            }
            if has(MainEffects::VISIBILITY_FLIP) {
                // SAFETY: The document is live.
                unsafe { web_css_throttled_animation_visibility_changed(document) };
            }
        }
        invalidation.merge(self.publish_transition_steps(main_thread));
        swaps.swap_in_until(main_thread, installation.swaps.len(), None);

        let document_invalidation = StyleInvalidation::unpack(installation.document_damage);
        if document_invalidation.updates_visual_contexts()
            || document_invalidation.needs_stacking_context_tree_rebuild()
        {
            request_document_repaint(main_thread, document, DisplayListInvalidation::No);
        }
        if document_invalidation.needs_repaint() {
            let invalidate = match document_invalidation.invalidates_hit_test_display_list() {
                true => DisplayListInvalidation::PaintCommandsAndHitTestList,
                false => DisplayListInvalidation::PaintCommands,
            };
            request_document_repaint(main_thread, document, invalidate);
        }
        invalidation.merge(document_invalidation);
    }

    fn has_pending_transaction(self) -> bool {
        // SAFETY: As above.
        unsafe { web_css_has_pending_style_update(self.host_application) }
    }

    /// Whether the update takes another transaction. One that drains a transaction that flew leaves what the host
    /// published meanwhile, with what it published beside the transaction, to the next update.
    fn takes_another_transaction(self) -> bool {
        // NB: Asking for a pending transaction can publish what the host wrote, so what is held is checked after it.
        self.has_pending_transaction() && !self.host.holds_publication_of_style_drain()
    }
}

/// Applies the reactions of the style updates of one update_style(), from the first, computed beside the event
/// loop where it drains one, until the reactions they feed back settle. Each pass applies one transaction's
/// reactions, closed over the elements they inherit through, and the consequences produced while applying them become
/// the next transaction.
fn update_style(
    main_thread: &mut MainThread<'_>,
    application: Application<'_>,
    drains_flown_transaction: bool,
) -> FfiStyleReactionCounts {
    let mut invalidation = StyleInvalidation::default();
    let mut counts = FfiStyleReactionCounts::default();
    let mut taken = application.take_transaction(drains_flown_transaction);
    let is_empty = |installation: &StyleInstallation| installation.swaps.is_empty() && installation.effects.is_empty();
    // SAFETY: The host lends its application for the call that updates the style.
    unsafe {
        if !is_empty(&taken) {
            web_css_note_style_update_has_reactions(application.host_application);
        }
        web_css_sample_animations_for_style_update(application.host_application);
    }
    if is_empty(&taken) && application.takes_another_transaction() {
        taken = application.take_transaction(false);
    }
    // SAFETY: As above.
    unsafe { web_css_begin_style_update_pass(application.host_application, true) };
    if is_empty(&taken) {
        return counts;
    }
    counts.had_reactions = true;

    let mut style_update_passes = 0;
    let mut first_pass = true;
    while !is_empty(&taken) {
        let apply_started_at = std::time::Instant::now();
        if !std::mem::take(&mut first_pass) {
            // SAFETY: As above.
            unsafe { web_css_begin_style_update_pass(application.host_application, false) };
        }
        let published_reactions = taken.swaps.len() as u32;
        if published_reactions > 0 {
            style_update_passes += 1;
            if style_update_passes > MAX_STYLE_UPDATE_PASSES {
                counts.pass_guard_hits += 1;
                // NB: The render side noted the records the installation swaps in as the host's, so they are swapped in
                //     before the update stops.
                application.install_styles(main_thread, &taken, &mut invalidation);
                counts.apply_microseconds += apply_started_at.elapsed().as_micros() as u64;
                break;
            }
        }
        counts.batch_runs += 1;
        counts.reaction_elements += published_reactions;
        application.install_styles(main_thread, &taken, &mut invalidation);
        counts.apply_microseconds += apply_started_at.elapsed().as_micros() as u64;

        // The consequences produced while installing become the next transaction in this stabilization epoch.
        taken = match application.takes_another_transaction() {
            true => application.take_transaction(false),
            false => StyleInstallation::default(),
        };
    }
    counts.invalidation = invalidation.pack();
    counts
}

fn style_engine_host(document: &NodeRef) -> &DocumentHost {
    document
        .document_core()
        .style_engine_host()
        .expect("a document whose style updates has a style engine")
}

/// Whether `LIBWEB_STYLE_SELFCHECK` asks for what `style_engine_self_check` does.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_self_check_is_enabled(host: &DocumentHost) -> bool {
    host.engine_memo().style_self_check.is_enabled()
}

/// Whether a style update that flew is yet to be checked, which an update finding nothing to do has to do.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_flown_update_awaits_self_check(host: &DocumentHost) -> bool {
    host.engine_memo().flown_update_awaits_self_check.get()
}

/// Checks what the engine holds for the host's document under `root`, its document element's style node or zero,
/// against a cold pass, as `LIBWEB_STYLE_SELFCHECK` asks, once a style update has settled.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_self_check(host: &DocumentHost, read: &BegunRead, root: u32) {
    let settings = host.engine_memo().style_self_check;
    host.engine_memo().flown_update_awaits_self_check.set(false);
    if let Some(root) = StyleNodeID::from_raw(root)
        && settings.is_enabled()
    {
        with_engine(read, host, |engine| engine.run_self_check(root, settings));
    }
}

/// Each line of what the engine holds for the host's document under `root`, its document element's style node,
/// disagrees in with a cold pass over the same inputs and with the records the host installed. For a test.
pub(crate) fn self_check_report(host: &DocumentHost, wait: impl RenderWait, root: StyleNodeID) -> Vec<String> {
    host.ask(wait, |state| state.engine_mut().self_check_report(root))
}

/// Starts tracing the passes of live style of the host's document. For a test.
pub(crate) fn begin_style_trace(host: &DocumentHost, wait: impl RenderWait) {
    host.ask(wait, |state| state.engine_mut().retained.live_counters.begin_trace());
}

/// The entries of the trace of the passes of live style of the host's document under `root`, if any, which ends the
/// trace. For a test.
pub(crate) fn take_style_trace(host: &DocumentHost, wait: impl RenderWait, root: Option<StyleNodeID>) -> Vec<u64> {
    host.ask(wait, |state| {
        let retained = &mut state.engine_mut().retained;
        let entries = root.map_or_else(Vec::new, |root| {
            retained
                .live_counters
                .trace_entries(&retained.projection, root)
                .to_vec()
        });
        retained.live_counters.end_trace();
        entries
    })
}

/// # Safety
///
/// `host_application` must be live for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn style_engine_update_style(
    document: EntryNode<'_>,
    read: &BegunRead,
    host_application: *mut HostStyleReactionApplication,
    drains_flown_transaction: bool,
) -> FfiStyleReactionCounts {
    let (mut main_thread, document) = document.enter();
    let transitions = RefCell::default();
    let application = Application {
        document,
        host: style_engine_host(&document),
        read,
        host_application,
        transitions: &transitions,
    };
    update_style(&mut main_thread, application, drains_flown_transaction)
}

/// What an inheritance chain holds, by depth from its first element.
#[derive(Default)]
struct InheritanceChainScan {
    /// The topmost element that has to compute its style: it has none, or it owes a style input.
    topmost_requiring_style: Option<usize>,
    topmost_display_none: Option<usize>,
    nearest_display_none: Option<usize>,
}

impl InheritanceChainScan {
    fn display_none_above_every_element_requiring_style(&self) -> bool {
        self.topmost_display_none.is_some_and(|display_none| {
            self.topmost_requiring_style
                .is_none_or(|requiring| display_none > requiring)
        })
    }
}

impl Application<'_> {
    /// The elements an element inherits its style through, from `first` up to the root.
    fn inheritance_chain(
        self,
        main_thread: &MainThread<'_>,
        first: FfiReactionElement,
    ) -> impl Iterator<Item = FfiReactionElement> {
        let present = |element: FfiReactionElement| (!element.element.is_null()).then_some(element);
        std::iter::successors(present(first), move |element| {
            // SAFETY: The host's element starts with its node, and is live and unchanged while it is read.
            let element = unsafe { Node::from_cell(&*element.element.0.cast::<NodeCell>(), main_thread) };
            element
                .as_element()?
                .element_to_inherit_style_from()
                .map(FfiReactionElement::from)
        })
    }

    /// Scans the chain an element inherits its style through, from `first`, where every element may owe a style
    /// input unless `may_owe_style_inputs` is false.
    fn scan_inheritance_chain(
        self,
        main_thread: &MainThread<'_>,
        first: FfiReactionElement,
        may_owe_style_inputs: bool,
    ) -> InheritanceChainScan {
        let mut scan = InheritanceChainScan::default();
        for (depth, element) in self.inheritance_chain(main_thread, first).enumerate() {
            if !element.has_style
                || (may_owe_style_inputs
                    && StyleNodeID::from_raw(element.style_node)
                        .is_some_and(|node| has_deferred_element_style_input(self.host, self.read, node)))
            {
                scan.topmost_requiring_style = Some(depth);
            }
            if element.display_none {
                scan.topmost_display_none = Some(depth);
                scan.nearest_display_none.get_or_insert(depth);
            }
        }
        scan
    }

    /// Answers a read of an element's style, whose chain of elements it inherits through starts at `first`, from the
    /// styles they hold, where neither its document nor an embedding one has style work pending.
    fn read_settled_inheritance_chain(
        self,
        main_thread: &MainThread<'_>,
        first: FfiReactionElement,
        mode: FfiStyleUpdateMode,
    ) -> FfiTargetedStyleAnswer {
        let scan = self.scan_inheritance_chain(main_thread, first, false);
        if mode == FfiStyleUpdateMode::StopAtDisplayNone && scan.display_none_above_every_element_requiring_style() {
            FfiTargetedStyleAnswer::Unstyled
        } else if scan.topmost_requiring_style.is_none() {
            FfiTargetedStyleAnswer::Styled
        } else {
            FfiTargetedStyleAnswer::NeedsStyleUpdate
        }
    }

    /// Updates the style of the chain of elements an element inherits through, from `first`: re-cascades from the
    /// rootmost element on the chain that has to compute its style back down to the element.
    fn update_style_for_inheritance_chain(
        self,
        main_thread: &mut MainThread<'_>,
        first: FfiReactionElement,
        mode: FfiStyleUpdateMode,
        embedding_document_layout_was_stale: bool,
        invalidation: &mut StyleInvalidation,
    ) -> FfiTargetedStyleAnswer {
        let scan = self.scan_inheritance_chain(main_thread, first, true);
        if mode == FfiStyleUpdateMode::StopAtDisplayNone && scan.display_none_above_every_element_requiring_style() {
            return FfiTargetedStyleAnswer::Unstyled;
        }
        // NB: The records the engine installs for a document it owns are current once the style update ran, but
        //     for those below an element that is not displayed, which no style update styles: a read in normal mode
        //     demands them again, as their inputs may have moved since they were demanded last.
        if scan.topmost_requiring_style.is_none()
            && (mode != FfiStyleUpdateMode::Normal || scan.nearest_display_none.is_none())
        {
            return FfiTargetedStyleAnswer::HeldStyle;
        }
        // NB: No style update samples the animations of an element that is not displayed. What a read below one sees of
        //     them is sampled here, from the top down, for the demands below to compute from.
        if mode == FfiStyleUpdateMode::Normal && scan.nearest_display_none.is_some() {
            let elements: smallvec::SmallVec<[NodeRef; 32]> = self
                .inheritance_chain(main_thread, first)
                .filter_map(|element| self.node(element.style_node))
                .collect();
            for element in elements.into_iter().rev() {
                sample_undisplayed_animations_for_read(main_thread, element);
            }
        }
        // Normal mode also re-cascades the target path under its display:none ancestors.
        let mut topmost_element_to_recompute = scan.topmost_requiring_style;
        if mode == FfiStyleUpdateMode::Normal && topmost_element_to_recompute.is_none() {
            topmost_element_to_recompute = scan.nearest_display_none.and_then(|depth| depth.checked_sub(1));
        }
        let topmost_element_to_recompute = match topmost_element_to_recompute {
            Some(depth) => depth,
            None if mode != FfiStyleUpdateMode::Normal && !embedding_document_layout_was_stale => {
                return FfiTargetedStyleAnswer::HeldStyle;
            }
            None => 0,
        };

        // The chain is named by style node: an element it names is looked up again as the walk reaches it.
        let chain: smallvec::SmallVec<[u32; 32]> = self
            .inheritance_chain(main_thread, first)
            .take(topmost_element_to_recompute + 1)
            .map(|element| element.style_node)
            .collect();
        for &style_node in chain.iter().rev() {
            let Some(node) = StyleNodeID::from_raw(style_node).filter(|_| self.node(style_node).is_some()) else {
                return FfiTargetedStyleAnswer::HeldStyle;
            };
            match self.demand(main_thread, node, invalidation) {
                Ok(true) => {}
                Ok(false) => return FfiTargetedStyleAnswer::HeldStyle,
                // NB: The host records inputs as it installs a record, as where it composes the element's animations,
                //     and beside its last style update. The elements below read them once a style update took them.
                Err(_) => return FfiTargetedStyleAnswer::NeedsStyleUpdate,
            }

            let display_none = self
                .element(main_thread, style_node)
                .is_some_and(|element| element.display_none);
            if display_none && mode == FfiStyleUpdateMode::StopAtDisplayNone {
                return FfiTargetedStyleAnswer::Unstyled;
            }
        }
        FfiTargetedStyleAnswer::HeldStyle
    }
}

/// Answers a read of an element's style from the styles held by the chain of elements it inherits through, from
/// `first`, where neither its document nor an embedding one has style work pending, or that it needs a style update.
///
/// # Safety
///
/// `host_application` and the element `first` names must be live for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn style_engine_read_settled_inheritance_chain(
    document: EntryNode<'_>,
    read: &BegunRead,
    host_application: *mut HostStyleReactionApplication,
    first: FfiReactionElement,
    mode: FfiStyleUpdateMode,
) -> FfiTargetedStyleAnswer {
    let (main_thread, document) = document.enter();
    let transitions = RefCell::default();
    let application = Application {
        document,
        host: style_engine_host(&document),
        read,
        host_application,
        transitions: &transitions,
    };
    application.read_settled_inheritance_chain(&main_thread, first, mode)
}

/// Updates the style of the chain of elements an element inherits through, from `first`, for a read of the element's
/// style, and answers the read, or that it needs a style update first: an element of the chain would read an input
/// the next transaction has yet to take. `invalidation` takes what the update damages of the document, packed as
/// `FfiStyleInvalidationField` names it.
///
/// # Safety
///
/// `host_application` and the element `first` names must be live for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn style_engine_update_style_for_inheritance_chain(
    document: EntryNode<'_>,
    read: &BegunRead,
    host_application: *mut HostStyleReactionApplication,
    first: FfiReactionElement,
    mode: FfiStyleUpdateMode,
    embedding_document_layout_was_stale: bool,
    invalidation: &mut u32,
) -> FfiTargetedStyleAnswer {
    let (mut main_thread, document) = document.enter();
    let transitions = RefCell::default();
    let application = Application {
        document,
        host: style_engine_host(&document),
        read,
        host_application,
        transitions: &transitions,
    };
    let mut damage = StyleInvalidation::default();
    let answer = application.update_style_for_inheritance_chain(
        &mut main_thread,
        first,
        mode,
        embedding_document_layout_was_stale,
        &mut damage,
    );
    *invalidation = damage.pack();
    answer
}
