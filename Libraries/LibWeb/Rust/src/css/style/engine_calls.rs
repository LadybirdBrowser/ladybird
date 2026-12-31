/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The writes and reads the host makes of a document's style engine that the [`super::boundary`] table does not list.
//! A write is a change the document's render state applies to the engine in the order the host made them; a read is a
//! closure the host runs on the render state and waits for. Each entry takes the document host, never the engine, and
//! owns what it hands over: borrowed arrays are copied, and the host's objects are referenced, as the entry queues the
//! change.

use super::StyleEngine;
use super::atoms::AtomLease;
use super::bridge::{
    ElementRecordDemand, FfiDemandedPseudoElement, FfiElementDeclarationDelta, FfiRecordDemandAnswer,
    PseudoElementRecordDemand, retain_host_record,
};
use super::custom_property_environments::{environment_identity, retained_store};
use super::font_resolution::{FontResolverHost, PublishedFontFaces};
use super::identities::MintedElements;
use super::inputs::RetainedCustomPropertyData;
use super::instrumentation::Counter;
use super::pipeline::Record;
use super::pipeline::compute::DocumentFonts;
use super::pipeline::projection::ProjectionPublication;
use super::publication::RecordDemand;
use super::random_bases::ParkedBaseValues;
use super::sheet_input::host_of;
use super::style_nodes::node_for_style_node;
use super::tree::{StyleNodeID, TextArrival, TreeScopeID};
use super::{HashMap, StyleAtomID};
use crate::css::custom_properties::CustomPropertyStore;
use crate::css::transition::{FfiTransitionAction, FfiTransitionInput, TransitionDecision};
use crate::dom::node::NodeCell;
use crate::dom::node_core::TimerMember;
use crate::dom::node_ref::NodeRef;
use crate::fast_hash::FastSet;
use crate::platform::font_plugin::FontPlugin;
use crate::render_state::{ArenaChange, BegunRead, DocumentHost};
use crate::stage::MainThread;
use ak::time::{Duration, MonotonicTime};
use libgc_api::Trace;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Arc;

unsafe extern "C" {
    /// A timer, not started yet, that calls `steps` with `cell`, which it keeps alive, and `data`.
    fn web_platform_timer_create_restartable(
        cell: *mut c_void,
        steps: unsafe extern "C" fn(*mut c_void, usize),
        data: usize,
        repeating: bool,
    ) -> NonNull<c_void>;
    /// Trims the scratch of the style engine of `document` where that is due.
    fn web_css_trim_style_scratch(document: &NodeCell);
}

/// One hand-written write of the host to a document's style engine.
pub(crate) enum EngineWrite {
    /// The document's `@font-face` table and the memo of the cascades resolved from it, and the shadow tree scopes
    /// whose `@font-feature-values` the table carries beside the document's.
    PublishFontFaces {
        font_faces: PublishedFontFaces,
        feature_values_shadow_scopes: Box<[TreeScopeID]>,
    },
    /// The custom-property environment an element holds, or none.
    ElementCustomPropertyData {
        node: StyleNodeID,
        data: Option<RetainedCustomPropertyData>,
        identity: u64,
        sampled_over: Option<u64>,
    },
    /// The custom-property environment one of an element's synthetic pseudo-elements holds, or none.
    PseudoElementCustomPropertyData {
        node: StyleNodeID,
        pseudo: u8,
        data: Option<RetainedCustomPropertyData>,
        identity: u64,
        /// The environment its animation overlay lies over, where it holds one.
        sampled_over: Option<u64>,
    },
    /// The host minted these identities, which the engine's tree makes live ahead of anything recorded about them.
    MintStyleNodes(MintedElements),
    /// The unique node ids the document names the elements of an arriving subtree by.
    ElementUniqueNodeIds(Box<[(StyleNodeID, i64)]>),
    /// Newly minted text identities of an arriving subtree, with what each holds.
    TextArrivals(Box<[TextArrival]>),
    /// Elements and text nodes take their places in their parents' child sequences, as (node, parent, previous
    /// sibling) triples in tree order, each previous sibling taking its place first.
    DomOrderLinks(Box<[[u32; 3]]>),
    /// The host ended the style update it took last: the engine lets go of the records it pinned for the host's
    /// layout, and releases the identities no reader can name any more, which the job that applies it pays the host
    /// to mint again.
    EndStyleUpdate { pinned: Box<[u64]> },
    /// What the host wrote of its elements since its last barrier, published at this one.
    Publish(Box<HostPublication>),
    /// The hover moves to the element, or off the document for none, once what the host wrote before is in place.
    MoveHover(Option<StyleNodeID>),
    /// The host wrote a shadow host's root, which it did not have before where `attached`.
    ShadowRoot { host: StyleNodeID, attached: bool },
    /// A slot's assigned nodes moved, which can hide or show its fallback content under the hover.
    SlotAssignedNodes,
    /// The element moved into or out of the top layer, as its host facts the host published say.
    TopLayerMove { node: StyleNodeID },
    /// The element asks for another principal box, as its host facts the host published say.
    BoxKindChange { node: StyleNodeID },
    /// Text identities retire as their nodes disconnect.
    RetireTexts(Box<[StyleNodeID]>),
    /// The root of a shadow tree's scope.
    TreeScopeRoot { tree_scope: TreeScopeID, root: StyleNodeID },
    /// The ID the engine finds an element by, or none.
    ElementIdName { node: StyleNodeID, name: StyleAtomID },
    /// The characters a text node holds.
    TextData(u32, ak::Utf16String, bool),
    /// The presentational hints an element declares, expanded to the longhands they decide.
    PresentationalHints {
        node: StyleNodeID,
        properties: Box<[crate::css::declaration_block::DeclaredProperty]>,
    },
    /// The custom properties an element's inline declaration block declares, which the engine names in atoms of its own.
    /// The rest of the block reaches it with the host's rows.
    InlineCustomProperties {
        node: StyleNodeID,
        data: Option<crate::css::declaration_block::SharedDeclarationBlock>,
    },
    /// A name the host interned, which the engine adopts as the atom the host's lease holds.
    AdoptAtom(AtomLease),
    /// An element loses its style node, and keeps the random base values of the keys that name it in `slot`.
    ParkRandomBaseValues { node: StyleNodeID, slot: ParkedBaseValues },
    /// An element's new style node takes back the random base values the element kept in `slot`.
    UnparkRandomBaseValues { node: StyleNodeID, slot: ParkedBaseValues },
    /// The store behind an environment an element holds, and what a child inherits of it, `inheritable` with its
    /// store.
    NoteCustomPropertyEnvironment {
        identity: u64,
        store: Option<std::sync::Arc<crate::css::custom_properties::CustomPropertyStore>>,
        inheritable: u64,
        inheritable_store: Option<std::sync::Arc<crate::css::custom_properties::CustomPropertyStore>>,
    },
    /// The `@keyframes` row of one style scope, named by the shadow root's pointer identity as well where it is one.
    AnimationKeyframes {
        tree_scope: TreeScopeID,
        row: super::animations::KeyframesRow,
    },
    /// The `@position-try` row of one style scope.
    PositionTryRules {
        tree_scope: TreeScopeID,
        row: super::position_try::PositionTryRow,
    },
    /// The effects one of an element's animation lists holds, in composite order, described for the engine to sample
    /// them from.
    AnimationEffectDescriptions {
        node: StyleNodeID,
        slot: super::animations::AnimationSlot,
        effects: Box<[super::effect_descriptions::PublishedEffect]>,
    },
    /// The CSS animations one of an element's animation lists holds, in its order.
    CssDefinedAnimations {
        node: StyleNodeID,
        slot: super::animations::AnimationSlot,
        animations: Box<[super::animations::CssDefinedAnimation]>,
    },
    /// The timing the host sampled each of an element's own effects with, by identity, where it sampled without asking.
    AnimationEffectTimings {
        node: StyleNodeID,
        timings: super::animations::SampledEffectTimings,
    },
}

/// What the host publishes at a barrier: its projection rows, and what its elements arrived with and declare beside
/// them, which the render owner keeps elsewhere.
pub(crate) struct HostPublication {
    projection: ProjectionPublication,
    /// The elements published standing for an element-backed pseudo-element of their shadow host, which the render
    /// owner finds them by.
    backing_elements: Box<[StyleNodeID]>,
    /// The elements published standing for a named view transition pseudo-element, with its view transition name.
    view_transition_names: Box<[(StyleNodeID, StyleAtomID)]>,
    declarations: Box<[FfiElementDeclarationDelta]>,
}

