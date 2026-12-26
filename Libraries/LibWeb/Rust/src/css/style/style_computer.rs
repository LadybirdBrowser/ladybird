/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, the SerenityOS developers.
 * Copyright (c) 2021-2026, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2024, Matthew Olsson <mattco@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::arrivals::queue_change_of_document;
use super::boundary::StyleChange;
use super::bridge::{
    AnimationOverlayPublication, AnimationOverlayPublicationInput, FfiDemandedPseudoElement, FfiRecordDemand,
    PseudoElementRecordDemand, animation_working_set_changes_installed_style, host_record_identity,
    publish_sampled_animation_overlays_in_engine, retain_host_record,
};
use super::computed_style_read::{display_is_none, has_animated_overlay, is_in_display_none_subtree};
use super::custom_property_environments::environment_identity;
use super::engine_calls::{
    EngineWrite, answer_pseudo_element_record_demand, element_custom_property_environments, queue,
    style_engine_answer_record_demand, with_engine,
};
use super::fast_hash::FastMap;
use super::index::StyleAtomID;
use super::input_types::{STYLE_REACTION_PUBLISHED_STYLE, STYLE_REACTION_RECOMPUTE_STYLE};
use super::pipeline::Record;
use super::reaction_application::{is_in_style_stabilization_epoch, is_in_style_stabilization_feedback_epoch};
use super::scope_sheets::layout_node_arena_host;
use super::sheet_input;
use super::style_nodes::node_for_style_node;
use super::{StyleNodeID, StyleRecordView, TransitionBaseline, TransitionBaselines};
use crate::animations::animation::OwningElement;
use crate::animations::animation_effect;
use crate::animations::effect::{AnimationEffectCell, EffectHandle};
use crate::animations::element_animations::{AnimationOwnerSlot, StyleEngineTarget, ensure_element_animations};
use crate::animations::ffi::{
    AnimationRoots, CssAnimationApplication, TransitionStep, adopt_lane_transitions, apply_css_animation_definitions,
    commit_provisional_transitions, describe_sampled_effects, run_transition_step,
};
use crate::animations::keyframes::ResourceContext;
use crate::animations::provisional_transitions::TransitionTarget;
use crate::animations::timeline_host::{default_document_timeline, document_animations};
use crate::animations::timeline_source::row_of;
use crate::animations::timing::TimeValueType;
use crate::css::animated_overlay::{
    animated_overlay_animates_over_record, animated_overlay_may_read_custom_properties,
};
use crate::css::animation::KeyframeStores;
use crate::css::css_pixels::FfiCssPixelRect;
use crate::css::custom_properties::{CustomPropertyRegistry, CustomPropertyStore, retain_custom_property_registry};
use crate::css::media_features::{FfiViewportSize, MediaFeatureEnvironment};
use crate::css::property_metadata::property_id;
use crate::css::style::effect_descriptions::PublishedEffect;
use crate::css::style_compute::{
    self, AnimationSampleInput, AnimationWorkingSet, CssKeyframeValues, FfiStyleComputationEnvironment,
    HostAnimationSampleOutcome, HostAnimationSampleResult, HostSampledEffects, SUBSTITUTION_MARK_ATTR,
    SUBSTITUTION_MARK_CUSTOM_FUNCTION, SUBSTITUTION_MARK_IF, finalize_animated_box_type_of,
    style_records_compute_alike, working_set_current_color,
};
use crate::css::style_value::RetainedStyleValueData;
use crate::css::transition::{FfiTransitionInput, has_matching_transition_entries};
use crate::dom::abstract_element::AbstractElement;
use crate::dom::cssom_view::{document_element, forced_read, host_of};
use crate::dom::document::current_high_resolution_time;
use crate::dom::element_style::{
    invalidate_descendant_styles_depending_on_style_container_query, record_engine_container_query_effects,
    set_style_uses_attr_css_function, set_style_uses_custom_function, set_style_uses_if_css_function,
    set_style_uses_tree_counting_function,
};
use crate::dom::entry_node::EntryNode;
use crate::dom::hooks::with_temporary_execution_context;
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::layout::node_data::NodeSlotId;
use crate::render_state::{ArenaChange, BegunRead, DocumentHost};
use crate::stage::MainThread;
use smallvec::{SmallVec, smallvec};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

#[repr(C)]
pub struct FfiTransitionStepFacts {
    pub transition_generation: u64,
    pub has_last_animation_frame_timestamp: bool,
    pub needs_animated_style_update: bool,
    pub is_in_rendering_update: bool,
}

unsafe extern "C" {
    fn web_css_custom_property_registry(document: &NodeCell) -> *const c_void;
    fn web_css_custom_property_registration_generation(document: &NodeCell) -> u64;
    fn web_css_style_stabilization_has_style_reactions(document: &NodeCell) -> bool;
    /// Answers how many times the animated custom properties of the element `style_node` names moved in the epoch.
    fn web_css_note_animated_custom_properties_moved_in_stabilization_epoch(
        document: &NodeCell,
        style_node: u32,
    ) -> u64;
    fn web_css_timeline_declarations_generation(document: &NodeCell) -> u64;
    fn web_css_last_style_update_has_starting_style_rules(document: &NodeCell) -> bool;
    fn web_css_transition_step_facts(document: &NodeCell) -> FfiTransitionStepFacts;
    fn web_css_request_frame_for_started_transitions(document: &NodeCell, needed_animated_style_update: bool);
    /// Runs `run` with the document's side of the environment that styles compute in, which lives for the call.
    fn web_css_with_style_computation_environment(
        document: &NodeCell,
        context: *mut c_void,
        run: unsafe extern "C" fn(context: *mut c_void, environment: &FfiStyleComputationEnvironment),
    );
}

fn with_style_computation_environment<R, F: FnOnce(&FfiStyleComputationEnvironment) -> R>(
    document: NodeRef,
    run: F,
) -> R {
    unsafe extern "C" fn run_once<R, F: FnOnce(&FfiStyleComputationEnvironment) -> R>(
        context: *mut c_void,
        environment: &FfiStyleComputationEnvironment,
    ) {
        // SAFETY: The context is the closure and the result below, which outlive the call.
        let (run, result) = unsafe { &mut *context.cast::<(Option<F>, Option<R>)>() };
        *result = Some((run.take().expect("the environment is lent once"))(environment));
    }
    let mut context = (Some(run), None);
    // SAFETY: The document is live, and C++ runs `run_once` with the context before it returns.
    unsafe {
        web_css_with_style_computation_environment(document.cell(), (&raw mut context).cast(), run_once::<R, F>);
    }
    context.1.expect("the environment was lent")
}

pub(super) fn custom_property_registry(document: NodeRef) -> Arc<CustomPropertyRegistry> {
    // SAFETY: The document is live, and holds its registry.
    unsafe { retain_custom_property_registry(web_css_custom_property_registry(document.cell())) }
        .expect("a document has a registry")
}

struct InheritableEnvironment {
    environment: Arc<CustomPropertyStore>,
    handed_down: HandedDown,
}

#[derive(Clone)]
enum HandedDown {
    Itself,
    Other(Option<Arc<CustomPropertyStore>>),
}

