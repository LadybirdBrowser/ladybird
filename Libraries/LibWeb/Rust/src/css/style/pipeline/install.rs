/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The records a pass computes are the ones the host renders, each installed in a slot of its own
//! and handed to the host as rows.

use super::super::pointer_key::{PointerKey, PointerLookup};
use super::super::*;
use super::install_scratch::InstallScratch;
use super::live::Live;
use super::main_effects::InstalledElementEffects;
use super::records::{BoxlessPseudoReads, Record};
use std::sync::Arc;

/// Which style of an element a swap installs: the element's own, or that of its synthetic pseudo-element of
/// a kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub struct PseudoSlot(u8);

impl PseudoSlot {
    pub(crate) const ELEMENT: Self = Self(u8::MAX);

    pub(crate) const fn pseudo_element(kind: u8) -> Self {
        Self(kind)
    }

    pub(crate) fn pseudo_kind(self) -> Option<u8> {
        (self != Self::ELEMENT).then_some(self.0)
    }
}

/// A style the main thread swaps in for an element or one of its pseudo-elements: the record the render side installed,
/// or none where the pseudo-element no longer generates a box. The render side holds the record until the main
/// thread took the swap, which counts a reference to the record as it stores it, so taking the swap is storing a
/// pointer: the main thread asks nothing of the engine to read the record.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct StyleSwap {
    pub(crate) style_node: u32,
    slot: PseudoSlot,
    pub(crate) highlight_name: u32,
    record: *const Record,
}

// SAFETY: The pointer only borrows the immutable record the swap installs, which the render side holds until the main
// thread took the swap.
unsafe impl Send for StyleSwap {}
// SAFETY: As above; nothing writes through the pointer.
unsafe impl Sync for StyleSwap {}

impl StyleSwap {
    pub(crate) fn pseudo_kind(&self) -> Option<u8> {
        self.slot.pseudo_kind()
    }

    pub(crate) fn record(&self) -> Option<Arc<Record>> {
        // SAFETY: The render side holds the record until the main thread took the swap, and it lives in an Arc.
        unsafe { crate::css::style::bridge::retain_host_record(self.record.cast()) }
    }

    fn new(
        state: &RetainedState,
        node: StyleNodeID,
        slot: PseudoSlot,
        highlight_name: StyleAtomID,
        style_record: computed::FinalStyleRecordID,
    ) -> Self {
        let record = match style_record.raw() {
            0 => std::ptr::null(),
            raw => Arc::as_ptr(
                state
                    .computed_group_sets
                    .host_record(raw)
                    .expect("an installed record is held for the host"),
            ),
        };
        Self {
            style_node: node.raw(),
            slot,
            highlight_name: highlight_name.0,
            record,
        }
    }

    fn style_record(&self) -> u64 {
        // SAFETY: The render side holds the record while the swap lives.
        unsafe { self.record.as_ref() }.map_or(0, bridge::host_record_identity)
    }
}

/// What the main thread does to take a style installation: the styles it swaps in, and the side effects of the
/// elements whose styles move, both in tree order, each element's pseudo-elements following it. An element's effects
/// name its swaps, which the main thread performs before them, and before it swaps in the styles of the elements after
/// it, as an element's effects can clear the styles of its descendants. Once the render side installed the records,
/// only the elements the main thread has anything to do for keep their effects. `document_damage` is what all the
/// moves damage, merged.
#[derive(Default)]
pub(crate) struct StyleInstallation {
    pub(crate) swaps: Vec<StyleSwap>,
    pub(crate) effects: Vec<InstalledElementEffects>,
    pub(crate) document_damage: u32,
    /// The records the elements and their pseudo-elements move away from, which their moves and effects read, pinned
    /// until the main thread ends the transaction.
    pub(crate) pinned_records: Vec<u64>,
    /// The descendants whose styles the effects of hidden elements clear, in the order of those effects, which name
    /// theirs. The main thread clears just these, rather than those its own tree has below each hidden element: a
    /// transaction that flew decided them from the tree as it was sealed, which the writes made beside it may have moved
    /// since.
    pub(crate) cleared_descendants: Vec<u32>,
}

/// The pins of one installation all last until the host finishes with it.
/// Siblings often share a record, so remember a few pins to avoid holding and
/// releasing the same record for every sibling. A collision just takes another pin.
#[derive(Default)]
pub(crate) struct RecentStylePins([u64; 32]);

impl RecentStylePins {
    pub(crate) fn pin(&mut self, record: u64, pins: &mut Vec<u64>, hold: impl FnOnce(u64)) {
        debug_assert_ne!(record, 0);
        let index = record as usize % self.0.len();
        let recent = &mut self.0[index];
        if *recent != record {
            hold(record);
            pins.push(record);
            *recent = record;
        }
    }
}

impl StyleInstallation {
    /// The effects of `node`, where its style moves.
    #[cfg(test)]
    pub(crate) fn effects_of(&self, node: StyleNodeID) -> Option<&InstalledElementEffects> {
        self.effects.iter().find(|effects| effects.node() == node)
    }

    /// Takes what the main thread does, leaving the records the installation pinned, which stay pinned until the host
    /// ends the transaction.
    pub(crate) fn take_for_the_host(&mut self) -> Self {
        let pinned_records = std::mem::take(&mut self.pinned_records);
        std::mem::replace(
            self,
            Self {
                pinned_records,
                ..Default::default()
            },
        )
    }

    /// Notes in `state` what the host holds once it took the installation, as it swaps in the styles and clears those
    /// of hidden descendants without telling the render side: in the order the host takes them, each element's swaps,
    /// then the styles its effects clear, which the swaps of its descendants after them install again. Names the
    /// descendants each element's effects clear in those effects, for the host to clear.
    pub(crate) fn note_held_by_the_host(&mut self, state: &mut RetainedState) {
        let note_swaps = |state: &mut RetainedState, swaps: &[StyleSwap]| {
            for swap in swaps {
                let node = StyleNodeID::from_raw(swap.style_node).expect("a swap names an element");
                match swap.slot {
                    // SAFETY: The render side holds the record while the swap lives.
                    PseudoSlot::ELEMENT => {
                        state.set_held_style_record(node, unsafe { bridge::retain_host_record(swap.record.cast()) });
                    }
                    PseudoSlot(kind) => {
                        let target = super::PseudoElementTarget {
                            kind,
                            name: StyleAtomID(swap.highlight_name),
                        };
                        state.set_held_pseudo_style_record(node, target, swap.style_record());
                    }
                }
            }
        };
        let index =
            |cleared: usize| u32::try_from(cleared).expect("an installation's cleared descendants fit their index");
        self.cleared_descendants.clear();
        let mut next_swap = 0;
        // Only clearing a subtree depends on which swaps have taken place already.
        // Apply the swaps between two such effects together.
        for effects in &mut self.effects {
            if !effects
                .effects
                .intersects(bridge::MainEffects::CLEAR_HIDDEN_DESCENDANTS)
            {
                continue;
            }
            let swaps_end = effects.swaps_end as usize;
            note_swaps(state, &self.swaps[next_swap..swaps_end.max(next_swap)]);
            next_swap = next_swap.max(swaps_end);
            effects.cleared_descendants_begin = index(self.cleared_descendants.len());
            state.clear_hidden_descendants(effects.node(), &mut self.cleared_descendants);
            effects.cleared_descendants_end = index(self.cleared_descendants.len());
        }
        note_swaps(state, &self.swaps[next_swap..]);
    }