impl HostPublication {
    /// How many elements' links the publication wrote, each of which may deepen the tree by a level.
    pub(crate) fn link_rows_written(&self) -> usize {
        self.projection.link_rows_written()
    }
}

/// What the host writes beside its projection rows until its next barrier publishes them.
#[derive(Default)]
pub(crate) struct UnpublishedInputs {
    backing_elements: Vec<StyleNodeID>,
    view_transition_names: Vec<(StyleNodeID, StyleAtomID)>,
    declarations: Vec<FfiElementDeclarationDelta>,
    /// The inline declarations staged for each element, by element, as the host last wrote them.
    pub(super) inline_declarations: HashMap<StyleNodeID, Option<crate::css::declaration_block::DeclarationBlock>>,
}

impl EngineWrite {
    #[cfg(test)]
    pub(crate) fn mint_element_for_test() -> Self {
        let mut identities = super::identities::StyleNodeIdAllocator::default();
        Self::MintStyleNodes(identities.mint_elements(1))
    }

    #[cfg(test)]
    pub(crate) fn text_arrival_for_test(node: StyleNodeID) -> Self {
        Self::TextArrivals(Box::new([TextArrival {
            node,
            data: ak::Utf16String::default(),
            is_in_user_agent_shadow_tree: false,
            is_password_input: false,
        }]))
    }

    /// Whether the write may move a fact the host knows of the render state.
    pub(crate) fn may_move_facts(&self) -> bool {
        !matches!(self, Self::TextData(_, _, false) | Self::EndStyleUpdate { .. })
    }

    /// Whether the write is a publication, says where nodes stand in the tree whose links one publishes, or has the
    /// engine read rows that one made before it holds.
    pub(crate) fn goes_with_publications(&self) -> bool {
        matches!(
            self,
            Self::Publish(_)
                | Self::DomOrderLinks(_)
                | Self::RetireTexts(_)
                | Self::ShadowRoot { .. }
                | Self::TreeScopeRoot { .. }
                | Self::SlotAssignedNodes
                | Self::TopLayerMove { .. }
                | Self::BoxKindChange { .. }
                | Self::MoveHover(_)
        )
    }

    pub(crate) fn apply(self, engine: &mut StyleEngine) {
        match self {
            Self::EndStyleUpdate { pinned } => {
                for record in pinned {
                    engine.unpin_layout_style_record(record);
                }
                engine.release_style_update_identities();
            }
            Self::PublishFontFaces {
                font_faces,
                feature_values_shadow_scopes,
            } => {
                match &mut engine.host.font_resolver {
                    Some(resolver) => resolver.publish(font_faces),
                    None => {
                        engine.host.font_resolver = Some(FontResolverHost::new(font_faces));
                        engine.retained.document_fonts =
                            DocumentFonts::without_document_element(FontPlugin::the().initial_font_metrics());
                    }
                }
                let font_resolution = engine.retained.font_resolution.get_or_insert_default();
                font_resolution.forget_earlier_generations();
                font_resolution.publish_feature_values_shadow_scopes(feature_values_shadow_scopes);
            }
            Self::ElementCustomPropertyData {
                node,
                data,
                identity,
                sampled_over,
            } => {
                // The children of an element style styles inherit what its animations
                // sample into its custom properties. Where an installation let go of its
                // composition, what moved is told once the host settled it again.
                let held_composition = match engine.composition_released(node) {
                    true => None,
                    false => engine.hold_composition(node),
                };
                engine.set_element_custom_property_data(node, data, identity, sampled_over);
                if let Some(held_composition) = held_composition {
                    engine.note_composition_moved(node, held_composition);
                }
            }
            Self::PseudoElementCustomPropertyData {
                node,
                pseudo,
                data,
                identity,
                sampled_over,
            } => engine.set_pseudo_element_custom_property_data(node, pseudo, data, identity, sampled_over),
            Self::MintStyleNodes(nodes) => engine.mint_style_elements(&nodes),
            Self::ElementUniqueNodeIds(ids) => engine.retained.tree.set_unique_node_ids(&ids),
            Self::DomOrderLinks(links) => engine.link_style_nodes_in_dom_order(&links),
            Self::TextArrivals(texts) => engine.retained.tree.mint_arriving_texts(texts),
            Self::Publish(publication) => {
                let HostPublication {
                    projection,
                    backing_elements,
                    view_transition_names,
                    declarations,
                } = *publication;
                engine.adopt_host_publication(projection, &backing_elements, &view_transition_names, &declarations);
            }
            Self::MoveHover(target) => engine.set_hover(target),
            Self::ShadowRoot { host, attached } => engine.note_shadow_root(host, attached),
            Self::RetireTexts(nodes) => engine.retire_text_style_nodes(nodes),
            Self::TopLayerMove { node } => engine.note_top_layer_move(node),
            Self::BoxKindChange { node } => engine.note_box_kind_change(node),
            Self::TreeScopeRoot { tree_scope, root } => engine.set_tree_scope_root(tree_scope, root),
            Self::SlotAssignedNodes => {
                // Text-only assignments do not carry element tree deltas, but can hide or restore fallback content.
                if let Some(target) = engine.hover_target() {
                    engine.set_hover(Some(target));
                }
            }
            Self::ElementIdName { node, name } => engine.set_element_id_name(node, name),
            Self::TextData(node, data, _) => {
                if let Some(node) = StyleNodeID::from_raw(node) {
                    engine.set_text_data(node, data);
                }
            }
            Self::PresentationalHints { node, properties } => {
                let declarations = super::specified_value::element_declared_properties(
                    properties
                        .iter()
                        .map(crate::css::declaration_block::DeclaredProperty::borrowed),
                );
                engine.set_presentational_hints(node, declarations);
            }
            Self::AnimationKeyframes { tree_scope, row } => engine.animation_keyframes.set(tree_scope, row),
            Self::PositionTryRules { tree_scope, row } => engine.set_position_try_rules(tree_scope, row),
            Self::AnimationEffectDescriptions { node, slot, effects } => {
                engine.animation_effect_descriptions.set(node, slot, effects);
            }
            Self::CssDefinedAnimations { node, slot, animations } => {
                engine.set_element_css_defined_animations(node, slot, animations);
            }
            Self::AnimationEffectTimings { node, timings } => {
                for (identity, timing) in timings {
                    engine
                        .animation_effect_descriptions
                        .keep_timing(node, 0, identity, timing);
                }
            }
            Self::InlineCustomProperties { node, data } => {
                super::bridge::register_element_custom_properties(
                    engine,
                    node,
                    data.as_ref()
                        .map_or(Default::default(), |data| data.custom_properties()),
                );
            }
            Self::AdoptAtom(lease) => engine.atoms.adopt(lease),
            Self::ParkRandomBaseValues { node, slot } => {
                *slot.lock().expect("a parked row is never poisoned") =
                    engine.random_base_values.take_element_values(node);
            }
            Self::UnparkRandomBaseValues { node, slot } => {
                let row = std::mem::take(&mut *slot.lock().expect("a parked row is never poisoned"));
                engine.set_element_random_base_values(node, row);
            }
            Self::NoteCustomPropertyEnvironment {
                identity,
                store,
                inheritable,
                inheritable_store,
            } => {
                super::bridge::note_custom_property_environment(
                    engine,
                    identity,
                    store.as_ref(),
                    inheritable,
                    inheritable_store.as_ref(),
                );
            }
        }
    }
}

/// Queues `write` for the render state of `host`'s document.
pub(super) fn queue(host: &DocumentHost, write: EngineWrite) {
    host.queue_change(ArenaChange::Engine(write));
}

pub(crate) fn set_element_custom_property_data(
    host: &DocumentHost,
    node: StyleNodeID,
    data: Option<Arc<CustomPropertyStore>>,
    is_animation_overlay: bool,
) {
    host.engine_memo()
        .held
        .borrow_mut()
        .follow_element(node, HeldEnvironment::new(data.as_ref(), is_animation_overlay));
    let write = EngineWrite::ElementCustomPropertyData {
        node,
        identity: data.as_ref().map_or(0, environment_identity),
        sampled_over: sampled_over(data.as_ref(), is_animation_overlay),
        data: data.map(RetainedCustomPropertyData::new),
    };
    host.queue_change(ArenaChange::Engine(write));
}