#[derive(Default)]
pub(crate) struct StyleComputer {
    style_installation_depth: Cell<u32>,
    subtree_style_generation: Cell<u64>,
    installation_subtree_style_generation: Cell<u64>,
    custom_property_environments_noted_during_installation: RefCell<FastMap<u64, Arc<CustomPropertyStore>>>,
    inheritable_custom_property_environments: RefCell<FastMap<u64, InheritableEnvironment>>,
    inheritable_custom_property_environments_generation: Cell<u64>,
    /// Whether the engine keeps a before-change style the current stabilization epoch recorded.
    transition_baselines_recorded: Cell<bool>,
    first_pass_transition_baselines: RefCell<FirstPassTransitionBaselines>,
    /// The time of the style change event of a style update outside a rendering update, which all its transitions
    /// share, with the transition generation of that update.
    style_change_event_outside_rendering: Cell<Option<(u64, f64)>>,
    style_update_depth: Cell<u64>,
    inheritance_chain_read_depth: Cell<u64>,
    /// The media features the style update under way computes styles with, or none where the document has no window.
    style_update_media_features: RefCell<Option<Option<Box<MediaFeatureEnvironment>>>>,
    viewport_environment_version: Cell<u64>,
    /// The viewport the environment resolves viewport units against.
    viewport_rect: Cell<FfiCssPixelRect>,
    style_change_generation: Cell<u64>,
    style_record_view_epoch_depth: Cell<u32>,
}

// NB: Generations come from one counter for all documents, so equal generations imply the same document.
fn next_style_change_generation() -> u64 {
    static LAST_STYLE_CHANGE_GENERATION: AtomicU64 = AtomicU64::new(0);
    LAST_STYLE_CHANGE_GENERATION.fetch_add(1, Ordering::Relaxed) + 1
}

/// The before-change styles of the epoch's first pass in the order it named them, of which the first of a target is
/// its baseline, and where that one is, for as many as a transition of the pass has had indexed.
#[derive(Default)]
struct FirstPassTransitionBaselines {
    baselines: Vec<TransitionBaseline>,
    indices: FastMap<(StyleNodeID, u8), usize>,
    indexed_count: usize,
}

impl StyleComputer {
    pub(super) fn new() -> Self {
        Self {
            style_change_generation: Cell::new(next_style_change_generation()),
            ..Self::default()
        }
    }

    fn begin_style_update(&self) {
        self.style_update_depth.set(self.style_update_depth.get() + 1);
        self.note_style_change();
    }

    fn end_style_update(&self) {
        let depth = self.style_update_depth.get();
        assert!(depth > 0);
        self.style_update_depth.set(depth - 1);
        if depth == 1 {
            self.style_update_media_features.take();
        }
    }

    fn note_style_change(&self) {
        self.style_change_generation.set(next_style_change_generation());
    }

    pub(super) fn style_change_generation(&self) -> u64 {
        self.style_change_generation.get()
    }

    fn begin_inheritance_chain_read(&self) {
        self.inheritance_chain_read_depth
            .set(self.inheritance_chain_read_depth.get() + 1);
        self.note_style_change();
    }

    fn end_inheritance_chain_read(&self) {
        let depth = self.inheritance_chain_read_depth.get();
        assert!(depth > 0);
        self.inheritance_chain_read_depth.set(depth - 1);
    }

    fn is_reading_inheritance_chain(&self) -> bool {
        self.inheritance_chain_read_depth.get() > 0
    }

    /// The size of the viewport the environment resolves viewport units against.
    pub(crate) fn viewport_size(&self) -> FfiViewportSize {
        let viewport_rect = self.viewport_rect.get();
        FfiViewportSize {
            width: viewport_rect.width.to_double(),
            height: viewport_rect.height.to_double(),
        }
    }

    fn update_viewport_rect(&self, viewport_rect: FfiCssPixelRect) {
        if self.viewport_rect.replace(viewport_rect) != viewport_rect {
            self.viewport_environment_version
                .set(self.viewport_environment_version.get() + 1);
        }
    }

    /// A style installation swaps in the styles the render side noted the elements hold as it published them, so it
    /// tells the render side only of the elements whose styles the installation cleared before swapping theirs in.
    pub(super) fn begin_style_installation(&self) {
        let depth = self.style_installation_depth.get();
        self.style_installation_depth.set(depth + 1);
        if depth == 0 {
            self.installation_subtree_style_generation
                .set(self.next_subtree_style_generation());
        }
    }

    pub(super) fn end_style_installation(&self) {
        let depth = self.style_installation_depth.get();
        assert!(depth > 0);
        self.style_installation_depth.set(depth - 1);
        if depth == 1 {
            self.custom_property_environments_noted_during_installation
                .borrow_mut()
                .clear();
        }
    }

    fn next_subtree_style_generation(&self) -> u64 {
        let generation = self.subtree_style_generation.get() + 1;
        self.subtree_style_generation.set(generation);
        generation
    }

    /// The generation an element and its ancestors take as a style below them moves: one per installation, so that a
    /// walk up from an element stops at the first ancestor another element's walk reached, and a fresh one otherwise.
    pub(crate) fn subtree_style_generation_for_move(&self) -> u64 {
        if self.style_installation_depth.get() > 0 {
            return self.installation_subtree_style_generation.get();
        }
        self.next_subtree_style_generation()
    }

    /// Whether the render side is to be told of `environment`, which it was not yet in this installation. Outside of
    /// one, it always is.
    fn custom_property_environment_needs_note(&self, environment: &Arc<CustomPropertyStore>) -> bool {
        if self.style_installation_depth.get() == 0 {
            return true;
        }
        // NB: The table holds what it names, so no other environment can take an identity it remembers.
        self.custom_property_environments_noted_during_installation
            .borrow_mut()
            .insert(environment_identity(environment), environment.clone())
            .is_none()
    }

    /// An environment nothing but the table holds is one no element is in, and the table is the only
    /// thing keeping it - and what it hands down - alive.
    pub(super) fn sweep_custom_property_environments(&self) {
        self.inheritable_custom_property_environments
            .borrow_mut()
            .retain(|_, entry| Arc::strong_count(&entry.environment) != 1);
    }
}

pub(crate) fn is_engine_custom_property_environment(host: &DocumentHost, read: &BegunRead, identity: u64) -> bool {
    identity != 0
        && with_engine(read, host, |engine| {
            engine.custom_property_environments.is_engine_made(identity)
        })
}

fn engine_environment(host: &DocumentHost, read: &BegunRead, identity: u64) -> Option<(Arc<CustomPropertyStore>, u64)> {
    if identity == 0 {
        return None;
    }
    with_engine(read, host, |engine| {
        let (store, parent) = engine.custom_property_environments.engine_environment(identity)?;
        Some((store.clone(), parent))
    })
}

pub(crate) fn optional_identity(environment: Option<&Arc<CustomPropertyStore>>) -> u64 {
    environment.map_or(0, environment_identity)
}

pub(crate) fn environment_engine_hands_down(host: &DocumentHost, read: &BegunRead, identity: u64) -> u64 {
    with_engine(read, host, |engine| {
        engine.custom_property_environments.inheritable(identity)
    })
}

/// The custom properties the engine's environment `identity` declares of its own, over `inherited` rather than the
/// environment the engine resolved them over. Nothing where `identity` is not an environment the engine resolved.
pub(crate) fn engine_custom_property_declarations_over(
    host: &DocumentHost,
    read: &BegunRead,
    identity: u64,
    inherited: Option<Arc<CustomPropertyStore>>,
) -> Option<Arc<CustomPropertyStore>> {
    let (store, _) = engine_environment(host, read, identity)?;
    Some(store.declarations_over(inherited))
}

/// The environment the style engine resolved under `identity`, over the data the element inherits, which must be the
/// environment the engine resolved it over. Nothing when the identity is no engine environment or was resolved over
/// another.
pub(crate) fn engine_custom_property_environment(
    host: &DocumentHost,
    read: &BegunRead,
    identity: u64,
    inherited: Option<&Arc<CustomPropertyStore>>,
) -> Option<Arc<CustomPropertyStore>> {
    engine_environment(host, read, identity)
        .filter(|&(_, parent)| parent == optional_identity(inherited))
        .map(|(store, _)| store)
}