    /// Notes the effects of the element whose styles the installation noted last, from the swap `first_swap` on.
    fn note_element_effects(&mut self, mut effects: InstalledElementEffects, first_swap: usize) {
        let index = |swap: usize| u32::try_from(swap).expect("an installation's swaps fit their index");
        effects.swaps_begin = index(first_swap);
        effects.swaps_end = index(self.swaps.len());
        self.effects.push(effects);
    }

    /// Leaves the boxes of every element to the host, for an installation the render side styles no box for.
    pub(crate) fn leave_boxes_to_the_host(&mut self) {
        for effects in &mut self.effects {
            effects.effects |= bridge::MainEffects::HOST_BOX_FACTS;
        }
        self.keep_effects_with_host_work();
    }

    /// Keeps the effects of only the elements the main thread has anything to do for beside swapping in their styles.
    pub(crate) fn keep_effects_with_host_work(&mut self) {
        self.effects.retain(InstalledElementEffects::has_host_work);
    }

    /// Ends the element `node`, whose styles the installation noted from the swap `first_swap` on. The elements whose
    /// styles the main thread swaps in each have effects, which follow their swaps. An element can have effects with no
    /// style to swap in, as where it owes the host the plans of its animations.
    fn end_element(&self, node: StyleNodeID, first_swap: usize) {
        debug_assert!(
            self.swaps.len() == first_swap || self.effects.last().is_some_and(|effects| effects.node() == node),
            "every element with a style to swap in has effects"
        );
    }
}

/// An element moving from a previous record, in installation order. Only those elements need a damage comparison.
struct ElementMove<'a> {
    index: usize,
    old: computed::FinalStyleRecordID,
    new: &'a Arc<Record>,
    damage: u32,
}