pub(crate) fn set_pseudo_element_custom_property_data(
    host: &DocumentHost,
    node: StyleNodeID,
    pseudo: u8,
    data: Option<Arc<CustomPropertyStore>>,
    is_animation_overlay: bool,
) {
    host.engine_memo().held.borrow_mut().follow_pseudo_element(
        node,
        pseudo,
        HeldEnvironment::new(data.as_ref(), is_animation_overlay),
    );
    let write = EngineWrite::PseudoElementCustomPropertyData {
        node,
        pseudo,
        identity: data.as_ref().map_or(0, environment_identity),
        sampled_over: sampled_over(data.as_ref(), is_animation_overlay),
        data: data.map(RetainedCustomPropertyData::new),
    };
    host.queue_change(ArenaChange::Engine(write));
}

fn sampled_over(data: Option<&Arc<CustomPropertyStore>>, is_animation_overlay: bool) -> Option<u64> {
    is_animation_overlay.then(|| {
        data.and_then(|data| data.chain_parent())
            .map_or(0, environment_identity)
    })
}

/// Mint the identity of the document itself.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_mint_style_node(host: &DocumentHost) -> u32 {
    mint_style_nodes(host, 1).only().raw()
}

/// The host publishes the nodes' facts under the same identities it sends the engine.
/// A shadow root can take its identity alone before any of its descendants arrive.
pub(crate) fn mint_style_nodes(host: &DocumentHost, count: usize) -> MintedElements {
    let nodes = host.engine_memo().identities.borrow_mut().mint_elements(count);
    host.engine_memo().projection.borrow_mut().writes().mint(nodes.iter());
    host.queue_change(ArenaChange::Engine(EngineWrite::MintStyleNodes(nodes.clone())));
    nodes
}

/// Whether the host's projection row of `node` holds the attribute `name`.
pub(super) fn row_holds_attribute(host: &DocumentHost, node: StyleNodeID, name: StyleAtomID) -> bool {
    host.engine_memo()
        .projection
        .borrow()
        .written_facts(node)
        .is_some_and(|facts| facts.attributes().iter().any(|attribute| attribute.name == name))
}

/// Keeps the element declaration delta `delta` for the host's next barrier.
pub(crate) fn stage_element_declaration_delta(host: &DocumentHost, delta: &FfiElementDeclarationDelta) {
    let mut unpublished = host.engine_memo().unpublished.borrow_mut();
    if let Some(last) = unpublished.declarations.last()
        && last.node == delta.node
        && last.new_block == 1
        && delta.old_block == 1
        && delta.new_block == 1
    {
        return;
    }
    unpublished.declarations.push(*delta);
}

/// Whether the host has arrivals, changes to placeholder visibility, unpublished writes, deferred validity states or
/// changes to style sheets.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_has_recorded_input(host: &DocumentHost) -> bool {
    let memo = host.engine_memo();
    memo.arrivals.has_pending()
        || memo.has_unpublished_element_writes()
        || memo.initial_features.pending_placeholder_styles.get()
        || !memo.nodes_with_deferred_validity_states.borrow().is_empty()
        || memo.has_sheet_input.get()
}

/// Publishes the rule caches of the document's style scopes that changed since they were last published.
pub(super) fn publish_stale_rule_caches(document: NodeRef) {
    if host_of(document).engine_memo().has_sheet_input.get() {
        super::scope_sheets::publish_rule_caches_of_document(document);
    }
}

