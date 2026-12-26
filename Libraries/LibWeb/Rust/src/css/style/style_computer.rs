/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, the SerenityOS developers.
 * Copyright (c) 2021-2026, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2024, Matthew Olsson <mattco@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::boundary::StyleChange;
use super::bridge::retain_host_record;
use super::computed_style_read::has_animated_overlay;
use super::custom_property_environments::environment_identity;
use super::engine_calls::{EngineWrite, element_custom_property_environments, queue, with_engine};
use super::fast_hash::FastMap;
use super::pipeline::Record;
use super::reaction_application::{is_in_style_stabilization_epoch, is_in_style_stabilization_feedback_epoch};
use super::style_nodes::node_for_style_node;
use super::{StyleNodeID, TransitionBaseline, TransitionBaselines};
use crate::css::custom_properties::{CustomPropertyRegistry, CustomPropertyStore, retain_custom_property_registry};
use crate::dom::abstract_element::AbstractElement;
use crate::dom::cssom_view::host_of;
use crate::dom::entry_node::EntryNode;
use crate::dom::node::NodeCell;
use crate::dom::node_ref::NodeRef;
use crate::render_state::{ArenaChange, BegunRead, DocumentHost};
use crate::stage::MainThread;
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::sync::Arc;

unsafe extern "C" {
    fn web_css_custom_property_registry(document: &NodeCell) -> *const c_void;
    fn web_css_custom_property_registration_generation(document: &NodeCell) -> u64;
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

/// # Safety
/// `before_change_style` must be null or a live style record.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rust_css_record_transition_stabilization_baseline(
    element: EntryNode<'_>,
    pseudo_element: u32,
    before_change_style: *const c_void,
) {
    let (main_thread, element) = element.enter();
    // SAFETY: Guaranteed by the caller.
    let before_change_style = unsafe { retain_host_record(before_change_style) };
    let target = AbstractElement::from_host(element, pseudo_element);
    record_transition_stabilization_baseline(&main_thread, target, before_change_style);
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_css_release_transition_baselines(host: &DocumentHost) {
    let style_computer = &host.engine_memo().style_computer;
    drop(style_computer.first_pass_transition_baselines.take());
    if style_computer.transition_baselines_recorded.take() {
        host.queue_change(ArenaChange::Style(StyleChange::ReleaseTransitionBaselines));
    }
}

// NB: Composing the animations of an element over its style is C++'s, see CSS/StyleComputer.cpp. These are about an
//     element, or its pseudo-element `pseudo_element` where it names one.
#[expect(improper_ctypes, reason = "C++ holds the records and the read opaque, by pointer")]
unsafe extern "C" {
    fn web_css_apply_settled_animation_plan(element: &NodeCell, read: &BegunRead);
    fn web_css_has_animations_to_compose(element: &NodeCell, pseudo_element: u8) -> bool;
    fn web_css_sample_installed_style(element: &NodeCell, pseudo_element: u8);
    fn web_css_stop_publishing_animated_custom_properties(element: &NodeCell);
    fn web_css_compose_installed_engine_record(
        element: &NodeCell,
        pseudo_element: u8,
        read: &BegunRead,
        before_change: *const Record,
    );
}

fn record_for_host(record: Option<&Record>) -> *const Record {
    record.map_or(std::ptr::null(), std::ptr::from_ref)
}

pub(crate) fn apply_settled_animation_plan(_: &mut MainThread<'_>, read: &BegunRead, element: NodeRef) {
    // SAFETY: The element is live.
    unsafe { web_css_apply_settled_animation_plan(element.cell(), read) };
}

pub(super) fn has_animations_to_compose(_: &MainThread<'_>, target: AbstractElement) -> bool {
    // SAFETY: The element is live.
    unsafe { web_css_has_animations_to_compose(target.element.cell(), target.pseudo_element_for_host()) }
}

pub(super) fn sample_installed_style(_: &mut MainThread<'_>, target: AbstractElement) {
    // SAFETY: The element is live.
    unsafe { web_css_sample_installed_style(target.element.cell(), target.pseudo_element_for_host()) };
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

pub(super) fn stop_publishing_animated_custom_properties(_: &mut MainThread<'_>, element: NodeRef) {
    // SAFETY: The element is live.
    unsafe { web_css_stop_publishing_animated_custom_properties(element.cell()) };
}

pub(crate) fn compose_installed_engine_record(
    _: &mut MainThread<'_>,
    read: &BegunRead,
    target: AbstractElement,
    before_change: Option<&Record>,
) {
    // SAFETY: The element and the record are live.
    unsafe {
        web_css_compose_installed_engine_record(
            target.element.cell(),
            target.pseudo_element_for_host(),
            read,
            record_for_host(before_change),
        );
    }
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