impl RetainedState {
    /// The identity `record` is installed under: the one it names, the one another element took
    /// for a copy of it in this installation, kept in `installed`, or a new one.
    #[expect(
        clippy::mutable_key_type,
        reason = "a key hashes and compares only the address it holds"
    )]
    pub(super) fn install_record(
        &mut self,
        record: &Arc<Record>,
        installed: &mut HashMap<PointerKey<Arc<Record>>, computed::FinalStyleRecordID>,
    ) -> computed::FinalStyleRecordID {
        let records = &mut self.computed_group_sets;
        if let Some(id) = records.installed_record_named_by(record) {
            return id;
        }
        if let Some(&id) = installed.get(&PointerLookup::new(record, ())) {
            return id;
        }
        let id = records.install_record(record, || record.dependency_flags_for_a_slot());
        // NB: A record a fork's slot names took a copy in this slot, which it finds again here.
        if records.installed_record_named_by(record).is_none() {
            installed.insert(PointerKey::new(record, ()), id);
        }
        id
    }

    /// Collect the elements that already have a record and compute the damage of their moves. Installing an
    /// element reads only its own previous assignment. None of the installations before it changes that assignment.
    fn element_moves<'a>(
        &self,
        live: &'a Live,
        elements: &[(StyleNodeID, Option<StyleNodeID>)],
    ) -> Vec<ElementMove<'a>> {
        const ELEMENTS_PER_TASK: usize = 64;
        let mut moving: Vec<_> = elements
            .iter()
            .enumerate()
            .filter_map(|(index, &(node, _))| {
                Some(ElementMove {
                    index,
                    old: self.computed_group_sets.assigned_style_record(node)?,
                    new: live.demanded_record(node)?,
                    damage: 0,
                })
            })
            .collect();
        // Restyling a list often moves many elements between the same two records. Compare each pair
        // once per task, keeping elements whose boxes react differently to the same change apart.
        let compare = |chunk: &mut [ElementMove<'_>]| {
            #[expect(
                clippy::mutable_key_type,
                reason = "only the address of the new record enters the key"
            )]
            let mut damages = HashMap::default();
            for entry in chunk {
                let facts = self.element_damage_facts(elements[entry.index].0, false);
                entry.damage = *damages
                    .entry(PointerKey::new(entry.new, (entry.old, facts)))
                    .or_insert_with(|| self.element_record_damage_to(facts, entry.old, entry.new));
            }
        };
        if moving.len() > ELEMENTS_PER_TASK
            && let Some(pool) = self.style_layout_pool.as_ref().and_then(|pool| pool.started())
        {
            use rayon::prelude::*;
            pool.install(|| moving.par_chunks_mut(ELEMENTS_PER_TASK).for_each(compare));
        } else {
            moving.chunks_mut(ELEMENTS_PER_TASK).for_each(compare);
        }
        moving
    }

    /// The rows installing the records `live` holds for the elements of `changed`, in tree order,
    /// each element's pseudo-elements following it, noting in `installation` what the main thread
    /// does to take them. The elements of `plans_owed`, sorted, owe the host the plans of the
    /// animations they and their pseudo-elements name, however their records moved, and those of
    /// `compositions_owed`, sorted, the composition of their animations. The installation works
    /// in `scratch`, which it leaves for the caller to recycle.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn installation_rows(
        &mut self,
        root: StyleNodeID,
        live: &Live,
        changed: impl IntoIterator<Item = StyleNodeID>,
        plans_owed: &[StyleNodeID],
        compositions_owed: &[StyleNodeID],
        scratch: &mut InstallScratch,
        installation: &mut StyleInstallation,
    ) -> Vec<PublishedStyleDeltaRecord> {
        scratch.start(&self.projection);
        scratch.order(&self.projection, root, changed);
        let ordered = std::mem::take(&mut scratch.ordered);
        let mut moves = self.element_moves(live, &ordered).into_iter().peekable();
        // Elements without a previous style usually need both a swap and
        // effects. Leave room for them without counting on a swap for
        // every restyle or walking the pseudo-elements ahead of time.
        let first_styles = ordered.len() - moves.len();
        installation.swaps.reserve(first_styles);
        installation.effects.reserve(first_styles);
        let mut rows = Vec::with_capacity(ordered.len());
        let mut recent_effects = [(0, bridge::MainEffects::NONE); 32];
        let mut recent_pins = RecentStylePins::default();
        for (index, &(node, parent)) in ordered.iter().enumerate() {
            if let Some(ahead) = ordered
                .get(index + super::records::RECORDS_AHEAD)
                .and_then(|&(ahead, _)| live.demanded_record(ahead))
            {
                ahead.prefetch();
            }
            let Some(slot) = live.demanded_slot(node) else {
                continue;
            };
            let Some(record) = slot.record() else {
                continue;
            };
            let first_swap = installation.swaps.len();
            let records = &self.computed_group_sets;
            let (old_record, element_damage) = moves
                .next_if(|entry| entry.index == index)
                .map_or((computed::FinalStyleRecordID::NONE, 0), |entry| {
                    (entry.old, entry.damage)
                });
            debug_assert_eq!(
                old_record,
                records
                    .assigned_style_record(node)
                    .unwrap_or(computed::FinalStyleRecordID::NONE)
            );
            let old = old_record.raw();
            // The parent is installed first. Its animation overlay shares the base record's environment.
            debug_assert_eq!(parent, self.projection.inheritance_parent(node));
            let parent_environment = parent
                .and_then(|parent| records.custom_property_environment_identity(parent))
                .unwrap_or(0);
            // Only a store of the element's own needs comparison with the one its parent hands down.
            let parent_record = record
                .custom_properties()
                .and(parent)
                .and_then(|parent| live.demanded_record(parent))
                .map(|record| &**record);
            let environment =
                self.record_environment(node, record, parent_record, parent_environment, &mut scratch.minted);
            let computed_record = record;
            let record: &Arc<Record> = &self.record_in_environment(record, environment);
            let pseudo_element_records = slot.pseudo_element_records();
            assert_eq!(
                record.pseudo_element_styles(),
                super::records::PseudoElementStyles::of(pseudo_element_records),
                "a record styles the pseudo-elements its element holds records of"
            );
            // The host clears the styles of the descendants of a display:none element, so an element
            // below one may hold no style on the main thread, as may one below an element that left
            // display:none in an earlier transaction of the style update.
            let has_held_style = self.held_style_records.contains(node);
            let below_display_none =
                !has_held_style || parent.is_some_and(|parent| self.hidden_before(parent, scratch));
            scratch.note_hidden_before(node, below_display_none || self.record_is_display_none(old));
            let new_record = self.install_record(record, &mut scratch.installed);
            // NB: Installing the record lets go of the element's animation overlay, which the host
            //     composes again over it. Where the overlay lies over this very record, the pass
            //     computed the element's children and pseudo-elements from the overlay, not from
            //     the record: what the host's composition moves is told from the overlay.
            if old_record.is_animation_overlay()
                && self.computed_group_sets.composition_over_record(node, record).is_some()
                && let Some(held) = self.hold_composition(node)
            {
                scratch.released_compositions.push((node, held));
            }
            // The element's move and its effects read the record it moves from, which the assignment below lets go
            // of: an animation overlay no one else holds, as below an element that was display:none, would go with
            // it. It stays pinned until the host ends the transaction. A record the element keeps stays assigned.
            if old != 0 && old != new_record.raw() {
                recent_pins.pin(old, &mut installation.pinned_records, |record| {
                    self.computed_group_sets.pin_style_record(record);
                });
            }
            // The installation is final: the main thread installs what the render side did, and nothing takes
            // it back.
            let host_facts = self.projection.host_facts(node);
            // A copy in another environment or fork replaces the computed record. The
            // element composes its animations over the record it actually installed.
            let adopted = self
                .computed_group_sets
                .assign_installed_record_and_read(node, new_record, |installed| {
                    (!Arc::ptr_eq(installed, computed_record)).then(|| installed.clone())
                });
            let installed = adopted.as_ref().unwrap_or(computed_record);
            self.note_element_record(node, record, new_record, host_facts.adjustment_facts);
            let reads = slot.boxless_pseudo_read_flags();
            let boxless_reads = |mask| reads & mask != 0;
            if boxless_reads(BoxlessPseudoReads::HOST_EFFECTS) {
                let width = boxless_reads(BoxlessPseudoReads::CONTAINER_WIDTH);
                let height = boxless_reads(BoxlessPseudoReads::CONTAINER_HEIGHT);
                self.note_length_reads_for_host(
                    node,
                    (width, height),
                    true,
                    boxless_reads(BoxlessPseudoReads::VIEWPORT),
                );
            }
            // What the container conditions of the rules it and its pseudo-elements matched read
            // of the containers above it is the host's to record, which restyles it when they move.
            if let Some(reads) = slot.container_reads() {
                self.note_container_effects_for_host(node, reads);
            }
            let new = new_record.raw();
            // The main thread swaps in the record where it holds another one, or none, as below an element that was
            // display:none.
            let main_holds_new =
                has_held_style && self.held_style_record(node) == Some(new) && !self.cleared_by_ancestor(node, scratch);
            if !main_holds_new {
                // The element assignment holds this record until the host takes the swap.
                debug_assert_eq!(
                    self.computed_group_sets.host_record(new).map(Arc::as_ptr),
                    Some(Arc::as_ptr(installed))
                );
                installation.swaps.push(StyleSwap {
                    style_node: node.raw(),
                    slot: PseudoSlot::ELEMENT,
                    highlight_name: StyleAtomID::NONE.0,
                    record: Arc::as_ptr(installed),
                });
            }
            let record_damage = match old != 0 && old != new {
                true => element_damage | bridge::FfiStyleInvalidationField::EngineComputed as u32,
                false => 0,
            };
            let plan_owed = plans_owed.binary_search(&node).is_ok();
            let composition_owed = compositions_owed.binary_search(&node).is_ok();
            let check_animation_work = || {
                let plan = (plan_owed && self.record_declares_animations(new))
                    || self.row_owes_an_animation_plan(node, old, new, record);
                (plan, self.row_owes_a_transition_step(node, old_record, new_record))
            };
            let (owes_an_animation_plan, owes_a_transition_step) =
                if self.can_skip_animation_checks(node, old_record, installed) {
                    debug_assert_eq!(check_animation_work(), (false, false));
                    (false, false)
                } else {
                    check_animation_work()
                };
            // The host composes the record where the element has animations, or the row owes their plan
            // or the transition step, before it settles the element's pseudo-elements. It composes it too
            // where it composes over the record the element holds: the element is not yet associated
            // with a transition the stabilization epoch started until the epoch commits, and installing
            // the record lets go of the composition.
            let composed_by_the_host = owes_an_animation_plan
                || owes_a_transition_step
                || old_record.is_animation_overlay()
                || host_facts.adjustment_facts & bridge::element_adjustment_fact::HAS_ANIMATIONS != 0;
            let mut pseudo_elements = super::main_effects::PseudoElementFacts::default();
            rows.push(PublishedStyleDeltaRecord {
                style_node: node.raw(),
                old_style_record: old,
                new_style_record: new,
                pseudo_kind: u8::MAX,
                explicitly_inherited_groups: record.rare().reads.parent_reset_groups,
                record_damage,
                owes_an_animation_plan,
                owes_a_transition_step,
                composed_by_the_host,
            });
            // The pseudo-elements follow their element, the ones that no longer generate a box
            // with no record.
            // A style read may have left the host holding a pseudo-element that generates no box.
            // Check all three sources before skipping the per-kind lookups.
            let had_pseudo_elements = !self.computed_group_sets.has_no_pseudo_rows(node)
                || self.held_pseudo_style_records.contains_key(&node);
            if !pseudo_element_records.is_empty() || had_pseudo_elements {
                let main_holds_pseudo = |state: &Self, target: super::PseudoElementTarget| {
                    state
                        .held_pseudo_style_records
                        .get(&node)
                        .and_then(|held| held.iter().find(|&&(held_target, _)| held_target == target))
                        .map_or(0, |&(_, record)| record)
                };
                // On the first installation only the incoming kinds can have work. A later
                // installation must also handle old or host-held styles that went away.
                let incoming = record.pseudo_element_styles().bits();
                for kind in super::PSEUDO_ELEMENT_KINDS {
                    if !had_pseudo_elements && incoming & (1 << kind) == 0 {
                        continue;
                    }
                    let old_pseudo_record = self
                        .computed_group_sets
                        .pseudo_style_record(node, kind)
                        .unwrap_or(computed::FinalStyleRecordID::NONE);
                    let old_pseudo = old_pseudo_record.raw();
                    let new_pseudo_record = match pseudo_element_records
                        .iter()
                        .find(|(held, _)| *held == super::PseudoElementTarget::of_kind(kind))
                    {
                        Some((_, pseudo_record)) => {
                            // A pseudo-element's containers are its originating element's.
                            self.note_container_unit_reads(node, pseudo_record, true);
                            self.prepare_position_try_random_bases(node, pseudo_record);
                            let pseudo_environment = self.pseudo_element_environment(
                                node,
                                pseudo_record,
                                record,
                                environment,
                                &mut scratch.minted,
                            );
                            let pseudo_record: &Arc<Record> =
                                &self.record_in_environment(pseudo_record, pseudo_environment);
                            let new_pseudo_record = self.install_record(pseudo_record, &mut scratch.installed);
                            // The pseudo-element's move reads the record it moves from, which the assignment lets go
                            // of, as the element's does.
                            if old_pseudo != 0 && old_pseudo != new_pseudo_record.raw() {
                                recent_pins.pin(old_pseudo, &mut installation.pinned_records, |record| {
                                    self.computed_group_sets.pin_style_record(record);
                                });
                            }
                            self.computed_group_sets
                                .assign_installed_pseudo_record(node, kind, new_pseudo_record);
                            new_pseudo_record
                        }
                        // The main thread may hold a record a read demanded for a pseudo-element that generates no
                        // box, which goes as the element's styles move.
                        None if old_pseudo == 0
                            && main_holds_pseudo(self, super::PseudoElementTarget::of_kind(kind)) == 0 =>
                        {
                            continue;
                        }
                        None => computed::FinalStyleRecordID::NONE,
                    };
                    let new_pseudo = new_pseudo_record.raw();
                    let main_holds_new_pseudo =
                        main_holds_pseudo(self, super::PseudoElementTarget::of_kind(kind)) == new_pseudo;
                    if !main_holds_new_pseudo {
                        installation.swaps.push(StyleSwap::new(
                            self,
                            node,
                            PseudoSlot::pseudo_element(kind),
                            StyleAtomID::NONE,
                            new_pseudo_record,
                        ));
                    }
                    if old_pseudo == new_pseudo {
                        // A pseudo-element whose record stays plans the animations it names again where
                        // their `@keyframes` may have moved, as for a first record.
                        if main_holds_new_pseudo
                            && new_pseudo != 0
                            && (plan_owed || self.rechecks_starting_style(node, kind, new_pseudo_record))
                        {
                            self.note_pseudo_element_composition(
                                &mut pseudo_elements,
                                node,
                                kind,
                                if plan_owed {
                                    computed::FinalStyleRecordID::NONE
                                } else {
                                    old_pseudo_record
                                },
                                new_pseudo_record,
                            );
                        }
                        // The main thread cleared the style of a pseudo-element whose record stays, as below an element
                        // that was display:none: it takes the record again, with what it installs beside it, and the
                        // animations it names start as for a first record.
                        if !main_holds_new_pseudo {
                            self.note_pseudo_element_reinstall(&mut pseudo_elements, new_pseudo);
                            if new_pseudo != 0 {
                                self.note_pseudo_element_composition(
                                    &mut pseudo_elements,
                                    node,
                                    kind,
                                    computed::FinalStyleRecordID::NONE,
                                    new_pseudo_record,
                                );
                            }
                        }
                        continue;
                    }
                    let record_damage = self
                        .pseudo_element_record_damage(node, kind, old_pseudo, new_pseudo, new, false)
                        | bridge::FfiStyleInvalidationField::EngineComputed as u32;
                    // Below an element that was display:none, the main thread holds no record the pseudo-element moves
                    // from.
                    let composition = match new_pseudo {
                        0 => Default::default(),
                        _ => self.note_pseudo_element_composition(
                            &mut pseudo_elements,
                            node,
                            kind,
                            match below_display_none {
                                true => computed::FinalStyleRecordID::NONE,
                                false => old_pseudo_record,
                            },
                            new_pseudo_record,
                        ),
                    };
                    self.note_pseudo_element_move(
                        &mut pseudo_elements,
                        node,
                        kind,
                        (old_pseudo, new_pseudo, new),
                        record_damage,
                        below_display_none,
                    );
                    // A pseudo-element that no longer generates a box goes now; the main thread holds the record it
                    // had until it clears the pseudo-element's style.
                    if new_pseudo_record == computed::FinalStyleRecordID::NONE {
                        self.remove_computed_pseudo(node, kind);
                    }
                    rows.push(PublishedStyleDeltaRecord {
                        style_node: node.raw(),
                        old_style_record: old_pseudo,
                        new_style_record: new_pseudo,
                        pseudo_kind: kind,
                        explicitly_inherited_groups: 0,
                        record_damage,
                        owes_an_animation_plan: composition.owes_an_animation_plan,
                        owes_a_transition_step: composition.owes_a_transition_step,
                        composed_by_the_host: composition.composed_by_the_host,
                    });
                }
                let custom_highlights = self
                    .computed_group_sets
                    .custom_highlight_records(node)
                    .map(|(name, _)| super::PseudoElementTarget::custom_highlight(name))
                    .chain(
                        pseudo_element_records
                            .iter()
                            .map(|&(target, _)| target)
                            .filter(|target| target.is_custom_highlight()),
                    )
                    .fold(
                        SmallVec::<[super::PseudoElementTarget; 2]>::new(),
                        |mut targets, target| {
                            if !targets.contains(&target) {
                                targets.push(target);
                            }
                            targets
                        },
                    );
                for target in custom_highlights {
                    let old_pseudo_record = self
                        .computed_group_sets
                        .pseudo_style_record_of(node, target)
                        .unwrap_or(computed::FinalStyleRecordID::NONE);
                    let old_pseudo = old_pseudo_record.raw();
                    let new_pseudo_record = match pseudo_element_records.iter().find(|(held, _)| *held == target) {
                        Some((_, pseudo_record)) => {
                            self.note_container_unit_reads(node, pseudo_record, true);
                            self.prepare_position_try_random_bases(node, pseudo_record);
                            let pseudo_environment = self.pseudo_element_environment(
                                node,
                                pseudo_record,
                                record,
                                environment,
                                &mut scratch.minted,
                            );
                            let pseudo_record: &Arc<Record> =
                                &self.record_in_environment(pseudo_record, pseudo_environment);
                            let new_pseudo_record = self.install_record(pseudo_record, &mut scratch.installed);
                            if old_pseudo != 0 && old_pseudo != new_pseudo_record.raw() {
                                recent_pins.pin(old_pseudo, &mut installation.pinned_records, |record| {
                                    self.computed_group_sets.pin_style_record(record);
                                });
                            }
                            self.computed_group_sets
                                .assign_installed_pseudo_record_of(node, target, new_pseudo_record);
                            new_pseudo_record
                        }
                        None if old_pseudo == 0 && main_holds_pseudo(self, target) == 0 => continue,
                        None => computed::FinalStyleRecordID::NONE,
                    };
                    let new_pseudo = new_pseudo_record.raw();
                    if main_holds_pseudo(self, target) != new_pseudo {
                        installation.swaps.push(StyleSwap::new(
                            self,
                            node,
                            PseudoSlot::pseudo_element(target.kind),
                            target.name,
                            new_pseudo_record,
                        ));
                    }
                    if old_pseudo == new_pseudo {
                        continue;
                    }
                    let record_damage =
                        self.pseudo_element_record_damage(node, target.kind, old_pseudo, new_pseudo, new, false)
                            | bridge::FfiStyleInvalidationField::EngineComputed as u32;
                    self.note_pseudo_element_move(
                        &mut pseudo_elements,
                        node,
                        target.kind,
                        (old_pseudo, new_pseudo, new),
                        record_damage,
                        below_display_none,
                    );
                    if new_pseudo_record == computed::FinalStyleRecordID::NONE {
                        self.remove_computed_pseudo_of(node, target);
                    }
                }
            }
            let hidden_by_composition = live.hidden_by_composition.contains(&node) && self.record_is_display_none(new);
            let recheck_anchor_scopes =
                main_holds_new && crate::dom::anchor_name_map::holds_anchor_names(installed.computed_values().anchor());
            if old != new
                || !main_holds_new
                || hidden_by_composition
                || plan_owed
                || composition_owed
                || pseudo_elements.moved
                || self.container_effects_for_host.get(&node).is_some()
                || recheck_anchor_scopes
            {
                let sets = &self.computed_group_sets;
                let old_view = match old == 0 || below_display_none {
                    true => None,
                    false => sets.style_record_view(old),
                };
                let new_view = computed::StyleRecordView::of_host_record(installed);
                // Elements sharing a record share its effects. Index by slot, but compare the
                // entire identity including its generation. Only this installation reuses them.
                let recent = &mut recent_effects[new as usize % 32];
                if recent.0 != new {
                    *recent = (new, super::main_effects::record_effects(new_view));
                }
                let facts = super::main_effects::InstallationFacts {
                    host_facts,
                    new_record_effects: recent.1,
                    composed_by_the_host,
                    owes_an_animation_plan,
                    owes_a_transition_step,
                    inherits_sampled_custom_properties: parent
                        .is_some_and(|parent| self.element_samples_custom_properties(parent)),
                    old_environment: old_view.and_then(|_| sets.style_record_custom_property_environment(old)),
                    new_environment: environment,
                    // NB: A record the main thread already holds moves nothing, wherever the element stands.
                    element_damage: (old_view.is_some() || (old == new && main_holds_new)).then_some(record_damage),
                    old_record: old_view.and(computed::FinalStyleRecordID::from_raw(old)),
                    pseudo_elements,
                };
                let first_style = facts.element_damage.is_none();
                let mut effects = self.main_effects(node, old_view, new_view, facts);
                effects.effects = effects
                    .effects
                    .with(bridge::MainEffects::RECHECK_ANCHOR_SCOPES, recheck_anchor_scopes)
                    .with(bridge::MainEffects::CLEAR_HIDDEN_DESCENDANTS, hidden_by_composition);
                if effects
                    .effects
                    .intersects(bridge::MainEffects::CLEAR_HIDDEN_DESCENDANTS)
                {
                    scratch.note_effects_clear_hidden_descendants(node);
                }
                if first_style {
                    scratch.note_first_style(node);
                    if let Some(parent) = parent.filter(|&parent| {
                        scratch.takes_first_style(parent) && self.projection.parent(node) == Some(parent)
                    }) {
                        effects.first_style_parent = parent.raw();
                    }
                }
                installation.note_element_effects(effects, first_swap);
            }
            installation.end_element(node, first_swap);
            if let Some(adopted) = adopted {
                scratch
                    .adopted
                    .push((node, Arc::as_ptr(computed_record) as usize, adopted));
            }
        }
        let pending = &mut self.size_container_queries.invalidated_starting_styles;
        if !pending.is_empty() {
            for row in rows.iter().filter(|row| row.pseudo_kind == u8::MAX) {
                let node = StyleNodeID::from_raw(row.style_node).expect("an installed row names an element");
                pending.remove(&node);
                if pending.is_empty() {
                    break;
                }
            }
        }
        scratch.ordered = ordered;
        installation.document_damage = super::super::style_invalidation::document_damage(
            installation.effects.iter().map(InstalledElementEffects::damage),
        );
        rows
    }

    /// Animation, timeline and transition declarations share a group. If it is unchanged,
    /// one lookup of the previous record suffices for both checks. For an animation overlay
    /// we still need the full checks against the underlying style.
    fn can_skip_animation_checks(&self, node: StyleNodeID, old: computed::FinalStyleRecordID, new: &Record) -> bool {
        use crate::css::table_group_builder::group_index::ANIMATION;
        let facts = new.facts();
        if facts.declares_css_animations()
            || facts.declares_transitions()
            || self.css_defined_animations.node_runs_a_css_animation(node)
        {
            return false;
        }
        old == computed::FinalStyleRecordID::NONE
            || self.computed_group_sets.installed_record(old).is_some_and(|previous| {
                !previous.facts().declares_transitions()
                    && previous.payloads[ANIMATION].as_ptr() == new.payloads[ANIMATION].as_ptr()
            })
    }

    pub(super) fn rechecks_starting_style(
        &self,
        node: StyleNodeID,
        kind: u8,
        new: computed::FinalStyleRecordID,
    ) -> bool {
        if !self.size_container_queries.invalidated_starting_styles.contains(&node)
            || !self.record_declares_transitions(new)
        {
            return false;
        }
        match self.transition_baseline(node, kind) {
            None => false,
            Some(None) => true,
            Some(Some(record)) => {
                let before = computed::StyleRecordView::of_host_record(record);
                before.dependency_flags & computed::IN_DISPLAY_NONE_SUBTREE != 0
            }
        }
    }

    /// Whether a row moving `node` from the record the host holds, `old`, to the installed `new`
    /// one owes the host the transition step: the record beneath any composition moves, the host
    /// holds a style to start transitions from, and the record it moves from declares transitions
    /// or the move changes their declarations. Where the document has `@starting-style` rules, an
    /// element the host holds no style for, or none it renders, owes the step too where `new`
    /// declares transitions and is rendered, or has animations that may render it, as it starts
    /// them from its starting style.
    /// https://drafts.csswg.org/css-transitions-2/#starting-style
    fn row_owes_a_transition_step(
        &self,
        node: StyleNodeID,
        old: computed::FinalStyleRecordID,
        new: computed::FinalStyleRecordID,
    ) -> bool {
        let underlying = match old {
            computed::FinalStyleRecordID::NONE => None,
            old => self.computed_group_sets.underlying_style_record(old),
        };
        let is_rendered = |record: computed::FinalStyleRecordID| !self.record_is_in_display_none_subtree(record.raw());

        // NB: The host decides whether animations render the element only once it samples them over the record.
        let may_be_rendered = |record: computed::FinalStyleRecordID| {
            is_rendered(record)
                || self.projection.adjustment_facts(node) & bridge::element_adjustment_fact::HAS_ANIMATIONS != 0
        };

        // NB: The host holds no style for an element revealed below an ancestor, even where the engine kept its record.
        if self.document_style_computation_inputs.has_starting_style_rules
            && !underlying.is_some_and(|underlying| self.held_style_records.contains(node) && is_rendered(underlying))
            && may_be_rendered(new)
            && self.record_declares_transitions(new)
        {
            return true;
        }
        if underlying == Some(new) {
            return self.rechecks_starting_style(node, u8::MAX, new) && may_be_rendered(new);
        }
        let Some(underlying) = underlying else {
            return false;
        };
        let moves_transition_declarations = self.transition_declarations_moved(underlying.raw(), new.raw());
        self.decide_transition_step(node, underlying, moves_transition_declarations)
    }

    /// Note the inputs of the record just assigned to `node`.
    fn note_element_record(
        &mut self,
        node: StyleNodeID,
        record: &Record,
        new_record: computed::FinalStyleRecordID,
        adjustment_facts: u32,
    ) {
        // The containers the element's descendants ask about are the ones its new record describes.
        let available = self.record_supports_size_queries(node, record);
        self.size_container_queries.set_availability(node, available);
        // What its container-relative lengths read of the containers above it is the host's to
        // record, which restyles it when they resize.
        self.note_container_unit_reads(node, record, false);
        self.prepare_position_try_random_bases(node, record);
        if adjustment_facts & bridge::element_adjustment_fact::IS_DOCUMENT_ELEMENT != 0 {
            self.prepare_root_font_metrics_from_record(new_record);
        }
    }

    /// Keep for the host what the container-relative lengths of a record of `node`'s, or of one of
    /// its pseudo-elements, read of `node`'s query containers, which their installed records
    /// describe now. A pseudo-element's query containers include `node` itself.
    pub(super) fn note_container_unit_reads(&mut self, node: StyleNodeID, record: &Record, pseudo: bool) {
        if record.rare().reads.container_units == 0 {
            return;
        }
        let values = crate::css::computed_value_views::ComputedValuesView::of(&record.payloads);
        let inline_axis_is_horizontal = values.writing_mode() == crate::css::css_enums::writing_mode::HORIZONTAL_TB;
        let axes = crate::css::style_compute::container_relative_axes_read(
            record.rare().reads.container_units,
            inline_axis_is_horizontal,
        );
        self.note_length_reads_for_host(node, axes, pseudo, false);
    }

    /// Whether `node`, or an ancestor of it, was display:none before this installation, noting the
    /// answer for each element asked in `scratch`, which holds it for the elements this
    /// installation installed already.
    fn hidden_before(&self, node: StyleNodeID, scratch: &mut InstallScratch) -> bool {
        // The elements up to the nearest one with an answer, or the root, answered from the top down.
        let mut chain = std::mem::take(&mut scratch.chain);
        chain.clear();
        let mut ancestor = Some(node);
        let mut hidden = false;
        while let Some(current) = ancestor {
            if let Some(answer) = scratch.hidden_before(current) {
                hidden = answer;
                break;
            }
            chain.push(current);
            ancestor = self.projection.inheritance_parent(current);
        }
        for &current in chain.iter().rev() {
            // An element this installation has not reached yet holds the record it held before.
            let record = self
                .computed_group_sets
                .assigned_style_record(current)
                .map_or(0, computed::FinalStyleRecordID::raw);
            hidden = hidden || self.record_is_display_none(record);
            scratch.note_hidden_before(current, hidden);
        }
        scratch.chain = chain;
        hidden
    }

    /// Whether an ancestor of `node` that the installation installed already clears the styles of its descendants,
    /// noting the answer for each element asked in `scratch`.
    fn cleared_by_ancestor(&self, node: StyleNodeID, scratch: &mut InstallScratch) -> bool {
        if !scratch.any_effects_clear_hidden_descendants() {
            return false;
        }
        let mut chain = std::mem::take(&mut scratch.chain);
        chain.clear();
        let mut ancestor = self.projection.inheritance_parent(node);
        let mut cleared = false;
        while let Some(current) = ancestor {
            if let Some(answer) = scratch.cleared_below(current) {
                cleared = answer;
                break;
            }
            chain.push(current);
            ancestor = self.projection.inheritance_parent(current);
        }
        for &current in chain.iter().rev() {
            cleared = cleared || scratch.effects_clear_hidden_descendants(current);
            scratch.note_cleared_below(current, cleared);
        }
        scratch.chain = chain;
        cleared
    }

    /// Whether the host clears the styles of `node`'s descendants as `node` moves from a record whose display was none
    /// or not, `old_is_none`, to one whose display is none or not, `new_is_none`, the move changing the style groups of
    /// `inherited_groups_changed`, an `FfiStyleInvalidationField` inherited groups mask, and moving the element's
    /// custom-property environment or not. The descendants of an element entering display:none hold no styles, so
    /// they cannot become transition before-change styles. Those of an element that stays display:none have no boxes,
    /// so their styles only serve a CSSOM read or the subtree's reveal, both of which materialize them again: where
    /// what they inherit moves, they are cleared rather than computed again, unless an SVG element content can
    /// reference keeps its style among them.
    pub(crate) fn clears_hidden_descendants(
        &self,
        node: StyleNodeID,
        old_is_none: Option<bool>,
        new_is_none: bool,
        inherited_groups_changed: u32,
        environment_moved: bool,
    ) -> bool {
        match old_is_none {
            None => false,
            Some(false) => new_is_none,
            Some(true) => {
                new_is_none
                    && inherited_groups_changed != 0
                    && !environment_moved
                    && !self.has_referenceable_svg_descendant(node)
            }
        }
    }

    /// Whether a descendant of `node` in the flat tree that holds a style is an SVG element content can reference,
    /// which keeps its style while hidden. An element without a style holds none below it.
    fn has_referenceable_svg_descendant(&self, node: StyleNodeID) -> bool {
        let mut found = false;
        self.for_each_held_flat_tree_descendant(node, |state, element| {
            found = found || state.is_referenceable_in_display_none_subtree(element);
            !found
        });
        found
    }

    /// Notes that the host clears the styles of `node`'s descendants that hold one, in the flat tree, as it does for
    /// the descendants of a hidden element, and appends them to `cleared`, the host's list of the elements to clear.
    pub(crate) fn clear_hidden_descendants(&mut self, node: StyleNodeID, cleared: &mut Vec<u32>) {
        let first = cleared.len();
        self.for_each_held_flat_tree_descendant(node, |_, element| {
            cleared.push(element.raw());
            true
        });
        for &element in &cleared[first..] {
            self.set_held_style_record(
                StyleNodeID::from_raw(element).expect("a cleared descendant is an element"),
                None,
            );
        }
    }

    /// Calls `callback` with each descendant of `node` in the flat tree that holds a style, in no particular order,
    /// skipping the descendants of those that hold none, until it answers false. As in the walk with which the host
    /// clears the styles, a slottable is below the slot it is assigned to, and not reached from its host.
    fn for_each_held_flat_tree_descendant(
        &self,
        node: StyleNodeID,
        mut callback: impl FnMut(&Self, StyleNodeID) -> bool,
    ) {
        let projection = &self.projection;
        let mut pending: smallvec::SmallVec<[StyleNodeID; 32]> = smallvec::SmallVec::new();
        let push_children = |pending: &mut smallvec::SmallVec<[StyleNodeID; 32]>, parent: StyleNodeID| {
            pending.extend(projection.shadow_root_of(parent));
            let mut child = projection.first_element_child(parent);
            while let Some(current) = child {
                if projection.assigned_slot_of(current).is_none() {
                    pending.push(current);
                }
                child = projection.next_element_sibling(current);
            }
            pending.extend(
                projection
                    .assigned_nodes_of(parent)
                    .iter()
                    .copied()
                    .filter(|assigned| assigned.text_index().is_none()),
            );
        };
        push_children(&mut pending, node);
        while let Some(current) = pending.pop() {
            // A shadow root holds no style, but its children do.
            if projection.host_of(current).is_some() {
                push_children(&mut pending, current);
                continue;
            }
            if !self.held_style_records.contains(current) {
                continue;
            }
            if !callback(self, current) {
                return;
            }
            push_children(&mut pending, current);
        }
    }

    fn record_is_display_none(&self, record: u64) -> bool {
        self.computed_group_sets
            .style_record_payloads(record)
            .is_some_and(|payloads| {
                crate::css::computed_value_views::ComputedValuesView::of(payloads)
                    .display()
                    .is_none()
            })
    }

    /// The custom property environment of the record the engine computed for `node`, whose parent's record
    /// names `parent_environment`. A store the parent hands down is the environment it inherits; any
    /// other one is the element's previous environment where it holds the same values, and a new
    /// one otherwise, which the elements of `minted` sharing the store share.
    /// `record`, where the environment `environment` names is the one it holds the store of, or else a record holding
    /// what it does in that environment: a record a pass kept meeting the environment its element moved to since.
    pub(super) fn record_in_environment<'a>(
        &self,
        record: &'a Arc<Record>,
        environment: u64,
    ) -> std::borrow::Cow<'a, Arc<Record>> {
        if record.custom_property_environment() == environment {
            return std::borrow::Cow::Borrowed(record);
        }
        std::borrow::Cow::Owned(Arc::new(record.in_custom_property_environment(
            self.custom_property_environments.store(environment).cloned(),
        )))
    }

    pub(super) fn record_environment(
        &mut self,
        node: StyleNodeID,
        record: &Record,
        parent: Option<&Record>,
        parent_environment: u64,
        minted: &mut super::install_scratch::MintedEnvironments,
    ) -> u64 {
        // The element's own custom properties resolve over what its parent hands down, as the host's do.
        let inherited_environment = self.custom_property_environments.inheritable(parent_environment);
        let Some(store) = record.custom_properties() else {
            return inherited_environment;
        };
        let handed_down = parent.and_then(|parent| parent.inheritable_custom_properties());
        if handed_down.is_some_and(|handed_down| Arc::ptr_eq(handed_down, store)) {
            return inherited_environment;
        }
        if let Some(&identity) = minted.get(&PointerLookup::new(store, inherited_environment)) {
            return identity;
        }
        let registry = self.document_style_computation_inputs.custom_property_registry();
        let identity = match self.environment_resolving_to_the_same_values(node, None, store, registry) {
            Some(previous) => previous,
            None => self.custom_property_environments.adopt_engine_environment(
                store.clone(),
                record.inheritable_custom_properties(),
                inherited_environment,
                handed_down.map(|store| &**store),
                registry,
            ),
        };
        minted.insert(PointerKey::new(store, inherited_environment), identity);
        identity
    }

    /// The custom property environment of a pseudo-element's record the engine computed, over the
    /// environment of its originating element's `element` record.
    pub(super) fn pseudo_element_environment(
        &mut self,
        node: StyleNodeID,
        record: &Record,
        element: &Record,
        element_environment: u64,
        minted: &mut super::install_scratch::MintedEnvironments,
    ) -> u64 {
        // A pseudo-element's own custom properties resolve over what its element hands down, as the host's do.
        let inherited_environment = self.custom_property_environments.inheritable(element_environment);
        let Some(store) = record.custom_properties() else {
            return inherited_environment;
        };
        // NB: A pseudo-element declaring no custom properties holds what the element's computed record hands down,
        //     which is not the store of `element` where that is a copy in another environment. Naming the store over
        //     this environment would take it from the element above that holds it.
        if record
            .custom_declarations()
            .is_none_or(|declarations| declarations.is_empty())
            || element
                .inheritable_custom_properties()
                .as_ref()
                .is_some_and(|handed_down| Arc::ptr_eq(handed_down, store))
        {
            // NB: What the element's animations sampled over this environment is what it hands down.
            return match self.element_custom_property_data.get(&node) {
                Some(held) if held.sampled_over == Some(element_environment) => {
                    self.custom_property_environments.inheritable(held.identity)
                }
                _ => inherited_environment,
            };
        }
        if let Some(&identity) = minted.get(&PointerLookup::new(store, inherited_environment)) {
            return identity;
        }
        let registry = self.document_style_computation_inputs.custom_property_registry();
        // NB: A pseudo-element's record says nothing of what the store hands down, as it has no children to hand it to,
        //     and an element holding the same store shares this environment, so what its children inherit is the
        //     registrations' to say.
        let identity = self.custom_property_environments.adopt_engine_environment(
            store.clone(),
            None,
            inherited_environment,
            element.inheritable_custom_properties().map(|store| &**store),
            registry,
        );
        minted.insert(PointerKey::new(store, inherited_environment), identity);
        identity
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::TreeScopeID;
    use super::super::super::computed;
    use super::super::super::custom_property_environments::environment_identity;
    use super::super::test_support::*;
    use std::collections::HashMap;

    #[test]
    fn temporary_pins_compare_the_full_style_record_identity() {
        let mut recent = super::RecentStylePins::default();
        let mut held = Vec::new();
        let mut to_release = Vec::new();
        let first = 1;
        let next_generation = first + (1u64 << 32);
        for record in [first, first, next_generation, next_generation, first] {
            recent.pin(record, &mut to_release, |record| held.push(record));
        }
        assert_eq!(held, [first, next_generation, first]);
        assert_eq!(to_release, held);
    }

    #[test]
    fn only_a_fieldset_rebuilds_its_content_box_for_the_same_alignment_change() {
        use super::super::super::bridge::{ElementBoxKind, MainEffects};
        use super::super::super::style_invalidation::main_effects_of_damage;

        let (mut engine, nodes) = linear_document();
        let sheet = add_sheet(&mut engine, TreeScopeID::DOCUMENT);
        add_rules(
            &mut engine,
            sheet,
            "div { display: flex } .center { justify-content: center }",
        );
        add_class(&mut engine, nodes[1], "center");
        add_class(&mut engine, nodes[2], "center");
        start_live(&mut engine, nodes[0]);

        // Both boxes move from the third child's style to the same centered style.
        assert!(std::sync::Arc::ptr_eq(
            &live_record(&engine, nodes[1]),
            &live_record(&engine, nodes[2])
        ));
        engine.set_element_box_kind(nodes[2], ElementBoxKind::FieldSet);
        let old = live_record(&engine, nodes[3]);
        let state = &mut engine.retained;
        let installed = state.install_record(&old, &mut Default::default());
        let children = &nodes[1..=2];
        for &node in children {
            state.computed_group_sets.assign_installed_record(node, installed);
        }
        let ordered = [nodes[1], nodes[2]].map(|node| (node, state.projection.inheritance_parent(node)));
        let moves = state.element_moves(state.live_style.as_ref().unwrap(), &ordered);
        let rebuilds = |damage| {
            main_effects_of_damage(Some(damage), [])
                .0
                .intersects(MainEffects::REBUILD)
        };
        assert!(!rebuilds(moves[0].damage));
        assert!(rebuilds(moves[1].damage));
    }

    #[test]
    fn removing_timeline_and_transition_declarations_still_requires_animation_work() {
        let (mut engine, nodes) = document_with_children(3);
        let (root, timeline, transition) = (nodes[0], nodes[1], nodes[2]);
        let sheet = add_sheet(&mut engine, TreeScopeID::DOCUMENT);
        add_rules(
            &mut engine,
            sheet,
            ".timeline { scroll-timeline-name: --progress } .transition { transition: opacity 1s }",
        );
        add_class(&mut engine, timeline, "timeline");
        add_class(&mut engine, transition, "transition");
        start_live(&mut engine, root);
        engine.take_installation().note_held_by_the_host(&mut engine.retained);

        remove_class(&mut engine, timeline, "timeline");
        remove_class(&mut engine, transition, "transition");
        let rows = engine.run_style_update(root);
        assert!(
            rows.iter()
                .any(|row| row.style_node == timeline.raw() && row.owes_an_animation_plan)
        );
        assert!(
            rows.iter()
                .any(|row| row.style_node == transition.raw() && row.owes_a_transition_step)
        );
    }

    #[test]
    fn first_pass_transition_baselines_keep_the_first_style_of_each_target() {
        use crate::css::style::{TransitionBaseline, TransitionBaselines};

        let (mut engine, nodes) = document_with_children(2);
        let (root, child) = (nodes[0], nodes[1]);
        start_live(&mut engine, root);
        let record = live_record(&engine, root);
        let baseline = |node: crate::css::style::tree::StyleNodeID,
                        kind: u8,
                        record: Option<&std::sync::Arc<super::super::records::Record>>| {
            TransitionBaseline {
                node,
                pseudo_kind: kind,
                before_change_style: record.cloned(),
            }
        };
        let first = TransitionBaselines::of_first_pass(&[
            baseline(root, u8::MAX, None),
            baseline(child, 0, None),
            baseline(child, u8::MAX, None),
            baseline(child, 0, Some(&record)),
            baseline(child, 2, Some(&record)),
            baseline(child, 2, None),
        ]);

        engine.record_transition_baseline(root, u8::MAX, Some(record.clone()));
        engine.record_first_pass_transition_baselines(&first);
        engine.record_transition_baseline(child, u8::MAX, Some(record));
        assert!(engine.transition_baseline(root, u8::MAX).unwrap().is_some());
        assert!(engine.transition_baseline(child, u8::MAX).unwrap().is_none());
        assert!(engine.transition_baseline(child, 0).unwrap().is_none());
        assert!(engine.transition_baseline(child, 1).is_none());
        assert!(engine.transition_baseline(child, 2).unwrap().is_some());

        engine.release_transition_baselines();
        engine.record_first_pass_transition_baselines(&first);
        assert!(engine.transition_baseline(root, u8::MAX).unwrap().is_none());
        engine.release_transition_baselines();
        assert!(engine.transition_baseline(child, 0).is_none());
        assert!(first.get(child, 0).is_some());
    }

    #[test]
    fn an_unrelated_style_read_preserves_the_starting_style_recheck_after_a_resize() {
        use crate::css::css_tokenizer::TokenizerInput;
        use crate::css::parser::syntax_parser::parse_shared_stylesheet;
        use crate::css::rule::{NativeRuleList, read::RuleRef};

        let (mut engine, nodes) = document_with_children(3);
        let (container, unrelated, target) = (nodes[0], nodes[1], nodes[2]);
        let sheet = add_sheet(&mut engine, TreeScopeID::DOCUMENT);
        let rules = add_rules(
            &mut engine,
            sheet,
            ".container { container-type: inline-size; } .target { transition: opacity 1s; } .target { opacity: 0; }",
        );
        let source = TokenizerInput::Latin1(b"@container (width > 200px) {}");
        let query = NativeRuleList::from_parsed(parse_shared_stylesheet(source, None)).rule_at(0);
        let conditions = RuleRef::Materialized(&query).container().unwrap().clone();
        engine.set_rule_gated_by_container_query(rules[2]);
        engine.register_native_rule(rules[2], 1, 1, Default::default(), Box::new([conditions]), true);
        add_class(&mut engine, container, "container");
        add_class(&mut engine, target, "target");
        engine.document_style_computation_inputs.has_starting_style_rules = true;
        start_live(&mut engine, container);
        engine.take_installation().note_held_by_the_host(&mut engine.retained);
        engine.record_transition_baseline(target, u8::MAX, None);
        engine.set_element_size_container_query_facts(container, true, false);
        engine.set_element_size_container_query_facts(target, false, true);

        engine.record_size_container_query_dependents(container);
        let record = engine.computed_group_sets.assigned_style_record(target).unwrap();
        assert!(engine.rechecks_starting_style(target, u8::MAX, record));
        engine.demand_installation(unrelated).unwrap().unwrap();
        let rows = engine.run_style_update(container);
        let row = rows.iter().find(|row| row.style_node == target.raw()).unwrap();
        assert_eq!(row.old_style_record, row.new_style_record);
        assert!(row.owes_a_transition_step);
        assert!(engine.size_container_queries.invalidated_starting_styles.is_empty());
    }

    #[test]
    fn a_store_holding_what_the_record_of_an_element_holds_resolves_to_its_environment() {
        let (mut engine, nodes) = nested_document();
        let sheet = add_sheet(&mut engine, TreeScopeID::DOCUMENT);
        add_rules(&mut engine, sheet, ".theme { --theme: 1px; }");
        add_class(&mut engine, nodes[0], "theme");
        start_live(&mut engine, nodes[0]);

        let record = live_record(&engine, nodes[0]);
        let store = record.custom_properties().unwrap().clone();
        let state = &mut engine.retained;
        let registry = state.document_style_computation_inputs.custom_property_registry();
        let environment =
            state
                .custom_property_environments
                .adopt_engine_environment(store.clone(), None, 0, None, registry);
        let installed = state.computed_group_sets.install_derived_record(&record, 0, || {
            computed::record_dependency_flags(&record.facts(), &record.payloads)
        });
        state.computed_group_sets.assign_installed_record(nodes[0], installed);

        // NB: The element holds no environment of its own, as nothing lies over its record.
        assert!(!state.element_custom_property_data.contains_key(&nodes[0]));
        assert_eq!(
            state.environment_resolving_to_the_same_values(nodes[0], None, &store, registry),
            Some(environment)
        );
    }

    #[test]
    fn a_pseudo_element_inheriting_a_store_leaves_the_environment_of_its_holder() {
        let (mut engine, nodes) = nested_document();
        let sheet = add_sheet(&mut engine, TreeScopeID::DOCUMENT);
        add_rules(
            &mut engine,
            sheet,
            ".theme { --theme: 1px; } .other { --other: 2px; } .pseudo::before { content: \"x\"; }",
        );
        add_class(&mut engine, nodes[0], "theme");
        add_class(&mut engine, nodes[2], "pseudo");
        add_class(&mut engine, nodes[3], "other");
        start_live(&mut engine, nodes[0]);

        let root_store = live_record(&engine, nodes[0]).custom_properties().unwrap().clone();
        let other_store = live_record(&engine, nodes[3]).custom_properties().unwrap().clone();
        let element = live_record(&engine, nodes[2]);
        assert!(std::sync::Arc::ptr_eq(
            element.custom_properties().unwrap(),
            &root_store
        ));
        let pseudo_record = {
            let records = engine.retained.live_style.as_ref().unwrap().records();
            records.pseudo_element_records(nodes[2])[0].1.clone()
        };

        // The document element's environment names the store over nothing, and the element holds a copy of its record
        // in another environment, as one does below an ancestor whose environment has not moved yet.
        let state = &mut engine.retained;
        let registry = state.document_style_computation_inputs.custom_property_registry();
        let root_environment =
            state
                .custom_property_environments
                .adopt_engine_environment(root_store.clone(), None, 0, None, registry);
        let other_environment =
            state
                .custom_property_environments
                .adopt_engine_environment(other_store, None, 0, None, registry);
        let copy = state.record_in_environment(&element, other_environment).into_owned();

        let environment = state.pseudo_element_environment(
            nodes[2],
            &pseudo_record,
            &copy,
            other_environment,
            &mut HashMap::default(),
        );

        assert_eq!(environment, other_environment);
        assert_eq!(root_environment, environment_identity(&root_store));
        assert_eq!(
            state
                .custom_property_environments
                .engine_environment(root_environment)
                .map(|(_, parent)| parent),
            Some(0)
        );
    }
}