/// What a child of an element of `document` holding `environment` inherits of it, under the registrations as they are
/// now.
pub(crate) fn inheritable_custom_property_environment(
    document: NodeRef,
    host: &DocumentHost,
    read: &BegunRead,
    environment: &Arc<CustomPropertyStore>,
) -> Option<Arc<CustomPropertyStore>> {
    // NB: What an environment the style engine resolved hands down is the engine's to name, under the registrations as
    //     they are now: the environments its records resolve over the element's are built over that one.
    let identity = environment_identity(environment);
    if is_engine_custom_property_environment(host, read, identity) {
        return with_engine(read, host, |engine| {
            let environments = &engine.custom_property_environments;
            environments.store(environments.inheritable(identity)).cloned()
        });
    }

    // What one built here hands down is kept by its identity, under the registrations it was made under, so that every
    // child inherits the same environment.
    let style_computer = &host.engine_memo().style_computer;
    // SAFETY: The document is live.
    let generation = unsafe { web_css_custom_property_registration_generation(document.cell()) };
    if style_computer
        .inheritable_custom_property_environments_generation
        .replace(generation)
        != generation
    {
        style_computer
            .inheritable_custom_property_environments
            .borrow_mut()
            .clear();
    }
    let existing = style_computer
        .inheritable_custom_property_environments
        .borrow()
        .get(&identity)
        .map(|existing| existing.handed_down.clone());
    match existing {
        Some(HandedDown::Itself) => return Some(environment.clone()),
        Some(HandedDown::Other(handed_down)) => return handed_down,
        None => {}
    }

    let inheritable_parent = environment
        .chain_parent()
        .and_then(|parent| inheritable_custom_property_environment(document, host, read, parent));
    let inheritable = environment.inheritable_over(inheritable_parent, &custom_property_registry(document));
    let hands_down_itself = inheritable
        .as_ref()
        .is_some_and(|inheritable| Arc::ptr_eq(inheritable, environment));
    style_computer
        .inheritable_custom_property_environments
        .borrow_mut()
        .insert(
            identity,
            InheritableEnvironment {
                environment: environment.clone(),
                handed_down: if hands_down_itself {
                    HandedDown::Itself
                } else {
                    HandedDown::Other(inheritable.clone())
                },
            },
        );
    inheritable
}

/// Resolves the children's environments over what the element hands down, and substitutes the element's own values under
/// what its animations sampled, laid over what its style resolves to: name the environment the element holds, and the
/// one its animation overlay lies over, with what each hands down under the registrations as they are now.
pub(crate) fn note_custom_property_environments(
    document: NodeRef,
    host: &DocumentHost,
    read: &BegunRead,
    data: &Arc<CustomPropertyStore>,
    is_animation_overlay: bool,
) {
    let base = data.chain_parent().filter(|_| is_animation_overlay);
    for environment in base.into_iter().chain([data]) {
        // NB: Many elements of an installation take one environment, which the render side keeps by identity.
        if !host
            .engine_memo()
            .style_computer
            .custom_property_environment_needs_note(environment)
        {
            continue;
        }
        let inheritable = inheritable_custom_property_environment(document, host, read, environment);
        let write = EngineWrite::NoteCustomPropertyEnvironment {
            identity: environment_identity(environment),
            store: Some(environment.clone()),
            inheritable: optional_identity(inheritable.as_ref()),
            inheritable_store: inheritable,
        };
        queue(host, write);
    }
}