pub(super) fn record_deferred_validity_states(main_thread: &mut MainThread<'_>, document: NodeRef) {
    let nodes = host_of(document)
        .engine_memo()
        .nodes_with_deferred_validity_states
        .take();
    for node in nodes {
        if let Some(element) = node_for_style_node(document, node.raw()).filter(|node| node.element_core().is_some()) {
            crate::css::state_invalidation::record_validity_states(main_thread, element);
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_css_transitions_may_observe_style_changes(host: &DocumentHost) -> bool {
    host.engine_memo().css_transitions_may_observe_style_changes.get()
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_style_may_follow_scrolling(host: &DocumentHost) -> bool {
    host.engine_memo().style_may_follow_scrolling.get()
}

/// Publishes what the host wrote of its elements since its last barrier, which the engine takes in order with the
/// host's other writes.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_submit_staged_input(host: &DocumentHost) {
    host.publish_element_writes();
}

/// The document host `host` names.
///
/// # Safety
///
/// `host` must be a live document host, on its document's thread, which outlives the borrow.
pub(crate) unsafe fn document_host<'a>(host: *const DocumentHost) -> &'a DocumentHost {
    assert!(!host.is_null(), "document host is null");
    // SAFETY: Guaranteed by the caller.
    unsafe { &*host }
}

/// Runs `call` on the style engine of `host`'s document in `read`, and answers what it answers. The engine is borrowed
/// for the call alone, so a host callback that reaches the engine again runs after it.
pub(crate) fn with_engine<R>(read: &BegunRead, host: &DocumentHost, call: impl FnOnce(&mut StyleEngine) -> R) -> R {
    with_engine_and_arena(read, host, |engine, _| call(engine))
}

/// Like [`with_engine`], with the document's layout arena beside the engine, as of the same writes.
pub(crate) fn with_engine_and_arena<R>(
    read: &BegunRead,
    host: &DocumentHost,
    call: impl FnOnce(&mut StyleEngine, &crate::layout::LayoutNodeArena) -> R,
) -> R {
    host.ask(read, |state| {
        let (engine, arena) = state.engine_and_arena();
        call(engine, arena)
    })
}

/// The custom-property environment that lies over the one of the record.
pub(crate) fn held_environment(host: &DocumentHost, node: StyleNodeID, pseudo: Option<u8>) -> HeldEnvironment {
    let held = host.engine_memo().held.borrow();
    match pseudo {
        None => held.element(node),
        Some(pseudo) => held.pseudo_element(node, pseudo),
    }
}

/// The nodes whose style depends on the axes of the viewport `moved_axes` names.
pub(super) fn viewport_dependent_nodes(
    host: &DocumentHost,
    read: &crate::render_state::BegunRead,
    moved_axes: super::input_types::StyleEnvironment,
) -> Vec<StyleNodeID> {
    with_engine_and_arena(read, host, |engine, arena| {
        let mut nodes = engine.computed_group_sets.viewport_dependent_nodes();
        if let Some(live) = engine.retained.live_style.as_ref() {
            nodes.retain(|&node| {
                StyleNodeID::from_raw(node).is_none_or(|node| live.reads_viewport_axes(node, moved_axes))
            });
        }
        nodes.extend(arena.nodes_with_first_line_reading_viewport().map(StyleNodeID::raw));
        nodes.sort_unstable();
        nodes.dedup();
        nodes.into_iter().filter_map(StyleNodeID::from_raw).collect()
    })
}

/// Has the engine keep the random base values of the keys that name the element whose style node `node` was, as the
/// element loses it, in a slot the element holds, or answers none where no element has any.
pub(crate) fn park_element_random_base_values(host: &DocumentHost, node: StyleNodeID) -> Option<ParkedBaseValues> {
    if !host.element_random_base_values_may_exist() {
        return None;
    }
    let slot = ParkedBaseValues::default();
    queue(
        host,
        EngineWrite::ParkRandomBaseValues {
            node,
            slot: Arc::clone(&slot),
        },
    );
    Some(slot)
}

/// Gives the element's new style node `node` the random base values it kept in `slot`.
pub(crate) fn unpark_element_random_base_values(host: &DocumentHost, node: StyleNodeID, slot: ParkedBaseValues) {
    queue(host, EngineWrite::UnparkRandomBaseValues { node, slot });
}

/// The record that answers a read of one element's style the host makes before the next style update.
pub(crate) fn answer_element_record_demand(
    host: &DocumentHost,
    read: &crate::render_state::BegunRead,
    node: StyleNodeID,
    demand: ElementRecordDemand,
) -> Option<Arc<Record>> {
    let answer = ask_record_demand(host, read, node, RecordDemand::Element(demand));
    // SAFETY: The engine holds the record it answers with until the element's styles are next read or settled.
    unsafe { retain_host_record(answer.record.host_record.cast()) }
}

/// Answer a read of one of an element's pseudo-elements the host makes before the next style update. `name_argument`
/// is the atom of the custom highlight name of a `::highlight()` or of the view transition name of a named view
/// transition pseudo-element, and zero for any other pseudo-element.
pub(crate) fn answer_pseudo_element_record_demand(
    host: &DocumentHost,
    read: &crate::render_state::BegunRead,
    node: StyleNodeID,
    demand: PseudoElementRecordDemand,
    pseudo_element: FfiDemandedPseudoElement,
    name_argument: StyleAtomID,
) -> FfiRecordDemandAnswer {
    ask_record_demand(
        host,
        read,
        node,
        RecordDemand::PseudoElement(demand, pseudo_element, name_argument),
    )
}

fn ask_record_demand(
    host: &DocumentHost,
    read: &crate::render_state::BegunRead,
    node: StyleNodeID,
    demand: RecordDemand,
) -> FfiRecordDemandAnswer {
    with_engine(read, host, |engine| {
        super::bridge::answer_record_demand(engine, node, demand)
    })
}

/// What the host knows of its document's style engine, which answers the host's reads without asking the render owner.
pub(crate) struct EngineMemo {
    /// The custom-property environments the engine holds for elements.
    pub(crate) held: std::cell::RefCell<HeldEnvironments>,
    pub(crate) style_computer: super::style_computer::StyleComputer,
    /// The element style inputs the engine defers.
    pub(crate) deferred: std::cell::RefCell<DeferredInputs>,
    /// The transition baselines the host recorded in the engine.
    pub(crate) baselines: std::cell::RefCell<super::TransitionBaselines>,
    /// The atoms the host interned for the engine.
    pub(crate) atoms: std::cell::RefCell<super::host_atoms::HostAtoms>,
    /// The identity space of the document's style nodes, which the host mints from.
    pub(super) identities: std::cell::RefCell<super::identities::StyleNodeIdAllocator>,
    /// The nodes of the document by their identities, and the tree scopes numbered for its shadow roots.
    pub(crate) style_nodes: super::style_nodes::StyleNodes,
    /// The nodes that wait to arrive in the document's style engine.
    pub(crate) arrivals: super::arrivals::Arrivals,
    pub(crate) initial_features: super::arrival_walk::InitialFeatures,
    /// Whether a style sheet of the document changed. Layout and animations read what style scopes publish of their
    /// rules, so this is recorded input, even if no element's style depends on what changed.
    pub(super) has_sheet_input: std::cell::Cell<bool>,
    /// The host's writer of the projection rows of its document's elements, which nothing else writes.
    pub(in crate::css::style) projection: std::cell::RefCell<super::pipeline::projection::ProjectionWriter>,
    /// What the host wrote beside the rows since its last barrier.
    pub(in crate::css::style) unpublished: std::cell::RefCell<UnpublishedInputs>,
    /// What `LIBWEB_STYLE_SELFCHECK` asked for as the host started.
    pub(super) style_self_check: super::pipeline::SelfCheckSettings,
    /// Whether the self-check of a style update that flew is yet to run: it is the next update's to run.
    pub(super) flown_update_awaits_self_check: std::cell::Cell<bool>,
    pub(super) style_sheet_resource_contexts:
        std::cell::RefCell<Option<super::computation_inputs::StyleSheetResourceContexts>>,
    pub(super) function_rules_checked_generation: std::cell::Cell<Option<u64>>,
    pub(super) document_has_function_rules: std::cell::Cell<bool>,
    pub(super) starting_style_rules_checked_generation: std::cell::Cell<Option<u64>>,
    pub(super) document_has_starting_style_rules: std::cell::Cell<bool>,
    /// Whether the document had `@starting-style` rules as the last style update gathered its inputs.
    pub(super) last_style_update_has_starting_style_rules: std::cell::Cell<bool>,
    pub(super) document_has_size_dependent_starting_style: std::cell::Cell<bool>,
    // A read may be the first use of a font or viewport size that no installed style depends on.
    pub(crate) needs_pass_for_read: std::cell::Cell<bool>,
    pub(super) published_font_environment_generation: std::cell::Cell<u64>,
    scratch_trim_timer: TimerMember,
    last_style_update_time: std::cell::Cell<MonotonicTime>,
    /// The transaction that flew counted the children of these as they were when it was sealed. A child whose style it
    /// found to read their count is known to only once the drain installs that style, so the drain's end recounts them.
    pub(crate) parents_whose_children_changed_beside_flown_transaction: std::cell::RefCell<FastSet<StyleNodeID>>,
    /// Whether what waited for the drain of a style update that flew waits for the writes set aside, too.
    pub(super) changes_wait_for_writes_set_aside: std::cell::Cell<bool>,
    pub(crate) nodes_with_deferred_validity_states: std::cell::RefCell<FastSet<StyleNodeID>>,
    /// Whether a node of the document ever published a DOM paint fact. This never goes back to false: a node that lost
    /// its last fact still has to publish that it did.
    pub(crate) has_published_dom_paint_facts: std::cell::Cell<bool>,
    /// Whether the engine did not hear of some link whether it is a local link, as no selector tested `:local-link`.
    pub(crate) local_link_state_is_withheld: std::cell::Cell<bool>,
    /// Whether the engine did not hear of the validity of some control, as no selector tested that.
    pub(crate) validity_state_is_withheld: std::cell::Cell<bool>,
    /// Geometry reads establish the before-change style used by CSS transitions. This never goes back to false, because
    /// an inactive rule or a later inline edit can expose the transition only after that boundary.
    pub(crate) css_transitions_may_observe_style_changes: std::cell::Cell<bool>,
    /// Whether the document ever had a declaration that may have its style follow its scroll containers.
    pub(crate) style_may_follow_scrolling: std::cell::Cell<bool>,
}

impl EngineMemo {
    /// Has the next style update or geometry read of `document` take in a change of its style sheets.
    pub(super) fn note_sheet_input(&self, document: NodeRef) {
        if self.has_sheet_input.get() {
            return;
        }
        // SAFETY: The document is live.
        unsafe { super::arrivals::web_css_request_frame_for_first_recorded_input(document.cell(), false) };
        self.has_sheet_input.set(true);
    }

    pub(super) fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        self.style_nodes.trace(visitor);
        self.scratch_trim_timer.trace(visitor);
    }

    /// Forgets the atoms the engine reclaimed, whose numbers may name other names from now on: those the host interned,
    /// and what the catalogs its projection rows are spelled with spell of them.
    pub(crate) fn forget_reclaimed_atoms(&self, reclaimed: &[super::atoms::ReclaimedStyleAtom]) {
        self.atoms.borrow_mut().forget(reclaimed);
        if !reclaimed.is_empty() {
            let reclaimed: Vec<StyleAtomID> = reclaimed.iter().map(|reclaimed| reclaimed.atom).collect();
            self.projection.borrow_mut().forget_atoms(&reclaimed);
        }
    }

    /// Counts what the memo holds toward the host's own owner, but for its projection writer, whose rows count toward
    /// the projection.
    pub(crate) fn report_memory(&self, report: &mut super::memory_report::MemoryReport) {
        use crate::heap_size::{map_bytes, vec_bytes};
        let unpublished = self.unpublished.borrow();
        let bytes = self.held.borrow().heap_size()
            + self.deferred.borrow().heap_size()
            + self.baselines.borrow().heap_size()
            + self.atoms.borrow().heap_size()
            + vec_bytes(&unpublished.backing_elements)
            + vec_bytes(&unpublished.view_transition_names)
            + vec_bytes(&unpublished.declarations)
            + map_bytes(&unpublished.inline_declarations);
        report.add(super::memory_report::MemoryOwner::HostMemo, bytes);
    }

    /// Note that `node` stands for an element-backed pseudo-element of its shadow host, which the render owner finds it
    /// by from the next barrier on.
    pub(crate) fn note_backing_element(&self, node: StyleNodeID) {
        self.unpublished.borrow_mut().backing_elements.push(node);
    }

    /// Note that `node` stands for the named view transition pseudo-element whose view transition name is `name`.
    pub(crate) fn note_view_transition_name(&self, node: StyleNodeID, name: StyleAtomID) {
        self.unpublished.borrow_mut().view_transition_names.push((node, name));
    }

    /// Whether the host wrote anything of its elements since its last barrier.
    pub(super) fn has_unpublished_element_writes(&self) -> bool {
        let unpublished = self.unpublished.borrow();
        self.projection.borrow().has_unpublished_element_writes()
            || !unpublished.backing_elements.is_empty()
            || !unpublished.view_transition_names.is_empty()
            || !unpublished.declarations.is_empty()
            || !unpublished.inline_declarations.is_empty()
    }

    pub(crate) fn has_unpublished_writes(&self) -> bool {
        self.has_unpublished_element_writes() || self.projection.borrow().has_unpublished_catalog_writes()
    }

    /// Takes what the host wrote of its elements since its last barrier, where it wrote anything, as published at
    /// this one.
    pub(crate) fn take_publication(&self) -> Option<HostPublication> {
        if !self.has_unpublished_writes() {
            return None;
        }
        let unpublished = std::mem::take(&mut *self.unpublished.borrow_mut());
        let mut projection = self.projection.borrow_mut();
        for (node, block) in unpublished.inline_declarations {
            if !projection.is_live(node) {
                continue;
            }
            let data = block.map(|block| block.data()).filter(|data| !data.is_empty());
            if let Some(data) = &data {
                self.note_style_that_may_follow_scrolling(data);
            }
            projection.write_inline_declarations(node, data);
        }
        Some(HostPublication {
            projection: projection.publish(),
            backing_elements: unpublished.backing_elements.into(),
            view_transition_names: unpublished.view_transition_names.into(),
            declarations: unpublished.declarations.into(),
        })
    }

    pub(crate) fn note_style_that_may_follow_scrolling(
        &self,
        declarations: &crate::css::declaration_block::SharedDeclarationBlock,
    ) {
        if !self.style_may_follow_scrolling.get()
            && super::bridge::style_may_follow_scrolling(declarations.properties())
        {
            self.style_may_follow_scrolling.set(true);
        }
    }

    /// Forgets what the host follows of the style nodes the end of a transaction released, and mints their identities
    /// again first.
    pub(crate) fn take_back_released_style_nodes(&self, released: &[u32]) {
        if released.is_empty() {
            return;
        }
        self.held.borrow_mut().forget(released);
        self.baselines.borrow_mut().forget(released);
        self.identities.borrow_mut().release(released);
    }

    /// Follows `change`, a write the host queued for the engine, as the host makes it.
    pub(crate) fn follow(&self, change: &super::boundary::StyleChange) {
        self.baselines.borrow_mut().follow(change);
    }

    /// Follows `queued`, a write the host queued for the engine, as it joins the writes the engine applies next.
    pub(crate) fn follow_queued(&self, queued: crate::render_state::QueuedStyleChange<'_>) {
        self.deferred.borrow_mut().follow(queued);
    }
}

impl Default for EngineMemo {
    fn default() -> Self {
        Self {
            held: Default::default(),
            deferred: Default::default(),
            style_computer: super::style_computer::StyleComputer::new(),
            baselines: Default::default(),
            atoms: Default::default(),
            identities: Default::default(),
            style_nodes: Default::default(),
            arrivals: Default::default(),
            initial_features: Default::default(),
            has_sheet_input: Default::default(),
            projection: Default::default(),
            unpublished: Default::default(),
            style_self_check: super::pipeline::SelfCheckSettings::from_environment(),
            flown_update_awaits_self_check: Default::default(),
            style_sheet_resource_contexts: Default::default(),
            function_rules_checked_generation: Default::default(),
            document_has_function_rules: Default::default(),
            starting_style_rules_checked_generation: Default::default(),
            document_has_starting_style_rules: Default::default(),
            last_style_update_has_starting_style_rules: Default::default(),
            document_has_size_dependent_starting_style: Default::default(),
            needs_pass_for_read: Default::default(),
            published_font_environment_generation: Default::default(),
            scratch_trim_timer: TimerMember::null(),
            last_style_update_time: std::cell::Cell::new(MonotonicTime::now()),
            parents_whose_children_changed_beside_flown_transaction: Default::default(),
            changes_wait_for_writes_set_aside: Default::default(),
            nodes_with_deferred_validity_states: Default::default(),
            has_published_dom_paint_facts: Default::default(),
            local_link_state_is_withheld: Default::default(),
            validity_state_is_withheld: Default::default(),
            css_transitions_may_observe_style_changes: Default::default(),
            style_may_follow_scrolling: Default::default(),
        }
    }
}

/// The custom-property environment each element and each of its synthetic pseudo-elements holds in the engine, as the
/// host's object for it, which the engine keeps alive while it holds it. The host follows every write of them, so it
/// never asks: it makes them itself, but for a move of the environment some elements inherit, which answers the host
/// what it moved, and the retirement of a node, whose identity the host takes back from the transaction that retired
/// it.
#[derive(Default)]
pub(crate) struct HeldEnvironments {
    elements: HashMap<StyleNodeID, HeldEnvironment>,
    pseudo_elements: HashMap<StyleNodeID, Vec<(u8, HeldEnvironment)>>,
}

/// The custom-property environment an element or one of its synthetic pseudo-elements holds, as the address of the
/// host's object for it, null for none, with whether it is the overlay of what the holder's own animations sample.
/// That is the address's lowest bit, which the address of an object never sets.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct HeldEnvironment(usize);

impl HeldEnvironment {
    const IS_ANIMATION_OVERLAY: usize = 1;
    pub(crate) const NONE: Self = Self(0);

    pub(crate) fn new(data: Option<&Arc<CustomPropertyStore>>, is_animation_overlay: bool) -> Self {
        let address = data.map_or(std::ptr::null(), Arc::as_ptr).expose_provenance();
        debug_assert_eq!(
            address & Self::IS_ANIMATION_OVERLAY,
            0,
            "an object's address is aligned"
        );
        Self(
            address
                | if is_animation_overlay {
                    Self::IS_ANIMATION_OVERLAY
                } else {
                    0
                },
        )
    }

    pub(crate) fn data(self) -> *const c_void {
        std::ptr::with_exposed_provenance(self.0 & !Self::IS_ANIMATION_OVERLAY)
    }

    pub(crate) fn is_animation_overlay(self) -> bool {
        self.0 & Self::IS_ANIMATION_OVERLAY != 0
    }
}

impl HeldEnvironments {
    fn element(&self, node: StyleNodeID) -> HeldEnvironment {
        self.elements.get(&node).copied().unwrap_or(HeldEnvironment::NONE)
    }

    fn pseudo_element(&self, node: StyleNodeID, pseudo: u8) -> HeldEnvironment {
        self.pseudo_elements
            .get(&node)
            .and_then(|environments| environments.iter().find(|&&(kind, _)| kind == pseudo))
            .map_or(HeldEnvironment::NONE, |&(_, held)| held)
    }

    /// Follows `held`, which the host hands the engine for `node`.
    fn follow_element(&mut self, node: StyleNodeID, held: HeldEnvironment) {
        if held.data().is_null() {
            self.elements.remove(&node);
        } else {
            self.elements.insert(node, held);
        }
    }

    /// Follows `held`, which the host hands the engine for a synthetic pseudo-element of `node`.
    fn follow_pseudo_element(&mut self, node: StyleNodeID, pseudo: u8, held: HeldEnvironment) {
        let environments = self.pseudo_elements.entry(node).or_default();
        environments.retain(|&(kind, _)| kind != pseudo);
        if !held.data().is_null() {
            environments.push((pseudo, held));
        }
        if environments.is_empty() {
            self.pseudo_elements.remove(&node);
        }
    }

    /// Forgets what the nodes a transaction retired held, whose identities it `released`.
    pub(crate) fn forget(&mut self, released: &[u32]) {
        for node in released.iter().filter_map(|&raw| StyleNodeID::from_raw(raw)) {
            self.elements.remove(&node);
            self.pseudo_elements.remove(&node);
        }
    }

    fn heap_size(&self) -> usize {
        use crate::heap_size::{map_bytes, vec_bytes};
        map_bytes(&self.elements)
            + map_bytes(&self.pseudo_elements)
            + self.pseudo_elements.values().map(vec_bytes).sum::<usize>()
    }
}

/// What one element owes of the style inputs the engine defers: its reactions and its inherited style groups.
pub(crate) type DeferredInput = (StyleNodeID, u8, u8);

/// The element style inputs the engine defers, by element, as the host knows them: the engine's own as of the last job
/// that moved them, followed over each write the host queued since that names what it defers. A write that defers
/// inputs for elements the host cannot name (the children of an element whose reaction it applied, a subtree, a
/// container's dependents, a rootless flush) adds to [`Self::unnamed`] instead, which bounds what the engine may owe
/// any element beyond what the host knows until the next job.
#[derive(Default)]
pub(crate) struct DeferredInputs {
    /// Sorted by element.
    inputs: Vec<DeferredInput>,
    /// The reactions and the inherited style groups that the writes queued since the last job may defer for elements
    /// the host cannot name.
    unnamed: (u8, u8),
}

impl DeferredInputs {
    fn heap_size(&self) -> usize {
        crate::heap_size::vec_bytes(&self.inputs)
    }

    const ALL: (u8, u8) = (u8::MAX, u8::MAX);

    fn search(&self, node: StyleNodeID) -> Result<usize, usize> {
        self.inputs.binary_search_by_key(&node, |&(node, ..)| node)
    }

    /// Follows `queued`, in the order the engine applies the writes the host queues: a write held behind the drain of a
    /// style update's reactions reaches the engine after the drain's.
    fn follow(&mut self, queued: crate::render_state::QueuedStyleChange<'_>) {
        use super::boundary::StyleChange;
        use super::input_types::{STYLE_REACTION_PUBLISHED_STYLE, STYLE_REACTION_RECOMPUTE_STYLE};
        let (node, reaction, groups) = match *queued.change() {
            StyleChange::RecordDerivedElementStyleInput {
                node,
                reaction,
                inherited_style_groups,
            } => (node, reaction, inherited_style_groups),
            StyleChange::RecordContainerQueryInput { node } => {
                (node, STYLE_REACTION_PUBLISHED_STYLE | STYLE_REACTION_RECOMPUTE_STYLE, 0)
            }
            StyleChange::ConsumeElementStyleInput { node } => {
                if let Ok(index) = self.search(node) {
                    self.inputs.remove(index);
                }
                return;
            }
            StyleChange::RecordSizeContainerQueryDependents { .. }
            | StyleChange::EvaluateSizeContainersNeedingEvaluationAfterLayout => {
                self.add_unnamed((STYLE_REACTION_PUBLISHED_STYLE | STYLE_REACTION_RECOMPUTE_STYLE, 0));
                return;
            }
            StyleChange::Flush => {
                self.add_unnamed(Self::ALL);
                return;
            }
            _ => return,
        };
        if reaction == 0 {
            return;
        }
        match self.search(node) {
            Ok(index) => {
                let (_, owed_reaction, owed_groups) = &mut self.inputs[index];
                *owed_reaction |= reaction;
                *owed_groups |= groups;
            }
            Err(index) => self.inputs.insert(index, (node, reaction, groups)),
        }
    }

    /// Whether the engine may defer an input for an element the host cannot name.
    fn may_owe_unnamed(&self) -> bool {
        self.unnamed != (0, 0)
    }

    fn add_unnamed(&mut self, (reaction, groups): (u8, u8)) {
        self.unnamed.0 |= reaction;
        self.unnamed.1 |= groups;
    }

    /// Learns what a job applied every write queued before it leaves the engine deferring, `inputs` where they moved.
    /// A write queued since, by a host callback of the job or beside a frame, is not followed over what the job left.
    pub(crate) fn follow_job(&mut self, inputs: Option<Vec<DeferredInput>>, writes_wait: bool) {
        match (inputs, writes_wait) {
            (Some(inputs), true) => {
                self.inputs = inputs;
                self.unnamed = Self::ALL;
            }
            (Some(inputs), false) => {
                self.inputs = inputs;
                self.unnamed = (0, 0);
            }
            (None, true) => {}
            (None, false) => self.unnamed = (0, 0),
        }
    }
}

pub(super) fn element_custom_property_environments(
    host: &DocumentHost,
    read: &BegunRead,
) -> Vec<(StyleNodeID, Arc<CustomPropertyStore>)> {
    with_engine(read, host, |engine| {
        let retained = &engine.retained;
        let lying_over = &retained.element_custom_property_data;
        let mut named = super::fast_hash::FastSet::default();
        lying_over
            .iter()
            .map(|(&node, held)| (node, held.data.data()))
            .chain(
                retained
                    .computed_group_sets
                    .installed_custom_property_environments()
                    .filter(|&(node, environment)| environment != 0 && !lying_over.contains_key(&node))
                    .filter(|&(_, environment)| named.insert(environment))
                    .map(|(node, environment)| (node, std::ptr::with_exposed_provenance(environment as usize))),
            )
            // SAFETY: The engine, or the record the engine holds, keeps the store alive.
            .filter_map(|(node, data)| Some((node, unsafe { retained_store(data) }?)))
            .collect()
    })
}

/// Whether the engine has a style update pending, which the host knows without asking where it wrote nothing
/// since its last job.
pub(super) fn has_pending_transaction(host: &DocumentHost, read: &BegunRead) -> bool {
    match host.known_engine_facts() {
        Some(facts) => facts.has_pending_style_update,
        None => with_engine(read, host, |engine| engine.has_pending_transaction()),
    }
}

/// Whether the host's unpublished writes or pending engine transaction may affect any element in `chain` (an
/// element and its inclusive ancestors up to the document root). Answers conservatively (`true`) whenever the
/// document has `:has()` selectors, pending engine-side work, or unknown facts.
pub(super) fn unpublished_writes_may_affect_chain(host: &DocumentHost, read: &BegunRead, chain: &[u32]) -> bool {
    if host.non_author_sheets().has_text_selectors.get() {
        return true;
    }
    let Some((_, keys)) = host.known_relational_arrival_keys() else {
        return true;
    };
    if keys.reached_by_any_arrival || !keys.names.is_empty() || !keys.states.is_empty() {
        return true;
    }
    let Some(facts) = host.known_engine_facts_ignoring_unpublished_writes() else {
        return with_engine(read, host, |engine| {
            engine.has_pending_transaction() || engine.has_deferred_element_style_inputs()
        });
    };
    if facts.has_pending_style_update || facts.has_deferred_element_style_inputs {
        return true;
    }
    let memo = host.engine_memo();
    let unpublished = memo.unpublished.borrow();
    if !unpublished.backing_elements.is_empty() || !unpublished.view_transition_names.is_empty() {
        return true;
    }
    if unpublished.declarations.iter().any(|delta| chain.contains(&delta.node))
        || unpublished
            .inline_declarations
            .iter()
            .any(|(node, _)| chain.contains(&(node.element_slot() as u32)))
    {
        return true;
    }
    memo.projection.borrow().unpublished_writes_may_affect_chain(chain)
}

/// Whether the host knows what the engine answers of itself without asking: no write it queued since the last job may
/// have moved it.
pub(super) fn knows_engine_facts(host: &DocumentHost) -> bool {
    host.known_engine_facts().is_some()
}

/// Whether the engine defers any element style input, which the host knows without asking where it wrote nothing since
/// its last job.
pub(super) fn has_deferred_element_style_inputs(host: &DocumentHost, read: &BegunRead) -> bool {
    match host.known_engine_facts() {
        Some(facts) => facts.has_deferred_element_style_inputs,
        None => with_engine(read, host, |engine| engine.has_deferred_element_style_inputs()),
    }
}

/// Whether `style_node` owes a style input the engine defers, which the host knows without asking where no input it
/// cannot name may be owed.
pub(crate) fn has_deferred_element_style_input(host: &DocumentHost, read: &BegunRead, style_node: StyleNodeID) -> bool {
    if host.knows_engine_between_jobs() {
        let deferred = host.engine_memo().deferred.borrow();
        if !deferred.may_owe_unnamed() {
            return deferred.search(style_node).is_ok();
        }
    }
    with_engine(read, host, |engine| engine.has_deferred_element_style_input(style_node))
}

/// Has the style engine record the dependents of the size containers that waited for a layout to commit their boxes, if
/// any did.
pub(crate) fn evaluate_size_containers_needing_evaluation_after_layout(
    document: NodeRef,
    host: &DocumentHost,
    read: &BegunRead,
) {
    if !has_size_containers_needing_evaluation_after_layout(host, read) {
        return;
    }
    // SAFETY: The document is live.
    unsafe { super::arrivals::web_css_request_frame_for_first_recorded_input(document.cell(), true) };
    // NB: The change reads the projection rows as the host wrote them.
    host.publish_element_writes();
    host.queue_change(ArenaChange::Style(
        super::boundary::StyleChange::EvaluateSizeContainersNeedingEvaluationAfterLayout,
    ));
}

/// Whether a size container waits for layout to be evaluated, which the host knows without asking where it wrote
/// nothing since its last job.
pub(crate) fn has_size_containers_needing_evaluation_after_layout(host: &DocumentHost, read: &BegunRead) -> bool {
    match host.known_engine_facts() {
        Some(facts) => facts.has_size_containers_needing_evaluation_after_layout,
        None => with_engine(read, host, |engine| {
            engine.has_size_containers_needing_evaluation_after_layout()
        }),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn style_engine_has_size_containers_needing_evaluation_after_layout(
    host: &DocumentHost,
    read: &BegunRead,
) -> bool {
    has_size_containers_needing_evaluation_after_layout(host, read)
}

/// Whether an element of the document of `host` may remember its size.
pub(crate) fn may_have_elements_remembering_size(host: &DocumentHost, read: &BegunRead) -> bool {
    match host.known_engine_facts() {
        Some(facts) => facts.may_have_elements_remembering_size,
        None => with_engine(read, host, |engine| engine.may_have_elements_remembering_size()),
    }
}

/// Whether some element is a size container, or a size query or a container-relative unit resolved against one: the
/// style that such a query or unit decides moves with the layout of the container.
pub(crate) fn may_have_styles_decided_by_size_containers(host: &DocumentHost, read: &BegunRead) -> bool {
    match host.known_engine_facts() {
        Some(facts) => facts.may_have_styles_decided_by_size_containers,
        None => with_engine(read, host, |engine| engine.may_have_styles_decided_by_size_containers()),
    }
}

/// Whether the layout work that is pending may resize a size container that a style was decided against, and so change
/// that style.
pub(crate) fn pending_layout_may_change_styles(host: &DocumentHost, read: &BegunRead) -> bool {
    may_have_styles_decided_by_size_containers(host, read)
        && !with_engine_and_arena(read, host, |engine, arena| {
            arena.size_containers_keep_their_sizes(engine.queried_size_containers())
        })
}

/// What the document's style engine holds on the heap, by owner, with the elements the document holds and those of them
/// holding a style record, past what `sizer` has counted already.
pub(crate) fn memory_report(
    host: &DocumentHost,
    read: &BegunRead,
    sizer: crate::heap_size::HeapSizer,
) -> super::memory_report::MemoryReport {
    let report = super::memory_report::MemoryReport::past(sizer);
    let mut report = with_engine_and_arena(read, host, |engine, arena| engine.memory_report(report, arena));
    // NB: The host's rows share every chunk they were not written in since the barrier with the
    //     published projection the engine counted.
    host.engine_memo().projection.borrow().report_memory(&mut report);
    host.engine_memo().report_memory(&mut report);
    report
}

/// How long the document goes without a style update before the engine gives back what its passes keep for the next one.
/// Each update starts the wait over, so a document that styles every frame, as an animation does, keeps it.
const SCRATCH_TRIM_DELAY: Duration = Duration::from_seconds(1);

pub(super) fn note_style_update_for_scratch_trim(document: NodeRef) {
    unsafe extern "C" fn trim(document: *mut c_void, _: usize) {
        // SAFETY: The timer keeps the document alive.
        unsafe { web_css_trim_style_scratch(&*document.cast::<NodeCell>()) };
    }

    let memo = host_of(document).engine_memo();
    // NB: An update only notes its time, so that a document styling every frame does not move the timer each frame.
    //     The timer, once it fires, waits again for what is left of the delay after the last update.
    memo.last_style_update_time.set(MonotonicTime::now());
    if !memo.scratch_trim_timer.is_set() {
        // SAFETY: The document is live, and the memo keeps the timer alive.
        memo.scratch_trim_timer.set(unsafe {
            web_platform_timer_create_restartable(std::ptr::from_ref(document.cell()).cast_mut().cast(), trim, 0, false)
        });
    }
    if !memo.scratch_trim_timer.is_active() {
        memo.scratch_trim_timer.restart(SCRATCH_TRIM_DELAY);
    }
}

/// Whether the document of `host` has not styled for long enough to trim its scratch. Where it has, the timer waits
/// again.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_scratch_trim_is_due(host: &DocumentHost) -> bool {
    let memo = host.engine_memo();
    let since_last_update = MonotonicTime::now() - memo.last_style_update_time.get();
    if since_last_update < SCRATCH_TRIM_DELAY {
        memo.scratch_trim_timer.restart(SCRATCH_TRIM_DELAY - since_last_update);
        return false;
    }
    // NB: An update that still flies is a document that is still styling.
    if super::style_job::style_engine_style_update_flies(host) {
        memo.scratch_trim_timer.restart(SCRATCH_TRIM_DELAY);
        return false;
    }
    true
}

/// Lets go of what the style passes of `host`'s document work in and keep for the next one, for a document that has not
/// styled in a while.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_trim_scratch(host: &DocumentHost, read: &crate::render_state::BegunRead) {
    with_engine(read, host, StyleEngine::trim_scratch);
    // NB: A document that stopped styling stopped laying out, too.
    host.ask(read, |state| state.arena_handle_mut().trim_scratch());
    host.trim_vector_image();
}

/// The name and the value of each of the engine's counters.
pub(crate) fn counters(host: &DocumentHost, read: &BegunRead) -> Vec<(&'static str, u64)> {
    with_engine(read, host, |engine| {
        let retired = engine.computed_group_sets.retired_animation_overlay_records();
        engine
            .counters
            .set(Counter::RetiredAnimationOverlayRecords, retired as u64);
        engine.counters().iter().collect()
    })
}

/// Decides what the transition step of the target `input` names, which holds the transitions `existing`, does to its
/// transitions, as the target's style changes from the record `before` to the record `after` it installed, and hands
/// `on_actions` one action per property it decided over. The style update the host drains decided the step beside the
/// row of an element whose step nothing but the engine's records decides; any other the render owner decides, reading
/// the transform reference box of the target's element's box as it does.
///
/// The values the actions point at live until `on_actions` returns.
pub(crate) fn decide_transitions(
    host: &DocumentHost,
    read: &crate::render_state::BegunRead,
    before: &std::sync::Arc<super::pipeline::Record>,
    after: &std::sync::Arc<super::pipeline::Record>,
    input: &FfiTransitionInput,
    existing: &[crate::css::transition::FfiExistingTransition],
    mut on_actions: impl FnMut(&[FfiTransitionAction]),
) {
    let node = StyleNodeID::from_raw(input.target_node);
    let is_element = input.target_pseudo_kind == u8::MAX;
    let decision = TransitionDecision {
        before: before.clone(),
        after: after.clone(),
        element: node.filter(|_| is_element),
        originating_element: node
            .filter(|_| !is_element && !super::publication::pseudo_kind::is_highlight(input.target_pseudo_kind)),
    };
    let mut on_actions =
        |actions: &[FfiTransitionAction]| on_actions(&decision.actions_for_rendering(actions, existing));
    if decision.element.is_some()
        && host.answer_decided_transition_step(input.target_node, &decision, existing, &mut on_actions)
    {
        return;
    }
    let element_box = crate::layout::node_data::NodeSlotId {
        index: input.element_box_slot,
    };
    let (mut actions, custom_properties) = with_engine_and_arena(read, host, |engine, arena| {
        let reference_box =
            crate::painting::ffi::committed_transform_reference_box_size(&arena.paintable_rows(), element_box);
        (
            decision.decide(engine, reference_box, existing),
            decision.decide_custom_properties(engine, existing),
        )
    });
    actions.extend_from_slice(&custom_properties.actions);
    on_actions(&actions);
}

#[cfg(test)]
mod hover_replay_tests {
    use super::*;
    use crate::css::style::bridge::{FfiTreeDelta, FfiTreeRelations, element_adjustment_fact};
    use crate::css::style::input_types::TreeRelations;
    use crate::css::style::tests::{
        assert_staged_hover_facts, discard_transaction, staged_hover_pending_shadow_fixture,
        staged_hover_shadow_fixture,
    };

    fn encoded(row: TreeRelations) -> FfiTreeRelations {
        FfiTreeRelations {
            parent: row.parent.map_or(0, StyleNodeID::raw),
            previous_element_sibling: row.previous_element_sibling.map_or(0, StyleNodeID::raw),
            next_element_sibling: row.next_element_sibling.map_or(0, StyleNodeID::raw),
            tree_scope: row.tree_scope.0,
            assigned_slot: row.assigned_slot.map_or(0, StyleNodeID::raw),
        }
    }

    fn replay(
        engine: &mut StyleEngine,
        node: StyleNodeID,
        before: TreeRelations,
        after: Option<TreeRelations>,
        hover: Option<Option<StyleNodeID>>,
    ) {
        let delta = FfiTreeDelta {
            node: node.raw(),
            old_connected: true,
            new_connected: after.is_some(),
            old_relations: encoded(before),
            new_relations: encoded(after.unwrap_or(before)),
        };
        engine.apply_transaction_batch(&[delta], (&[], &[]), &[], &[], &[], &[]);
        if let Some(target) = hover {
            EngineWrite::MoveHover(target).apply(engine);
        }
        discard_transaction(engine);
    }

    fn move_hover(engine: &mut StyleEngine, target: Option<StyleNodeID>) {
        EngineWrite::MoveHover(target).apply(engine);
        discard_transaction(engine);
    }

    #[test]
    fn staged_hover_transaction_rejects_a_descendant_of_an_excluded_ancestor() {
        let (mut engine, nodes) = staged_hover_shadow_fixture();
        let before = engine.settled_tree_relations(nodes[9]);
        let mut after = before;
        after.parent = Some(nodes[6]);
        after.tree_scope = TreeScopeID::DOCUMENT;
        replay(&mut engine, nodes[9], before, Some(after), Some(Some(nodes[9])));
        assert_staged_hover_facts(&engine, &nodes, &[1, 2, 4, 5, 6, 9]);
        let before = engine.settled_tree_relations(nodes[6]);
        let mut after = before;
        after.assigned_slot = None;
        engine.set_slot_assigned_nodes(nodes[5], &[]);
        replay(&mut engine, nodes[6], before, Some(after), None);
        assert_staged_hover_facts(&engine, &nodes, &[]);
        engine.set_slot_assigned_nodes(nodes[5], &[nodes[6]]);
        replay(&mut engine, nodes[6], after, Some(before), None);
        assert_staged_hover_facts(&engine, &nodes, &[1, 2, 4, 5, 6, 9]);
    }

    #[test]
    fn staged_hover_transaction_restores_fallback_without_another_hover_move() {
        let (mut engine, nodes) = staged_hover_shadow_fixture();
        let assigned = engine.settled_tree_relations(nodes[6]);
        let mut unassigned = assigned;
        unassigned.assigned_slot = None;
        engine.set_slot_assigned_nodes(nodes[5], &[]);
        replay(&mut engine, nodes[6], assigned, Some(unassigned), Some(Some(nodes[9])));
        assert_staged_hover_facts(&engine, &nodes, &[1, 2, 4, 5, 9]);
        engine.set_slot_assigned_nodes(nodes[5], &[nodes[6]]);
        replay(&mut engine, nodes[6], unassigned, Some(assigned), None);
        assert_staged_hover_facts(&engine, &nodes, &[]);
        let suppressed_identity = engine.hover_target();
        engine.set_slot_assigned_nodes(nodes[5], &[]);
        replay(&mut engine, nodes[6], assigned, Some(unassigned), None);
        assert_eq!(
            (suppressed_identity, engine.hover_target()),
            (Some(nodes[9]), Some(nodes[9]))
        );
        assert_staged_hover_facts(&engine, &nodes, &[1, 2, 4, 5, 9]);
    }

    #[test]
    fn staged_hover_transaction_stops_validation_at_the_top_layer() {
        let (mut engine, nodes) = staged_hover_shadow_fixture();
        move_hover(&mut engine, Some(nodes[6]));
        let mut root = [0];
        engine.allocate_style_nodes(&mut root);
        let root = StyleNodeID::from_raw(root[0]).unwrap();
        engine.record_tree_delta(root, None, Some(TreeRelations::detached(TreeScopeID(2))));
        engine.set_shadow_root(nodes[1], root);
        engine.set_element_adjustment_facts(nodes[4], element_adjustment_fact::RENDERED_IN_TOP_LAYER);
        let row = engine.settled_tree_relations(nodes[2]);
        replay(&mut engine, nodes[2], row, Some(row), None);
        assert_staged_hover_facts(&engine, &nodes, &[4, 5, 6]);
        engine.set_element_adjustment_facts(nodes[4], 0);
        assert_staged_hover_facts(&engine, &nodes, &[]);
        engine.set_element_adjustment_facts(nodes[4], element_adjustment_fact::RENDERED_IN_TOP_LAYER);
        assert_staged_hover_facts(&engine, &nodes, &[4, 5, 6]);
        move_hover(&mut engine, None);
        engine.set_element_adjustment_facts(nodes[4], 0);
        assert_eq!(engine.hover_target(), None);
        assert_staged_hover_facts(&engine, &nodes, &[]);
    }

    #[test]
    fn staged_hover_transaction_rejects_a_parentless_element_component() {
        let (mut engine, nodes) = staged_hover_shadow_fixture();
        move_hover(&mut engine, Some(nodes[6]));
        let before = engine.settled_tree_relations(nodes[2]);
        let mut after = before;
        after.parent = None;
        replay(&mut engine, nodes[2], before, Some(after), None);
        assert_staged_hover_facts(&engine, &nodes, &[]);
        replay(&mut engine, nodes[2], after, Some(before), None);
        assert_staged_hover_facts(&engine, &nodes, &[1, 2, 4, 5, 6]);
    }

    #[test]
    fn staged_hover_pending_document_element_arrival_accepts_the_chain() {
        let (mut engine, nodes) = staged_hover_pending_shadow_fixture();
        assert_eq!(engine.projection.parent(nodes[2]), None);
        EngineWrite::MoveHover(Some(nodes[6])).apply(&mut engine);
        assert_staged_hover_facts(&engine, &nodes, &[1, 2, 4, 5, 6]);
        discard_transaction(&mut engine);
        assert_staged_hover_facts(&engine, &nodes, &[1, 2, 4, 5, 6]);
    }

    #[test]
    fn staged_hover_pending_document_element_departure_rejects_the_chain() {
        let (mut engine, nodes) = staged_hover_shadow_fixture();
        move_hover(&mut engine, Some(nodes[6]));
        assert_staged_hover_facts(&engine, &nodes, &[1, 2, 4, 5, 6]);
        let before = engine.settled_tree_relations(nodes[1]);
        let delta = FfiTreeDelta {
            node: nodes[1].raw(),
            old_connected: true,
            new_connected: false,
            old_relations: encoded(before),
            new_relations: encoded(before),
        };
        engine.apply_transaction_batch(&[delta], (&[], &[]), &[], &[], &[], &[]);
        assert!(engine.retained.projection.written_relations(nodes[1]).is_none());
        assert_staged_hover_facts(&engine, &nodes, &[]);
        discard_transaction(&mut engine);
    }

    #[test]
    fn staged_hover_slot_list_replays_text_only_suppression_without_tree_input() {
        let (mut engine, nodes) = staged_hover_shadow_fixture();
        let before = engine.settled_tree_relations(nodes[6]);
        let mut after = before;
        after.assigned_slot = None;
        engine.set_slot_assigned_nodes(nodes[5], &[]);
        replay(&mut engine, nodes[6], before, Some(after), Some(Some(nodes[9])));
        assert_staged_hover_facts(&engine, &nodes, &[1, 2, 4, 5, 9]);
        let mut text = [0];
        engine.allocate_text_style_nodes(&mut text);
        let text = StyleNodeID::from_raw(text[0]).unwrap();
        engine.set_slot_assigned_nodes(nodes[5], &[text]);
        EngineWrite::SlotAssignedNodes.apply(&mut engine);
        assert_staged_hover_facts(&engine, &nodes, &[]);
        assert_eq!(engine.hover_target(), Some(nodes[9]));
        engine.set_slot_assigned_nodes(nodes[5], &[]);
        EngineWrite::SlotAssignedNodes.apply(&mut engine);
        assert_staged_hover_facts(&engine, &nodes, &[1, 2, 4, 5, 9]);
    }

    #[test]
    fn staged_hover_transaction_retirement_clears_the_requested_identity() {
        let (mut engine, nodes) = staged_hover_shadow_fixture();
        move_hover(&mut engine, Some(nodes[6]));
        let before = engine.settled_tree_relations(nodes[6]);
        engine.set_slot_assigned_nodes(nodes[5], &[]);
        replay(&mut engine, nodes[6], before, None, None);
        assert_eq!(engine.hover_target(), None);
        assert_staged_hover_facts(&engine, &nodes, &[]);
    }
}