/// The registrations decide what an environment hands down, and the engine resolves a child's environment over what
/// its parent's hands down as the host last named it. Once the registrations change, name it again for every
/// environment an element holds, so a child the engine styles from here on gets an environment the host can install.
#[unsafe(no_mangle)]
pub extern "C" fn rust_css_republish_element_custom_property_environments(document: EntryNode<'_>, read: &BegunRead) {
    let (main_thread, document) = document.enter();
    let Some(host) = document.document_core().style_engine_host() else {
        return;
    };
    for (style_node, data) in element_custom_property_environments(host, read) {
        let Some(element) = node_for_style_node(document, style_node.raw()) else {
            continue;
        };
        let element = AbstractElement {
            element,
            pseudo_element: None,
        };
        let is_animation_overlay = element.custom_property_data_is_animation_overlay(&main_thread);
        note_custom_property_environments(document, host, read, &data, is_animation_overlay);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_begin_style_update_scope(host: &DocumentHost) {
    host.engine_memo().style_computer.begin_style_update();
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_end_style_update_scope(host: &DocumentHost) {
    host.engine_memo().style_computer.end_style_update();
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_begin_inheritance_chain_read(host: &DocumentHost) {
    host.engine_memo().style_computer.begin_inheritance_chain_read();
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_end_inheritance_chain_read(host: &DocumentHost) {
    host.engine_memo().style_computer.end_inheritance_chain_read();
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_update_viewport_rect(host: &DocumentHost, viewport_rect: &FfiCssPixelRect) {
    host.engine_memo().style_computer.update_viewport_rect(*viewport_rect);
}

/// Whether `viewport_rect` is the viewport that styles resolve viewport units against.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_viewport_rect_is(host: &DocumentHost, viewport_rect: &FfiCssPixelRect) -> bool {
    host.engine_memo().style_computer.viewport_rect.get() == *viewport_rect
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_viewport_rect(host: &DocumentHost, viewport_rect: &mut FfiCssPixelRect) {
    *viewport_rect = host.engine_memo().style_computer.viewport_rect.get();
}

/// The environment as a compositor animation request names it: the document's version and the viewport's.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_style_environment_version_for_sharing(document: EntryNode<'_>) -> u64 {
    let (_, document) = document.enter();
    let host = sheet_input::host_of(document);
    let viewport_version = host.engine_memo().style_computer.viewport_environment_version.get();
    document.document_core().style_environment_version() ^ (viewport_version << 32)
}

/// The media features of the current style update, or null, which stay readable until it ends.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_media_features_for_style_update(document: EntryNode<'_>) -> *const c_void {
    let (_, document) = document.enter();
    let style_computer = &sheet_input::host_of(document).engine_memo().style_computer;
    // NB: Outside a style update nothing clears the features, so they are always gathered anew.
    let is_gathered =
        style_computer.style_update_depth.get() > 0 && style_computer.style_update_media_features.borrow().is_some();
    if !is_gathered {
        let features = sheet_input::media_features(document).map(Box::new);
        style_computer.style_update_media_features.replace(Some(features));
    }
    let features = style_computer.style_update_media_features.borrow();
    features
        .as_ref()
        .and_then(Option::as_deref)
        .map_or(std::ptr::null(), |features| std::ptr::from_ref(features).cast())
}

/// The engine keeps every style record it holds until the outermost epoch of `host` ends.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_begin_style_record_view_epoch(host: &DocumentHost) {
    let depth = &host.engine_memo().style_computer.style_record_view_epoch_depth;
    depth.set(depth.get() + 1);
    if depth.get() == 1 {
        host.queue_change(ArenaChange::Style(StyleChange::BeginStyleRecordViewEpoch));
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_end_style_record_view_epoch(host: &DocumentHost) {
    let depth = &host.engine_memo().style_computer.style_record_view_epoch_depth;
    assert!(depth.get() > 0);
    depth.set(depth.get() - 1);
    if depth.get() == 0 {
        host.queue_change(ArenaChange::Style(StyleChange::EndStyleRecordViewEpoch));
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_css_sweep_custom_property_environments(host: &DocumentHost) {
    host.engine_memo().style_computer.sweep_custom_property_environments();
}

/// https://drafts.csswg.org/css-transitions-2/#defining-before-change-style
pub(crate) fn record_transition_stabilization_baseline(
    main_thread: &MainThread<'_>,
    target: AbstractElement,
    before_change_style: Option<Arc<Record>>,
) {
    let Some((host, node)) = host_of(main_thread, target.element).zip(target.element.style_node_id()) else {
        return;
    };
    let pseudo_kind = target.pseudo_element_for_host();
    let style_computer = &host.engine_memo().style_computer;

    // Few epochs record a baseline, so only one that does asks for or releases them.
    style_computer.transition_baselines_recorded.set(true);

    let baseline = {
        let mut first_pass = style_computer.first_pass_transition_baselines.borrow_mut();
        let FirstPassTransitionBaselines {
            baselines,
            indices,
            indexed_count,
        } = &mut *first_pass;
        // A transition needs its baseline before the end of the first pass. Index those kept since the last one that
        // did.
        for (index, baseline) in baselines.iter().enumerate().skip(*indexed_count) {
            indices.entry((baseline.node, baseline.pseudo_kind)).or_insert(index);
        }
        *indexed_count = baselines.len();

        // The first record named for a target is its baseline, so a record kept from the first pass takes precedence.
        match indices.get(&(node, pseudo_kind)) {
            Some(&kept) => baselines[kept].before_change_style.clone(),
            None => before_change_style,
        }
    };
    host.queue_change(ArenaChange::Style(StyleChange::RecordTransitionBaseline {
        node,
        pseudo_kind,
        style_record: baseline.into(),
    }));
}

/// https://drafts.csswg.org/css-transitions-2/#defining-before-change-style
/// A later pass of this stabilization epoch can give the element a transition it does not declare yet, which is decided
/// against the style the element moved away from in this one. Size container queries and style reactions run such
/// passes.
// OPTIMIZATION: Most epochs run a single pass, so the main thread keeps the baselines of the first until a second
//               begins.
pub(super) fn record_transition_baseline_for_later_passes(
    main_thread: &MainThread<'_>,
    target: AbstractElement,
    before_change_style: Option<Arc<Record>>,
) {
    let document = target.element.document();
    if is_in_style_stabilization_feedback_epoch(document) {
        record_transition_stabilization_baseline(main_thread, target, before_change_style);
        return;
    }
    let Some((host, node)) = host_of(main_thread, target.element).zip(target.element.style_node_id()) else {
        return;
    };
    if !is_in_style_stabilization_epoch(document) {
        return;
    }
    let first_pass = &host.engine_memo().style_computer.first_pass_transition_baselines;
    first_pass.borrow_mut().baselines.push(TransitionBaseline {
        node,
        pseudo_kind: target.pseudo_element_for_host(),
        before_change_style,
    });
}

pub(super) fn make_room_for_transition_baselines(document: NodeRef, host: &DocumentHost, count: usize) {
    if !is_in_style_stabilization_feedback_epoch(document) {
        let first_pass = &host.engine_memo().style_computer.first_pass_transition_baselines;
        first_pass.borrow_mut().baselines.reserve(count);
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_css_record_first_pass_transition_baselines(host: &DocumentHost) {
    let style_computer = &host.engine_memo().style_computer;
    let first_pass = style_computer.first_pass_transition_baselines.take();
    if first_pass.baselines.is_empty() {
        return;
    }
    host.queue_change(ArenaChange::Style(StyleChange::RecordFirstPassTransitionBaselines {
        baselines: TransitionBaselines::of_first_pass(&first_pass.baselines),
    }));
    style_computer.transition_baselines_recorded.set(true);
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_css_commit_transition_stabilization_epoch(document: EntryNode<'_>, host: &DocumentHost) {
    let (_, document) = document.enter();
    let style_computer = &host.engine_memo().style_computer;
    drop(style_computer.first_pass_transition_baselines.take());
    // SAFETY: The document is live, and nothing holds a reference to what it knows of animations.
    unsafe { commit_provisional_transitions(animations_of(document)) };
    if style_computer.transition_baselines_recorded.take() {
        host.queue_change(ArenaChange::Style(StyleChange::ReleaseTransitionBaselines));
    }
}

fn animations_of(document: NodeRef) -> *mut crate::animations::document_animations::DocumentAnimations {
    // SAFETY: The document is live, and the reference ends here.
    std::ptr::from_mut(unsafe { document_animations(document.as_host_pointer()) })
}

fn owning_element(target: AbstractElement) -> OwningElement {
    OwningElement {
        element: target.element.as_host_pointer(),
        pseudo_element: target.pseudo_element,
    }
}

pub(crate) fn holds_style(main_thread: &MainThread<'_>, target: AbstractElement, style: &Arc<Record>) -> bool {
    target
        .installed_style(main_thread)
        .is_some_and(|installed| std::ptr::eq(installed, Arc::as_ptr(style)))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AnimationSamplePurpose {
    Rendering,
    CommitStyles,
    KeyframeReflection,
}

struct AnimationSample {
    target: AbstractElement,
    purpose: AnimationSamplePurpose,
    /// The record the animations compose over, without the animations the element installed over it.
    base: Arc<Record>,
    style: Option<Arc<Record>>,
    inheritance_parent_style: Option<Arc<Record>>,
    custom_property_data: Option<Arc<CustomPropertyStore>>,
    custom_property_data_is_animation_overlay: bool,
    inheritance_custom_property_data: Option<Arc<CustomPropertyStore>>,
    registration_generation: u64,
    element_box: NodeSlotId,
}

impl AnimationSample {
    fn new(
        main_thread: &MainThread<'_>,
        host: &DocumentHost,
        target: AbstractElement,
        working_set: &AnimationWorkingSet,
        purpose: AnimationSamplePurpose,
    ) -> Self {
        let inheritance_parent = target.element_to_inherit_style_from(main_thread);
        Self {
            target,
            purpose,
            base: working_set.record().clone(),
            style: target.held_style(main_thread),
            inheritance_parent_style: inheritance_parent.and_then(|parent| parent.held_style(main_thread)),
            custom_property_data: target.custom_property_data(main_thread),
            custom_property_data_is_animation_overlay: target.custom_property_data_is_animation_overlay(main_thread),
            inheritance_custom_property_data: inheritance_parent
                .and_then(|parent| parent.custom_property_data(main_thread)),
            // SAFETY: The document is live.
            registration_generation: unsafe {
                web_css_custom_property_registration_generation(target.element.document().cell())
            },
            element_box: row_of(main_thread, host, target.element, target.pseudo_element)
                .unwrap_or(NodeSlotId::INVALID),
        }
    }

    fn input<'a>(
        &'a self,
        working_set: &AnimationWorkingSet,
        effects: HostSampledEffects,
        environment: &'a FfiStyleComputationEnvironment,
    ) -> AnimationSampleInput<'a> {
        // Keyframes substitute against the element's custom properties as they stand; an animated custom property
        // composes over them with the overlay of the sample before peeled off, and a keyframe saying `inherit` takes
        // the environment the element inherits.
        let store = |data: Option<&Arc<CustomPropertyStore>>| {
            data.map_or(std::ptr::null(), |data| Arc::as_ptr(data).cast::<c_void>())
        };
        let data = self.custom_property_data.as_ref();
        let base_data = match self.custom_property_data_is_animation_overlay {
            true => data.and_then(|data| data.chain_parent()),
            false => data,
        };
        // NB: What keyframes compute decides the font, so they read no value that follows it.
        // SAFETY: The sample holds the store, which lives in an Arc.
        let substitution = unsafe { CustomPropertyStore::beneath_animated_font_of(store(data)) };
        let longhands = super::ViewLonghands::of_record(&self.base);
        AnimationSampleInput {
            style_node: self.target.element.style_node_id().map_or(0, StyleNodeID::raw),
            record_dependencies: self.purpose != AnimationSamplePurpose::CommitStyles,
            pseudo_kind: self.target.pseudo_element_for_host(),
            effects,
            longhands,
            has_animated_overlay: working_set.overlay().is_some(),
            current_color: working_set_current_color(longhands, working_set.overlay()),
            style_record: self.style.clone(),
            stores: KeyframeStores {
                substitution,
                base: store(base_data),
                inheritance: store(self.inheritance_custom_property_data.as_ref()),
            },
            custom_property_environments: [
                optional_identity(data),
                optional_identity(self.inheritance_custom_property_data.as_ref()),
            ],
            custom_property_registration_generation: self.registration_generation,
            inheritance_parent_record: self.inheritance_parent_style.clone(),
            environment,
            element_box_slot: self.element_box.index,
        }
    }

    /// What the substituted values read is what the element's style now depends on, as for a value its cascade
    /// substituted.
    fn finish(&self, main_thread: &mut MainThread<'_>, read: &BegunRead, result: &HostAnimationSampleResult) {
        let element = self.target.element;
        if result.reads_container_units {
            record_engine_container_query_effects(main_thread, read, element);
        }
        if self.purpose != AnimationSamplePurpose::Rendering {
            return;
        }
        if result.substitution_marks & SUBSTITUTION_MARK_ATTR != 0 {
            set_style_uses_attr_css_function(element);
        }
        if result.substitution_marks & SUBSTITUTION_MARK_IF != 0 {
            set_style_uses_if_css_function(element);
        }
        if result.substitution_marks & SUBSTITUTION_MARK_CUSTOM_FUNCTION != 0 {
            set_style_uses_custom_function(element);
        }
        if result.outcome == HostAnimationSampleOutcome::Evaluated && result.uses_tree_counting_function {
            set_style_uses_tree_counting_function(element);
        }
    }
}

fn publish_effect_descriptions(
    host: &DocumentHost,
    target: AbstractElement,
    effects: &[EffectHandle],
) -> HostSampledEffects {
    let described = describe_sampled_effects(effects);
    let Some(node) = target.element.style_node_id() else {
        return described.sampled;
    };
    let slot = style_compute::animation_slot(target.pseudo_element_for_host());
    // SAFETY: The element is live, and nothing holds a reference to its lists.
    let animations = unsafe { ensure_element_animations(target.element).as_mut() };
    if animations.publish_effect_descriptions(AnimationOwnerSlot(slot), &described.descriptions) {
        host.queue_change(ArenaChange::Engine(EngineWrite::AnimationEffectDescriptions {
            node,
            slot,
            effects: described.descriptions.into_iter().map(PublishedEffect::new).collect(),
        }));
    }
    described.sampled
}

pub(crate) struct AnimationRefreshRequest<'a> {
    pub(crate) target: AbstractElement,
    pub(crate) effects: &'a [EffectHandle],
    pub(crate) working_set: &'a mut AnimationWorkingSet,
}

/// Refreshes the animations of elements of `document`, sampling them all in one call of the style engine.
pub(crate) fn refresh_animations_into_each(
    main_thread: &mut MainThread<'_>,
    host: &DocumentHost,
    read: &BegunRead,
    document: NodeRef,
    mut requests: SmallVec<[AnimationRefreshRequest<'_>; 1]>,
) {
    if requests.is_empty() {
        return;
    }
    let mut samples: SmallVec<[_; 1]> = requests
        .iter()
        .map(|request| {
            let effects = publish_effect_descriptions(host, request.target, request.effects);
            let purpose = AnimationSamplePurpose::Rendering;
            let sample = AnimationSample::new(main_thread, host, request.target, request.working_set, purpose);
            (sample, effects)
        })
        .collect();
    let results: SmallVec<[_; 1]> = with_style_computation_environment(document, |environment| {
        let mut inputs: SmallVec<[_; 1]> = samples
            .iter_mut()
            .zip(&mut requests)
            .map(|((sample, effects), request)| {
                let input = sample.input(request.working_set, std::mem::take(effects), environment);
                (input, &mut *request.working_set)
            })
            .collect();
        // Installing a style record refreshes one element at a time, whose first sample can ride a style job.
        match inputs.as_mut_slice() {
            [(input, working_set)] => {
                smallvec![style_compute::sample_animation_effects(host, read, input, working_set)]
            }
            inputs => style_compute::sample_animation_effects_each(host, read, inputs).into(),
        }
    });
    for ((request, (sample, _)), result) in requests.iter_mut().zip(&samples).zip(&results) {
        sample.finish(main_thread, read, result);
        publish_animated_custom_properties(main_thread, read, request.target, request.working_set, result);
        if result.requires_post_compute_adjustments
            && let Some(node) = request.target.element.style_node_id()
        {
            let pseudo_kind = request.target.pseudo_element_for_host();
            finalize_animated_box_type_of(host, read, node, pseudo_kind, request.working_set);
        }
    }
}

fn compute_style_for_animation_commit(
    main_thread: &mut MainThread<'_>,
    host: &DocumentHost,
    read: &BegunRead,
    target: AbstractElement,
    effects: &[EffectHandle],
) -> AnimationWorkingSet {
    let style = target
        .held_style(main_thread)
        .expect("only an element with a style has its styles committed");
    let mut working_set = AnimationWorkingSet::over(&style);
    let described = describe_sampled_effects(effects);
    let sample = AnimationSample::new(
        main_thread,
        host,
        target,
        &working_set,
        AnimationSamplePurpose::CommitStyles,
    );
    let result = with_style_computation_environment(target.element.document(), |environment| {
        let input = sample.input(&working_set, described.sampled, environment);
        style_compute::sample_animation_effects_for_commit_styles(
            host,
            read,
            &input,
            &described.descriptions,
            &mut working_set,
        )
    });
    sample.finish(main_thread, read, &result);
    working_set
}

/// # Safety
///
/// `effects` must point to `count` effects the caller holds references to. The caller destroys the working set.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_css_compute_style_for_animation_commit(
    element: EntryNode<'_>,
    read: &BegunRead,
    effects: *const *const c_void,
    count: usize,
) -> *mut AnimationWorkingSet {
    let (mut main_thread, element) = element.enter();
    // SAFETY: Guaranteed by the caller.
    let effects: Vec<_> = unsafe { ak::slice_from_raw_parts(effects, count) }
        .iter()
        .map(|effect| unsafe { EffectHandle::retained_from_host(effect.cast::<AnimationEffectCell>()) })
        .collect();
    let host = layout_node_arena_host(element.document(), true).expect("a document makes its layout node arena");
    let target = AbstractElement::of_element(element);
    Box::into_raw(Box::new(compute_style_for_animation_commit(
        &mut main_thread,
        host,
        read,
        target,
        &effects,
    )))
}

pub(crate) fn compute_css_keyframe_values(
    main_thread: &mut MainThread<'_>,
    target: AbstractElement,
    keyframes: Vec<Vec<(u16, RetainedStyleValueData)>>,
    resource_context: Option<ResourceContext>,
) -> Option<CssKeyframeValues> {
    let style = target.held_style(main_thread)?;
    let host = layout_node_arena_host(target.element.document(), true)?;
    let read = host.begun_read_of_script_call(forced_read());
    let working_set = AnimationWorkingSet::over(&style);
    let purpose = AnimationSamplePurpose::KeyframeReflection;
    let sample = AnimationSample::new(main_thread, host, target, &working_set, purpose);
    let values = with_style_computation_environment(target.element.document(), |environment| {
        let input = sample.input(&working_set, HostSampledEffects::new(), environment);
        style_compute::compute_css_keyframe_values(host, read, &input, &working_set, keyframes, resource_context)
    });
    record_engine_container_query_effects(main_thread, read, target.element);
    Some(values)
}

// NB: A dependency cycle among animated values and what the element declares is invalid, which the sample answers. One
//     it cannot name, through a custom function or attr(), or an animation that its own values start and end, would
//     feed each pass into the next with no end. In an acyclic chain an element's values move only as what they read
//     does, at most once per value animated on it and above it, so values still moving after that stop where they are.
fn animated_custom_properties_may_move(
    main_thread: &MainThread<'_>,
    target: AbstractElement,
    animated_value_count: usize,
) -> bool {
    const ORDINARY_CHANGE_LIMIT: u64 = 8;
    let document = target.element.document();
    if !is_in_style_stabilization_epoch(document) {
        return true;
    }
    let style_node = target.element.style_node_id().map_or(0, StyleNodeID::raw);
    // SAFETY: The document is live.
    let changes =
        unsafe { web_css_note_animated_custom_properties_moved_in_stabilization_epoch(document.cell(), style_node) };
    if changes <= ORDINARY_CHANGE_LIMIT {
        return true;
    }
    let animated_above: usize = std::iter::successors(target.element_to_inherit_style_from(main_thread), |ancestor| {
        ancestor.element_to_inherit_style_from(main_thread)
    })
    .filter_map(|ancestor| animated_custom_property_overlay(main_thread, ancestor))
    .map(|overlay| overlay.declared_count_with_sampled_beneath_animated_font())
    .sum();
    changes <= ORDINARY_CHANGE_LIMIT + (animated_value_count + animated_above) as u64
}

fn animated_custom_property_overlay(
    main_thread: &MainThread<'_>,
    target: AbstractElement,
) -> Option<Arc<CustomPropertyStore>> {
    if !target.custom_property_data_is_animation_overlay(main_thread) {
        return None;
    }
    target.custom_property_data(main_thread)
}

pub(crate) fn stop_publishing_animated_custom_properties(
    main_thread: &mut MainThread<'_>,
    read: &BegunRead,
    target: AbstractElement,
) {
    let Some(overlay) = animated_custom_property_overlay(main_thread, target) else {
        return;
    };
    let declared_count = overlay.declared_count_with_sampled_beneath_animated_font();
    if !animated_custom_properties_may_move(main_thread, target, declared_count) {
        return;
    }
    target.install_custom_property_data(main_thread, read, overlay.chain_parent().cloned(), false);
    invalidate_animated_custom_property_readers(main_thread, target, true);
}

fn publish_animated_custom_properties(
    main_thread: &mut MainThread<'_>,
    read: &BegunRead,
    target: AbstractElement,
    working_set: &AnimationWorkingSet,
    result: &HostAnimationSampleResult,
) {
    if result.animated_custom_property_count == 0 {
        stop_publishing_animated_custom_properties(main_thread, read, target);
        return;
    }

    let held = animated_custom_property_overlay(main_thread, target);
    let base = match &held {
        Some(held) => held.chain_parent().cloned(),
        None => target.custom_property_data(main_thread),
    };
    let Some(overlay) = working_set.custom_property_overlay(held.as_deref(), base) else {
        return;
    };
    if !animated_custom_properties_may_move(main_thread, target, result.animated_custom_property_count) {
        return;
    }
    target.install_custom_property_data(main_thread, read, Some(overlay), true);
    invalidate_animated_custom_property_readers(main_thread, target, result.custom_properties_trigger_restyle);
}

fn invalidate_animated_custom_property_readers(
    main_thread: &mut MainThread<'_>,
    target: AbstractElement,
    recompute_style: bool,
) {
    let element = target.element;
    let document = element.document();
    // NB: A read below an element that is not displayed samples the animations on its way down. No pass styles what is
    //     below that element, and what the read goes on to demand computes from the environment the sample published.
    if sheet_input::host_of(document)
        .engine_memo()
        .style_computer
        .is_reading_inheritance_chain()
        && AbstractElement::of_element(element)
            .installed_style(main_thread)
            .is_some_and(|style| is_in_display_none_subtree(style) || display_is_none(style))
    {
        return;
    }
    if recompute_style {
        record_published_style_to_recompute(main_thread, element);
    } else if target.pseudo_element.is_none() {
        // Style container queries can read animated values even when those values do not inherit.
        invalidate_descendant_styles_depending_on_style_container_query(main_thread, element);
    }
    // NB: The style engine restyles the children of an element whose animations sampled other custom properties
    //     itself, as the engine learns of the element's new environment.
}

pub(crate) fn record_published_style_to_recompute(main_thread: &MainThread<'_>, element: NodeRef) {
    if let Some((host, node)) = host_of(main_thread, element).zip(element.style_node_id()) {
        let change = StyleChange::RecordDerivedElementStyleInput {
            node: Some(node),
            reaction: STYLE_REACTION_PUBLISHED_STYLE | STYLE_REACTION_RECOMPUTE_STYLE,
            inherited_style_groups: 0,
        };
        queue_change_of_document(host, element.document(), change);
    }
}

pub(crate) fn apply_settled_animation_plan(main_thread: &MainThread<'_>, read: &BegunRead, target: AbstractElement) {
    let element = target.element;
    // NB: Only the element and its known pseudo-elements have CSS animations to apply.
    let (Some(slot), Some(record)) = (
        AnimationOwnerSlot::of(target.pseudo_element),
        target.held_style(main_thread),
    ) else {
        return;
    };
    let Some((host, node)) = host_of(main_thread, element).zip(element.style_node_id()) else {
        return;
    };
    let has_animations = element
        .element_animations()
        .is_some_and(|animations| !animations.css_animations(slot).is_empty());
    let pseudo_kind = target.pseudo_element_for_host();
    let apply = |definitions: &[_], in_display_none_subtree| {
        // SAFETY: The document is live.
        let generation = unsafe { web_css_timeline_declarations_generation(element.document().cell()) };
        let animations = ensure_element_animations(element).as_ptr();
        let owner = owning_element(target);
        let style_engine = Some(StyleEngineTarget { host, node });
        AnimationRoots::scope(|roots| {
            let application = CssAnimationApplication {
                roots,
                timeline_declarations_generation: generation,
            };
            // SAFETY: The lists are those of the live element, to which nothing holds a reference, and the plan keeps
            //         what the definitions name alive.
            unsafe {
                apply_css_animation_definitions(
                    owner,
                    animations,
                    slot,
                    definitions,
                    in_display_none_subtree,
                    style_engine,
                    &application,
                );
            }
        });
    };
    style_compute::apply_settled_animation_plan(host, read, node, pseudo_kind, &record, has_animations, apply);
}

/// https://drafts.csswg.org/css-transitions-2/#defining-before-change-style
/// Sampling the installed record can keep the epoch's before-change style, and the record held by then is the
/// after-change one, so a record that owes the transition step keeps the record it moved away from first.
pub(crate) fn compose_installed_engine_record(
    main_thread: &mut MainThread<'_>,
    read: &BegunRead,
    target: AbstractElement,
    before_change_style: Option<Arc<Record>>,
) {
    apply_settled_animation_plan(main_thread, read, target);
    if before_change_style.is_some() && is_in_style_stabilization_epoch(target.element.document()) {
        record_transition_stabilization_baseline(main_thread, target, before_change_style);
    }
    if !has_animations_to_compose(main_thread, target) {
        stop_publishing_animated_custom_properties(main_thread, read, target);
        return;
    }
    sample_installed_style(main_thread, target);
}

fn has_provisional_transition_states(target: AbstractElement) -> bool {
    // SAFETY: The document is live, and the borrow ends here.
    unsafe { document_animations(target.element.document().as_host_pointer()) }
        .provisional_transitions
        .has_states(TransitionTarget {
            element: target.element.as_host_pointer(),
            pseudo_element: target.pseudo_element,
        })
}

/// What composes over the record an element or pseudo-element holds: the animations associated with the element, and
/// the transitions this stabilization epoch started for it, which are associated with it only once the epoch commits.
pub(super) fn has_animations_to_compose(_: &MainThread<'_>, target: AbstractElement) -> bool {
    target
        .element
        .element_animations()
        .is_some_and(|animations| !animations.associated().is_empty())
        || has_provisional_transition_states(target)
}

pub(super) fn sample_installed_style(main_thread: &mut MainThread<'_>, target: AbstractElement) {
    animation_effect::sample_installed_style(main_thread, target);
}

pub(super) fn composes_animations(main_thread: &MainThread<'_>, target: AbstractElement) -> bool {
    target.installed_style(main_thread).is_some_and(has_animated_overlay)
        || target.custom_property_data_is_animation_overlay(main_thread)
}

pub(crate) fn sample_installed_style_if_animated(main_thread: &mut MainThread<'_>, element: NodeRef) {
    let target = AbstractElement::of_element(element);
    if composes_animations(main_thread, target) {
        sample_installed_style(main_thread, target);
    }
}

/// Whether `target` renders `before_change_style`, which is its starting style where `is_starting_style`.
fn has_rendered_before_change_style(
    main_thread: &MainThread<'_>,
    target: AbstractElement,
    installed_style: &Arc<Record>,
    before_change_style: &Record,
    is_starting_style: bool,
) -> bool {
    if target
        .element_to_inherit_style_from(main_thread)
        .and_then(|parent| parent.installed_style(main_thread))
        .is_some_and(is_in_display_none_subtree)
    {
        return false;
    }

    // The element's animations compose over its starting style as over the after-change style, which they render.
    // One that sets display over the starting style gives it the display it gives the after-change style.
    // FIXME: The effects only sample display alike over both styles where they hold the same underlying display
    //        and, where keyframes substitute against them, custom properties. Sample them over the starting style
    //        instead of giving up where they do not.
    let view = StyleRecordView::of_host_record(installed_style);
    if is_starting_style
        && let Some(overlay) = view.animated_overlay
        && animated_overlay_animates_over_record(overlay, before_change_style, property_id::DISPLAY)
    {
        return (before_change_style.custom_property_environment() == installed_style.custom_property_environment()
            || !animated_overlay_may_read_custom_properties(overlay))
            && style_records_compute_alike(view.record, before_change_style, property_id::DISPLAY);
    }
    !is_in_display_none_subtree(before_change_style)
}

/// The whole transition step for an element's record, run once the record is installed, which answers a sample only
/// where it changes the style.
///
/// The step needs two styles: the one the element moved away from, which the caller names, and the one it moved to,
/// which is the record just installed. Both are records, and the step reads the before-change half only through the
/// transition baseline. A transition the step starts layers its current values into the after-change style to
/// keep the frame from jumping; publishing that is the same animation overlay publication an animation sample performs,
/// on the same element, over the same base, and the step samples the transitions over the installed record as such a
/// sample does: the box-type transformation of the values they take adjusts the composition, and the base stays
/// current.
pub(super) fn sample_transition_step_for_installed_record(
    main_thread: &mut MainThread<'_>,
    host: &DocumentHost,
    read: &BegunRead,
    target: AbstractElement,
    before_change_style: Option<Arc<Record>>,
) -> Option<AnimationWorkingSet> {
    let installed_style = target.held_style(main_thread)?;
    let node = target.element.style_node_id()?;

    // OPTIMIZATION: The transition entries and existing transitions `start_needed_transitions` decides over, plus this
    //               element's own provisional states. With none of them there is nothing to decide, and the
    //               after-change style need not be reconstructed at all.
    let has_existing_transitions = AnimationOwnerSlot::of(target.pseudo_element)
        .zip(target.element.element_animations())
        .is_some_and(|(slot, animations)| !animations.transitions(slot).is_empty());
    if !has_existing_transitions
        && !has_matching_transition_entries(StyleRecordView::of_host_record(&installed_style).longhands(), false)
        && !has_provisional_transition_states(target)
    {
        return None;
    }

    // A transition starts from the before-change style the epoch keeps, if any, and never from a style under
    // display: none. The installed record may itself be display: none; checking it would skip the discrete transition
    // into that state. An element that held no style has no before-change style, whatever sampling its animations over
    // the installed record kept, and neither has one that held none before the epoch.
    let mut before_change = before_change_style;
    if before_change.is_some() && host.engine_memo().style_computer.transition_baselines_recorded.get() {
        let baselines = host.engine_memo().baselines.borrow();
        if let Some(baseline) = baselines.get(node, target.pseudo_element_for_host()) {
            before_change = baseline.cloned();
        }
    }

    // https://drafts.csswg.org/css-transitions-2/#starting-style
    // If an element does not have a before-change style for a given style change event, the starting style is used
    // instead of the before-change style to compare with the after-change style to start transitions.
    let starts_from_starting_style = before_change.as_deref().is_none_or(is_in_display_none_subtree);
    if starts_from_starting_style {
        before_change = starting_style(host, read, target, node, &installed_style);
    }
    let holds_starting_style = starts_from_starting_style && before_change.is_some() && target.pseudo_element.is_none();

    // An element without a rendered starting style starts no transitions, and the step withdraws any transitions
    // started from its starting style by an earlier pass of the epoch.
    let before_change = before_change.filter(|before_change| {
        has_rendered_before_change_style(
            main_thread,
            target,
            &installed_style,
            before_change,
            starts_from_starting_style,
        )
    });
    let runs = before_change.is_some() || (starts_from_starting_style && has_provisional_transition_states(target));
    let working_set = runs
        .then(|| {
            host.engine_memo().style_computer.note_style_change();
            start_needed_transitions(main_thread, host, read, target, before_change)
        })
        .flatten();

    // The engine holds the starting style it answered for an element until the step has read it.
    if holds_starting_style {
        host.queue_change(ArenaChange::Style(StyleChange::ReleaseStartingStyle { node }));
    }

    // A step that starts, ends or replaces nothing leaves the installed record as it stands.
    working_set.filter(|working_set| match has_animated_overlay(&installed_style) {
        true => target
            .held_style(main_thread)
            .is_some_and(|installed| animation_working_set_changes_installed_style(working_set, &installed)),
        false => working_set.animates(),
    })
}

/// AD-HOC: Runs the transitions the hover of the document's clock lane left elements running beside a task, which the
///         screen showed, in place of those its steps ended, as the rendering update that takes them in begins.
#[unsafe(no_mangle)]
pub extern "C" fn rust_css_adopt_lane_transitions(document: EntryNode<'_>) {
    let (mut main_thread, document) = document.enter();
    let Some(host) = layout_node_arena_host(document, false) else {
        return;
    };
    // SAFETY: The document is live.
    let generation = unsafe { web_css_transition_step_facts(document.cell()) }.transition_generation;
    // Starting and canceling transitions settles their promises in the document's realm. The rendering update runs
    // their reactions once every document took in what its lanes did.
    with_temporary_execution_context(&mut main_thread, document, |main_thread| {
        host.adopt_lane_transitions(|transitions| {
            let Some(element) = host
                .engine_memo()
                .style_nodes
                .lane_node(transitions.node)
                .filter(|node| node.is_element() && node.is_connected())
            else {
                return;
            };
            let effective_zoom = AbstractElement::of_element(element)
                .installed_style(main_thread)
                .map_or(1.0, |style| style.computed_values().effective_zoom());
            let lane_transitions: Vec<_> = transitions.lane_transitions().collect();
            let host_seen = &transitions.host_seen;
            let animations = ensure_element_animations(element).as_ptr();
            AnimationRoots::scope(|roots| {
                // SAFETY: The lists are those of the live element, to which nothing holds a reference, and the lane's
                //         transitions keep their values alive.
                unsafe {
                    adopt_lane_transitions(
                        animations,
                        element.as_host_pointer(),
                        host_seen,
                        &lane_transitions,
                        generation,
                        effective_zoom,
                        roots,
                    );
                }
            });
        });
    });
}

/// https://drafts.csswg.org/css-transitions/#starting
fn start_needed_transitions(
    main_thread: &mut MainThread<'_>,
    host: &DocumentHost,
    read: &BegunRead,
    target: AbstractElement,
    before_change_style: Option<Arc<Record>>,
) -> Option<AnimationWorkingSet> {
    let document = target.element.document();
    // SAFETY: The document is live.
    let facts = unsafe { web_css_transition_step_facts(document.cell()) };

    // NB: We know that a DocumentTimeline's current time is always in milliseconds
    let current_time = default_document_timeline(document.as_host_pointer()).current_time()?;
    assert!(current_time.r#type == TimeValueType::Milliseconds);

    // AD-HOC: The document timeline's current time only advances in a rendering update, so a style change that script
    //         makes the page process between them, with a synchronous style read, happens now instead. After an idle
    //         stretch, the last rendering update is long past, and taking its time would start a transition with its
    //         delay already elapsed.
    let mut style_change_event_time = current_time.value;
    if !facts.is_in_rendering_update {
        let event = &host.engine_memo().style_computer.style_change_event_outside_rendering;
        let (_, time) = event
            .get()
            .filter(|&(generation, _)| generation == facts.transition_generation)
            .unwrap_or_else(|| (facts.transition_generation, current_high_resolution_time(document)));
        event.set(Some((facts.transition_generation, time)));
        style_change_event_time = style_change_event_time.max(time);
    }

    let overlay = animated_custom_property_overlay(main_thread, target);
    let after_change_style = target.held_style(main_thread)?;
    let element_box = row_of(main_thread, host, target.element, target.pseudo_element);
    let step = TransitionStep {
        target: owning_element(target),
        animations: ensure_element_animations(target.element),
        slot: AnimationOwnerSlot::of(target.pseudo_element),
        has_last_animation_frame_timestamp: facts.has_last_animation_frame_timestamp,
        style_change_event_time,
        generation: facts.transition_generation,
        custom_property_overlay: overlay.as_deref(),
        host,
        read,
        before: before_change_style.as_ref(),
        after: &after_change_style,
        input: FfiTransitionInput {
            target_node: target.element.style_node_id()?.raw(),
            target_pseudo_kind: target.pseudo_element_for_host(),
            element_box_slot: element_box.unwrap_or(NodeSlotId::INVALID).index,
        },
    };
    AnimationRoots::scope(|roots| {
        // NB: Starting and discarding transitions settles their promises in the document's realm.
        let mut outcome = None;
        with_temporary_execution_context(main_thread, document, |_| {
            // SAFETY: The document and the lists of the element are live, and nothing holds a reference to them.
            outcome = unsafe { run_transition_step(animations_of(document), &step, roots) };
        });
        let outcome = outcome?;

        // OPTIMIZATION: Transition decisions read the installed records directly. Reconstruct a working style only when
        //               changes to the effect stack require rebuilding the overlay.
        let mut working_set = AnimationWorkingSet::over(&after_change_style);
        working_set.clear_animated_properties();
        if outcome.effects.is_empty() {
            stop_publishing_animated_custom_properties(main_thread, read, target);
        } else {
            let request = AnimationRefreshRequest {
                target,
                effects: &outcome.effects,
                working_set: &mut working_set,
            };
            refresh_animations_into_each(main_thread, host, read, document, smallvec![request]);
        }

        if outcome.started_transitions {
            // NB: Construction does not invalidate animated style because the effects were just evaluated. Request the
            //     first animation frame directly so timeline updates can schedule subsequent animated style updates.
            // SAFETY: The document is live.
            unsafe {
                web_css_request_frame_for_started_transitions(document.cell(), facts.needs_animated_style_update);
            }
        }
        Some(working_set)
    })
}

/// https://drafts.csswg.org/css-transitions-2/#starting-style
/// The starting style is the after-change style with @starting-style rules applied in addition. It inherits from the
/// parent's after-change style, as the after-change style does.
fn starting_style(
    host: &DocumentHost,
    read: &BegunRead,
    target: AbstractElement,
    node: StyleNodeID,
    after_change_style: &Record,
) -> Option<Arc<Record>> {
    // An element that is not rendered after the change has no starting style.
    if is_in_display_none_subtree(after_change_style) {
        return None;
    }
    // SAFETY: The document is live.
    if !unsafe { web_css_last_style_update_has_starting_style_rules(target.element.document().cell()) } {
        return None;
    }

    let answer = match target.pseudo_element {
        // The engine holds the pseudo-element's starting style until its next read of the pseudo-element.
        Some(pseudo_element) => {
            let demanded = FfiDemandedPseudoElement::from_raw(u32::from(pseudo_element))?;
            let demand = PseudoElementRecordDemand::StartingStyle;
            answer_pseudo_element_record_demand(host, read, node, demand, demanded, StyleAtomID(0))
        }
        None => {
            let demand = FfiRecordDemand::ElementStartingStyle as u32;
            style_engine_answer_record_demand(host, read, node.raw(), demand)
        }
    };
    // SAFETY: The engine holds the record it answers.
    unsafe { retain_host_record(answer.record.host_record.cast()) }
}

pub(crate) fn publish_sampled_animation_overlays<'a>(
    main_thread: &MainThread<'_>,
    host: &DocumentHost,
    read: &BegunRead,
    document: NodeRef,
    overlays: impl Iterator<Item = (AbstractElement, &'a AnimationWorkingSet)>,
) -> Vec<AnimationOverlayPublication> {
    let inputs: SmallVec<[_; 1]> = overlays
        .map(|(target, working_set)| AnimationOverlayPublicationInput {
            style_node: target.element.style_node_id(),
            pseudo_kind: target.pseudo_element_for_host(),
            style_record: target.installed_style(main_thread).map_or(0, host_record_identity),
            working_set,
            is_document_element: target.pseudo_element.is_none() && document_element(document) == Some(target.element),
        })
        .collect();
    // OPTIMIZATION: A refresh can leave every element with its installed values.
    if inputs.is_empty() {
        return Vec::new();
    }
    // NB: The engine counts the samples it composes, by whether they rebuilt every group.
    with_style_computation_environment(document, |environment| {
        publish_sampled_animation_overlays_in_engine(host, read, &environment.color_scheme_input, &inputs)
    })
}

pub(crate) fn style_stabilization_has_style_reactions(document: NodeRef) -> bool {
    // SAFETY: The document is live.
    unsafe { web_css_style_stabilization_has_style_reactions(document.cell()) }
}

#[cfg(test)]
mod ffi_test_stubs {
    use super::*;

    #[unsafe(no_mangle)]
    extern "C" fn web_css_custom_property_registry(_: &NodeCell) -> *const c_void {
        std::ptr::null()
    }
    #[unsafe(no_mangle)]
    extern "C" fn web_css_custom_property_registration_generation(_: &NodeCell) -> u64 {
        0
    }
}
