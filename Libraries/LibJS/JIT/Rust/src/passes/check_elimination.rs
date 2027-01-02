/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Redundant check and load elimination.
//!
//! A forward dataflow analysis over the control flow graph computes, before
//! every node, what is known about values (see `Facts`): what kinds of value
//! they may be, which shapes and elements kinds objects may have, which
//! prototype chains are valid, which values passed which value checks, and
//! what named properties, bindings, element counts, elements and entries of
//! maps hold. Loop headers start optimistically with what holds on entry and
//! are revisited until the facts along the back edges stop changing.
//!
//! Branches on the kind of a value tell their targets what it is, and
//! become jumps where what is known decides them. So do branches on values
//! alone (comparisons, builtin tests), which go the way a branch on the same
//! values went before.
//!
//! With those facts, checks that already passed are removed, loads of a
//! property whose value is known are replaced by that value (including
//! values stored before, and the constants a value check established), and
//! shape switches on objects whose shapes are known only keep the cases
//! that can match, or become jumps.
//!
//! What uses a removed check relies on what the check tests, so it takes a
//! value that depends on what established that instead: the node that did on
//! every path to the check (see `Facts::anchor()`), which has to test all the
//! check does, and all that the check's input depended on. Otherwise later
//! passes could move what uses it above what it relies on. Checks for which
//! there is no such value stay, even where they are known to pass.
//!
//! Objects keep stable shapes (see `Dependency::StableShape`) while other
//! code runs, as long as the compiled code stays valid. The first shape
//! check that relies on that after other code ran becomes an `AssumeValid`,
//! and the code depends on the stable shapes known from then on.

use core::ops::ControlFlow;

use super::edit;
use super::edit::Replacements;
use super::facts::BranchKey;
use super::facts::BranchKeys;
use super::facts::ElementCount;
use super::facts::Established;
use super::facts::Facts;
use super::facts::Location;
use super::facts::Moved;
use super::facts::ValueKind;
use super::facts::elements_kind_implies;
use crate::bytecode::OpCode;
use crate::code::Dependency;
use crate::ir::BlockId;
use crate::ir::BranchCondition;
use crate::ir::ElementsKind;
use crate::ir::Graph;
use crate::ir::NodeId;
use crate::ir::Op;
use crate::ir::ShapeCheck;
use crate::ir::TypedArrayElement;
use crate::ir::value;
use crate::snapshot::CellId;
use crate::snapshot::Intrinsic;
use ak::Zone;
use ak::ZoneBitSet;
use ak::ZoneVec;

/// What the analysis decided for the nodes of one visit of the graph.
struct Decisions<'w> {
    replacements: Replacements<'w>,
    removed: ZoneBitSet<'w>,
    /// Control nodes to replace, with what.
    controls: ZoneVec<'w, (NodeId, NewControl<'w>)>,
    /// Shape checks that become `AssumeValid` nodes.
    assumptions: ZoneVec<'w, NodeId>,
    /// The stable shapes the code relies on staying stable.
    stable_shapes: ZoneVec<'w, CellId>,
    /// The cases of the shape switch being visited that can match.
    possible: ZoneVec<'w, (ShapeCheck, BlockId)>,
    /// The numbers that the facts name branch keys by. They last from one visit to the next, as facts do.
    branch_keys: BranchKeys<'w>,
}

/// Facts flowing along edges, each with the block the edge leads to.
type Edges<'w> = ZoneVec<'w, (BlockId, Facts<'w>)>;

/// What a control node is replaced with.
enum NewControl<'w> {
    Jump {
        target: BlockId,
    },
    /// A shape switch with fewer cases, each a shape and its target.
    ShapeSwitch {
        cases: &'w [(ShapeCheck, BlockId)],
    },
}

/// The decisions before the first block a backward edge leads to.
/// No later block can change the facts reaching these blocks. The
/// lists only grow, so it suffices to remember their lengths.
struct Prefix<'w> {
    end: usize,
    replacements: Replacements<'w>,
    removed: ZoneBitSet<'w>,
    controls: usize,
    assumptions: usize,
    stable_shapes: usize,
}

impl<'w> Decisions<'w> {
    fn save_prefix(&self, end: usize) -> Prefix<'w> {
        Prefix {
            end,
            replacements: self.replacements.clone(),
            removed: self.removed.clone(),
            controls: self.controls.len(),
            assumptions: self.assumptions.len(),
            stable_shapes: self.stable_shapes.len(),
        }
    }

    fn restore_prefix(&mut self, prefix: &Prefix<'w>) {
        self.replacements.clone_from(&prefix.replacements);
        self.removed.clone_from(&prefix.removed);
        self.controls.truncate(prefix.controls);
        self.assumptions.truncate(prefix.assumptions);
        self.stable_shapes.truncate(prefix.stable_shapes);
    }

    /// The value the analysis knows `value` as: what it is replaced by, and
    /// the value it refines (facts are about values, whatever refines them).
    fn value(&self, graph: &Graph, value: NodeId) -> NodeId {
        let mut value = self.replacements.resolve(value);
        loop {
            let unrefined = graph.unrefined(value);
            if unrefined == value {
                return value;
            }
            let replaced = self.replacements.resolve(unrefined);
            if replaced == value {
                return value;
            }
            value = replaced;
        }
    }
}

/// The edges out of a block, each with the slot of the facts along it in the `Store`.
type EdgeSlots<'w> = ZoneVec<'w, (BlockId, u32)>;

/// The facts that the visits of blocks hand on to later ones, in a step zone. Each is in a slot, which the tables of
/// `Round` name, so that a move of the facts in use copies those and nothing else.
struct Store<'f> {
    zone: &'f Zone,
    /// The facts of each slot, or none for a slot that is free.
    facts: ZoneVec<'f, Option<Facts<'f>>>,
    /// The facts along the edges into the block being visited, which is empty between visits.
    incoming: Edges<'f>,
    /// The facts along the edges out of the block being visited, which is empty between visits.
    outgoing: Edges<'f>,
}

impl<'f> Store<'f> {
    fn new_in(zone: &'f Zone) -> Self {
        Self {
            zone,
            facts: ZoneVec::new_in(zone),
            incoming: ZoneVec::new_in(zone),
            outgoing: ZoneVec::new_in(zone),
        }
    }

    /// Puts `facts` in a slot that `free` lists, or in a new one, and returns the slot.
    fn put(&mut self, facts: Facts<'f>, free: &mut ZoneVec<u32>) -> u32 {
        if let Some(slot) = free.pop() {
            self.facts[slot as usize] = Some(facts);
            return slot;
        }
        self.facts.push(Some(facts));
        u32::try_from(self.facts.len() - 1).expect("the facts in use fit in 2^32 slots")
    }

    /// Takes the facts of `slot`, which becomes free.
    fn take(&mut self, slot: u32, free: &mut ZoneVec<u32>) -> Facts<'f> {
        free.push(slot);
        self.facts[slot as usize].take().expect("a slot in use holds facts")
    }

    fn get(&self, slot: u32) -> &Facts<'f> {
        self.facts[slot as usize].as_ref().expect("a slot in use holds facts")
    }

    fn get_mut(&mut self, slot: u32) -> &mut Facts<'f> {
        self.facts[slot as usize].as_mut().expect("a slot in use holds facts")
    }

    /// The same facts in the same slots, in `zone`, with lists that are shared where they are here.
    fn move_to(self, zone: &Zone) -> Store<'_> {
        debug_assert!(self.incoming.is_empty() && self.outgoing.is_empty());
        let mut moved = Moved::new_in(zone);
        let facts = ZoneVec::from_iter_in(
            self.facts
                .iter()
                .map(|facts| facts.as_ref().map(|facts| facts.move_to(&mut moved))),
            zone,
        );
        Store {
            zone,
            facts,
            incoming: ZoneVec::new_in(zone),
            outgoing: ZoneVec::new_in(zone),
        }
    }
}

/// How many bytes a step zone of the pass may hold before the facts still in use move to the other one: twice what
/// they took right after the last move, and at least 1 MiB, so that the zone holds at most about three times the facts
/// in use, and the facts of small functions never move.
fn move_limit(kept: usize) -> usize {
    (2 * kept).max(1 << 20)
}

pub fn run(graph: &mut Graph, work: &Zone, steps: &mut [Zone; 2]) {
    // NB: The visits add no nodes to blocks, only constants.
    let mut decisions = Decisions {
        replacements: Replacements::new(graph, work),
        removed: ZoneBitSet::new_in(graph.nodes.len(), work),
        controls: ZoneVec::new_in(work),
        assumptions: ZoneVec::new_in(work),
        stable_shapes: ZoneVec::new_in(work),
        possible: ZoneVec::new_in(work),
        branch_keys: BranchKeys::new_in(work),
    };
    let mut round = Round::new(graph, &mut decisions, work);
    // NB: The facts of each block copy lists of the facts before it, which a zone takes back only all at once. So
    //     the visits stop when the store of the facts holds much more than after the last move, the facts in use
    //     move to the other step zone, and the zone they leave is reset.
    let [zone, other] = steps;
    let mut store = Store::new_in(zone);
    let mut kept = 0;
    loop {
        if round.run(&mut store, move_limit(kept)) {
            break;
        }
        let mut moved = store.move_to(other);
        kept = other.used();
        zone.reset();
        if round.run(&mut moved, move_limit(kept)) {
            break;
        }
        store = moved.move_to(zone);
        kept = zone.used();
        other.reset();
    }

    decisions.replacements.apply(graph);
    edit::remove_body_nodes(graph, &decisions.removed);
    for node in decisions.assumptions.drain_all() {
        graph.nodes[node.index()].op = Op::AssumeValid;
        graph.nodes[node.index()].inputs.clear();
        graph.nodes[node.index()].repr = None;
    }
    for shape in decisions.stable_shapes.drain_all() {
        graph.depend_on(Dependency::StableShape(shape));
    }
    let changed_control_flow = !decisions.controls.is_empty();
    for (node, control) in decisions.controls.drain_all() {
        match control {
            NewControl::Jump { target } => edit::make_jump(graph, node, target),
            NewControl::ShapeSwitch { cases } => {
                let zone = graph.zone;
                graph.nodes[node.index()].op = Op::ShapeSwitch {
                    shapes: zone.alloc_slice_from_iter(cases.iter().map(|(shape, _)| *shape)),
                    targets: zone.alloc_slice_from_iter(cases.iter().map(|(_, target)| *target)),
                };
            }
        }
    }
    if changed_control_flow {
        edit::clean_up_control_flow(graph, work);
    }
}

/// The rounds of visits of the blocks, until the facts stop changing, with what lasts from one visit to the next
/// apart from the facts themselves: the slots of the facts in the `Store`, which can move to another zone between
/// two visits.
struct Round<'a, 'g, 'w> {
    graph: &'a mut Graph<'g>,
    decisions: &'a mut Decisions<'w>,
    /// Edges out of each block. A successor takes the facts of a forward edge on its visit,
    /// except those leaving the prefix, which it needs again each round.
    /// The facts along a backward edge stay until its source can compare them with this round's.
    edges: ZoneVec<'w, EdgeSlots<'w>>,
    /// The slots of the store that are free.
    free: ZoneVec<'w, u32>,
    /// The first block to skip once a backward edge brings different facts
    /// into the next round. The block count means we have to visit them all.
    restart_at: Option<usize>,
    prefix: Option<Prefix<'w>>,
    /// The block to visit next in this round.
    next: usize,
}

impl<'a, 'g, 'w> Round<'a, 'g, 'w> {
    fn new(graph: &'a mut Graph<'g>, decisions: &'a mut Decisions<'w>, work: &'w Zone) -> Self {
        let block_count = graph.blocks.len();
        Self {
            graph,
            decisions,
            edges: ZoneVec::from_iter_in((0..block_count).map(|_| ZoneVec::new_in(work)), work),
            free: ZoneVec::new_in(work),
            restart_at: None,
            prefix: None,
            next: 0,
        }
    }

    /// Visits blocks until the facts stop changing, and returns true, or until `store` holds more than `limit` bytes
    /// before a visit, and returns false. It goes on where it stopped when it is called again.
    fn run(&mut self, store: &mut Store, limit: usize) -> bool {
        loop {
            if self.next == self.restart_at.unwrap_or(self.graph.blocks.len()) {
                let Some(end) = self.restart_at.take() else {
                    return true;
                };
                // A backward edge changed, so we must have seen its target.
                let prefix = self.prefix.as_ref().unwrap();
                // Outside the prefix every forward edge into a block we visited has
                // been taken. Free the ones into skipped blocks, leaving the backward
                // edges and the ones out of the prefix for the next round.
                if end < self.graph.blocks.len() {
                    for edges in &mut self.edges[prefix.end..end] {
                        edges.retain(|(target, slot)| {
                            if target.index() < end {
                                return true;
                            }
                            store.take(*slot, &mut self.free);
                            false
                        });
                    }
                }
                self.decisions.restore_prefix(prefix);
                self.next = prefix.end;
                continue;
            }
            if store.zone.used() > limit {
                return false;
            }
            if self.prefix.is_none()
                && self.graph.blocks[self.next]
                    .predecessors
                    .iter()
                    .any(|from| from.index() >= self.next)
            {
                self.prefix = Some(self.decisions.save_prefix(self.next));
            }
            self.visit(store, self.next);
            self.next += 1;
        }
    }

    /// Only backward edges can change the next round's inputs. Once we know
    /// we need another round, stop after the last block that has one.
    fn note_change(&mut self, block: usize) {
        let mut end = self.graph.blocks.len();
        while end > block + 1 {
            let from = BlockId::from_index(end - 1);
            if self.graph.successors(from).iter().any(|to| to.index() <= from.index()) {
                break;
            }
            end -= 1;
        }
        self.restart_at = Some(end);
    }

    /// Frees the slots of the edges out of `block`.
    fn clear_edges(&mut self, store: &mut Store, block: usize) {
        for (_, slot) in self.edges[block].drain_all() {
            store.take(slot, &mut self.free);
        }
    }

    /// Visits `block`, with the facts along the edges into it, and hands on the facts along the edges out of it.
    fn visit(&mut self, store: &mut Store, block: usize) {
        let block_id = BlockId::from_index(block);
        let mut incoming = store.incoming.take();
        let facts = facts_at_entry(
            self.graph,
            block_id,
            self.prefix.as_ref().map_or(0, |prefix| prefix.end),
            (&mut self.edges, store, &mut self.free, &mut incoming),
            self.decisions,
        );
        store.incoming = incoming;
        let Some(facts) = facts else {
            // If this block became unreachable, its old backward edges disappear too.
            if self.restart_at.is_none() && !self.edges[block].is_empty() {
                self.note_change(block);
            }
            self.clear_edges(store, block);
            return;
        };
        let mut outgoing = store.outgoing.take();
        visit_block(self.graph, block_id, facts, self.decisions, &mut outgoing);
        // If the backward edges bring the same facts, every block would see the
        // same inputs again. We only revisit blocks outside the prefix, so the
        // forward edges from our last visit have all been taken by now.
        if self.restart_at.is_none() {
            let previous = self.edges[block]
                .iter()
                .map(|(target, slot)| (*target, store.get(*slot)));
            let current = outgoing
                .iter()
                .filter(|(target, _)| target.index() <= block)
                .map(|(target, facts)| (*target, facts));
            if !previous.eq(current) {
                self.note_change(block);
            }
        }
        self.clear_edges(store, block);
        for (target, facts) in outgoing.drain_all() {
            let slot = store.put(facts, &mut self.free);
            self.edges[block].push((target, slot));
        }
        store.outgoing = outgoing;
    }
}

/// The facts at the start of `block`, which takes them from the edges into
/// it: what holds on every edge into it from a visited predecessor. Edges
/// from predecessors not visited yet in this round bring what they knew
/// in the previous round. In the first round we have only forward edges.
/// Roots start knowing nothing, except that the code is valid: invalidated
/// code is discarded, so nothing enters it.
///
/// A phi of a block that no back edge leads to is of a kind one of its
/// inputs is, where it comes from.
///
/// Takes the facts of forward edges, except those from blocks before
/// the first one to revisit. These stay for the next round, as do
/// backward edges, whose sources check their facts. `incoming` is a list
/// for the facts along the edges into the block, which is empty and stays
/// empty.
fn facts_at_entry<'f>(
    graph: &Graph,
    block: BlockId,
    first_revisited: usize,
    (edges, store, free, incoming): (&mut [EdgeSlots], &mut Store<'f>, &mut ZoneVec<u32>, &mut Edges<'f>),
    decisions: &Decisions,
) -> Option<Facts<'f>> {
    let zone = store.zone;
    let data = graph.block(block);
    let predecessors = &data.predecessors[..];
    let phis = &data.phis;
    if predecessors.is_empty() {
        let mut facts = Facts::new_in(zone);
        facts.assume_code_valid();
        return Some(facts);
    }
    // With just one predecessor on a forward edge and no phis, there's nothing to merge.
    if let [predecessor] = predecessors
        && predecessor.index() < block.index()
        && phis.is_empty()
    {
        let edges = &mut edges[predecessor.index()];
        let index = edges.iter().position(|(target, _)| *target == block)?;
        if predecessor.index() < first_revisited {
            return Some(store.get_mut(edges[index].1).share());
        }
        let (_, slot) = edges.remove(index);
        return Some(store.take(slot, free));
    }
    let mut has_back_edge = false;
    for predecessor in predecessors {
        let edges = &mut edges[predecessor.index()];
        let backward = predecessor.index() >= block.index();
        if backward || predecessor.index() < first_revisited {
            has_back_edge |= backward;
            // Each predecessor occurs once per edge. Read all its edges to this block together.
            if graph.successors(*predecessor).len() > 1 && incoming.iter().any(|(from, _)| from == predecessor) {
                continue;
            }
            for (target, slot) in edges.iter() {
                if *target == block {
                    incoming.push((*predecessor, store.get_mut(*slot).share()));
                }
            }
            continue;
        }
        let mut index = 0;
        while index < edges.len() {
            if edges[index].0 == block {
                let (_, slot) = edges.remove(index);
                incoming.push((*predecessor, store.take(slot, free)));
            } else {
                index += 1;
            }
        }
    }
    // A block with phis is the only successor of each of its predecessors (see verify_edges()).
    // With facts from every predecessor, we have one set per input, in the order of the inputs.
    let knows_phi_inputs = !has_back_edge && !phis.is_empty() && incoming.len() == predecessors.len();
    if !knows_phi_inputs {
        return match incoming.len() {
            0 => None,
            1 => incoming.pop().map(|(_, facts)| facts),
            _ => Some(Facts::merge(zone, incoming.drain_all().map(|(_, facts)| facts))),
        };
    }
    debug_assert!(incoming.iter().map(|(from, _)| from).eq(predecessors.iter()));
    let mut facts = Facts::merge(zone, incoming.iter_mut().map(|(_, facts)| facts.share()));
    for phi in phis {
        let inputs = graph
            .node(*phi)
            .inputs
            .iter()
            .zip(incoming.iter())
            .map(|(input, (_, facts))| (facts, decisions.value(graph, *input)));
        facts.set_phi_kinds(graph, *phi, inputs);
    }
    incoming.clear();
    Some(facts)
}

/// Applies the nodes of `block` to `facts`, recording decisions, and adds
/// the facts flowing along each of its outgoing edges to `edges`.
fn visit_block<'f>(
    graph: &mut Graph,
    block: BlockId,
    mut facts: Facts<'f>,
    decisions: &mut Decisions,
    edges: &mut Edges<'f>,
) {
    if facts.has_unexposed_objects() {
        // NB: A phi makes another value of the objects it merges, which anything
        //     may see.
        for phi in &graph.block(block).phis {
            for input in &graph.node(*phi).inputs {
                facts.expose(decisions.value(graph, *input));
            }
        }
    }
    for index in 0..graph.block(block).body.len() {
        let node = graph.block(block).body[index];
        visit_node(graph, node, &mut facts, decisions);
    }
    let control = graph.control_id(block);
    // A branch on the kind of a value (or of the elements of an object)
    // knows it where it holds, and only keeps the edge that what is known
    // already decides.
    if let Op::Branch {
        condition,
        if_true,
        if_false,
    } = graph.node(control).op
        && Facts::is_about_kinds(condition)
    {
        let value = decisions.value(graph, graph.node(control).inputs[0]);
        if let Some(holds) = facts.decides(graph, value, condition) {
            let target = if holds { if_true } else { if_false };
            decisions.controls.push((control, NewControl::Jump { target }));
            edges.push((target, facts));
            return;
        }
        let mut passed = facts.share();
        passed.set_passed(value, condition);
        facts.set_failed(value, condition);
        edges.push((if_true, passed));
        edges.push((if_false, facts));
        return;
    }
    // A branch on values alone goes the way a branch on the same values
    // went before.
    if let Op::Branch { .. } = graph.node(control).op {
        let Some(undecided) = visit_value_branch(graph, control, facts, decisions, edges) else {
            return;
        };
        facts = undecided;
    }
    let Op::ShapeSwitch { shapes, targets } = graph.node(control).op else {
        let successors = graph.successors(block);
        let Some((last, others)) = successors.split_last() else {
            return;
        };
        for successor in others {
            edges.push((*successor, facts.share()));
        }
        edges.push((*last, facts));
        return;
    };
    let object = decisions.value(graph, graph.node(control).inputs[0]);
    // NB: Shapes known only while the code is valid would need a check.
    let known = facts.shapes(object).filter(|_| !facts.is_unvalidated(object));
    let mut possible = decisions.possible.take();
    possible.clear();
    possible.extend(
        shapes
            .iter()
            .copied()
            .zip(targets.iter().copied())
            .filter(|(shape, _)| known.is_none_or(|known| known.contains(shape))),
    );
    let covers_known =
        known.is_some_and(|known| known.iter().all(|shape| possible.iter().any(|(case, _)| case == shape)));
    match possible.as_slice() {
        [(_, target)] if covers_known => decisions.controls.push((control, NewControl::Jump { target: *target })),
        _ if possible.len() < shapes.len() && !possible.is_empty() => {
            let cases = possible.zone().alloc_slice_copy(&possible);
            decisions.controls.push((control, NewControl::ShapeSwitch { cases }));
        }
        _ => {}
    }
    for (shape, target) in &possible {
        let mut case_facts = facts.share();
        case_facts.set_shapes(object, &[*shape]);
        edges.push((*target, case_facts));
    }
    decisions.possible = possible;
}

/// The edges of the branch `control` on values alone. It goes the way a
/// branch on the same values went before. Gives `facts` back where it
/// is no such branch.
fn visit_value_branch<'f>(
    graph: &Graph,
    control: NodeId,
    mut facts: Facts<'f>,
    decisions: &mut Decisions,
    edges: &mut Edges<'f>,
) -> Option<Facts<'f>> {
    let branch = graph.node(control);
    let Op::Branch {
        condition,
        if_true,
        if_false,
    } = branch.op
    else {
        return Some(facts);
    };
    // A branch key describes at most two inputs.
    let resolve = |value| decisions.value(graph, value);
    let inputs: &[NodeId] = match &branch.inputs[..] {
        [] => &[],
        &[input] => &[resolve(input)],
        &[left, right] => &[resolve(left), resolve(right)],
        _ => return Some(facts),
    };
    // NB: A value of a known kind is no empty value (like a binding that
    //     is initialized, which a store of it checks).
    if let BranchCondition::TaggedEquals { equal } = condition
        && graph.constant_value(inputs[1]) == Some(value::EMPTY)
        && facts.value_kind(inputs[0]).is_some()
    {
        let target = if equal { if_false } else { if_true };
        decisions.controls.push((control, NewControl::Jump { target }));
        edges.push((target, facts));
        return None;
    }
    let Some(key) = BranchKey::of(graph, condition, inputs) else {
        return Some(facts);
    };
    let mut passed = match facts.split_on_branch(decisions.branch_keys.id(key)) {
        ControlFlow::Break(holds) => {
            let target = if holds { if_true } else { if_false };
            decisions.controls.push((control, NewControl::Jump { target }));
            edges.push((target, facts));
            return None;
        }
        ControlFlow::Continue(passed) => passed,
    };
    // Some nodes have a known result kind on the edge where they succeeded.
    if let BranchCondition::TaggedEquals { equal } = condition
        && graph.constant_value(inputs[1]) == Some(value::EMPTY)
    {
        let not_empty = if equal { &mut facts } else { &mut passed };
        match graph.node(inputs[0]).op {
            Op::ConcatenateStrings { .. } | Op::IntegerToString => {
                not_empty.set_value_kind(inputs[0], ValueKind::String);
            }
            // NB: A read past the end gives undefined, which is no object.
            Op::ProbeDirectIndexedGetter { reads_past_end: false } => not_empty.set_object(inputs[0]),
            _ => {}
        }
    }
    edges.push((if_true, passed));
    edges.push((if_false, facts));
    None
}

/// Whether input `index` of a node with `op` is an object whose properties
/// (or shape) the node accesses, and nothing else.
fn accesses_properties(op: &Op, index: usize) -> bool {
    match op {
        Op::CheckObject | Op::CellAddress => index == 0,
        Op::CheckShape { .. }
        | Op::ShapeSwitch { .. }
        | Op::LoadNamed { .. }
        | Op::CheckAccessorFunction { .. }
        | Op::LoadAccessorFunction { .. } => true,
        Op::InitializeNamed { .. } | Op::StoreNamed { .. } | Op::AddNamed { .. } => index != 1,
        _ => false,
    }
}

fn visit_node(graph: &mut Graph, node_id: NodeId, facts: &mut Facts, decisions: &mut Decisions) {
    let node = graph.node(node_id);
    let input = |index: usize| decisions.value(graph, node.inputs[index]);
    if facts.has_unexposed_objects() {
        for (index, &value) in node.inputs.iter().enumerate() {
            if !accesses_properties(&node.op, index) {
                facts.expose(decisions.value(graph, value));
            }
        }
        for value in graph.legacy_argument_values_read_by(node_id, |_| true) {
            facts.expose(decisions.value(graph, value));
        }
    }
    // The checks below can both tell us something about their input and refine
    // it for later uses. Resolve the input only once for both.
    let mut refined = None;
    let mut checked_input = || {
        let value = input(0);
        debug_assert_eq!(node.op.refined_input(), Some(0));
        refined = node.repr.map(|_| value);
        value
    };
    // NB: A check known to pass is replaced by a value that depends on what it is known from, and stays where there
    //     is none. What a value is by itself, like a constant, needs nothing but the check's own input.
    let mut replacement = None;
    let mut can_remove_check = |facts: &Facts, value, established| {
        if node.repr.is_none() {
            return true;
        }
        replacement = match established {
            None => Some(decisions.replacements.resolve(node.inputs[0])),
            Some(established) => established_value(graph, facts, decisions, node_id, value, established),
        };
        replacement.is_some()
    };
    let mut remove = false;
    let mut becomes_assumption = false;
    match node.op {
        Op::CheckString => {
            let value = checked_input();
            let constant = graph
                .constant_value(value)
                .is_some_and(|bits| value::tag(bits) == value::STRING_TAG);
            remove = constant && can_remove_check(facts, value, None)
                || facts.value_kind(value) == Some(ValueKind::String)
                    && can_remove_check(facts, value, Some(Established::String));
            facts.set_value_kind(value, ValueKind::String);
        }
        Op::CheckObject => {
            let value = checked_input();
            let is_object_constant = graph
                .constant_value(value)
                .is_some_and(|bits| crate::ir::value::tag(bits) == crate::ir::value::OBJECT_TAG);
            remove = is_object_constant && can_remove_check(facts, value, None)
                || facts.is_object(value) && can_remove_check(facts, value, Some(Established::Object));
            facts.set_object(value);
        }
        Op::CheckShape { shapes } => {
            let object = checked_input();
            remove = facts
                .shapes(object)
                .is_some_and(|known| known.iter().all(|shape| shapes.contains(shape)))
                && can_remove_check(facts, object, Some(Established::Shapes));
            if remove && facts.is_unvalidated(object) {
                // The object still has its stable shape if the code is still
                // valid, and so do all objects with known shapes after this.
                if !facts.is_code_valid() {
                    remove = false;
                    becomes_assumption = true;
                    decisions.assumptions.push(node_id);
                    if let Some(replacement) = replacement {
                        decisions.replacements.replace(node_id, replacement);
                    }
                    facts.assume_code_valid();
                }
                validate(facts, &graph.stable_shapes, decisions);
            } else if !remove {
                facts.set_shapes(object, shapes);
            }
        }
        // NB: Values that pass are int32 values.
        Op::CheckInt32 => facts.set_value_kind(input(0), ValueKind::Int32),
        // NB: ConcatString makes a string, also in its slow path, which may
        //     run other code.
        ref op @ Op::CallSlowPath {
            opcode: OpCode::ConcatString,
            ..
        } => {
            facts.apply(&op.properties(), &graph.stable_shapes);
            facts.set_value_kind(node_id, ValueKind::String);
        }
        Op::CheckPrototypeChainValid { validity } => {
            remove = facts.is_prototype_chain_valid(validity);
            facts.set_prototype_chain_valid(validity);
        }
        Op::CheckValue { expected, .. } => {
            let value = checked_input();
            remove = graph.constant_value(value) == Some(expected) && can_remove_check(facts, value, None)
                || facts.is_checked_value(value, expected) && can_remove_check(facts, value, Some(Established::Value));
            if !remove {
                facts.set_checked_value(value, expected);
                // A checked load of a property or a binding makes it known
                // to hold the constant.
                if let Some(
                    location @ (Location::Named { .. } | Location::GlobalBinding { .. } | Location::Binding { .. }),
                ) = accessed_location(graph, decisions, value)
                    && facts.contents(location) == Some(value)
                {
                    let constant = graph.constant(expected);
                    facts.set_contents(location, constant);
                }
            }
        }
        Op::LoadNamed { .. }
        | Op::LoadDirectGetter { .. }
        | Op::LoadGlobalBinding { .. }
        | Op::LoadImmutableEnvironmentBinding { .. }
        | Op::LoadEnvironmentBinding { .. }
        | Op::LoadElementsLength
        | Op::LoadElementsCapacity
        | Op::LoadTypedArrayLength
        | Op::LoadTypedArrayDataOffset
        | Op::LoadDateValue
        | Op::LoadElementAt { .. }
        | Op::CallIntrinsic {
            intrinsic: Intrinsic::MapLookup | Intrinsic::WeakMapLookup,
        } => {
            let location = accessed_location(graph, decisions, node_id).expect("loads load a location");
            remove = reuse_contents(facts, location, node_id, decisions);
        }
        Op::AssumeValid => {
            remove = facts.is_code_valid();
            facts.assume_code_valid();
            validate(facts, &graph.stable_shapes, decisions);
        }
        Op::StoreGlobalBinding { environment, index } => {
            facts.forget_bindings_at(index);
            facts.set_contents(Location::GlobalBinding { environment, index }, input(0));
        }
        Op::StoreEnvironmentBinding { index } => {
            facts.forget_bindings_at(index);
            let location = Location::Binding {
                environment: input(0),
                index,
            };
            facts.set_contents(location, input(1));
        }
        // A store clobbers other possibly aliasing elements. Remember the
        // new value only if a load returns it without any conversion.
        Op::StoreElementAt {
            kind:
                ElementsKind::Packed
                | ElementsKind::Holey
                | ElementsKind::TypedArray(TypedArrayElement::Int32 | TypedArrayElement::Float64),
        } => {
            facts.apply(&node.op.properties(), &graph.stable_shapes);
            let location = accessed_location(graph, decisions, node_id).expect("element stores have a location");
            facts.set_contents(location, input(2));
        }
        Op::StoreNamed { offset, .. } => facts.store_named(input(0), offset, input(1)),
        Op::AddNamed { offset, shape, .. } => {
            // NB: Values known to have the old shape may be the object, which
            //     has the new one now. No object had the new property before.
            let object = input(0);
            facts.forget_shapes_of(object);
            facts.set_object(object);
            facts.set_shapes(
                object,
                &[ShapeCheck {
                    shape,
                    dictionary_generation: None,
                }],
            );
            facts.set_anchor(object, Established::Shapes, node_id);
            facts.set_contents(Location::Named { object, offset }, input(1));
        }
        Op::CheckElements { kind } => {
            let object = checked_input();
            // NB: A holey access takes packed elements too.
            let implies = |known| elements_kind_implies(known, kind) == Some(true);
            // NB: Typed arrays never change their kind of elements.
            let constant_implies = graph
                .constant_value(object)
                .and_then(|bits| graph.typed_array_constants.iter().find(|(value, _)| *value == bits))
                .is_some_and(|(_, array)| implies(ElementsKind::TypedArray(array.element)));
            let known_implies = facts.elements_kind(object).is_some_and(implies);
            remove = constant_implies && can_remove_check(facts, object, None)
                || known_implies && can_remove_check(facts, object, Some(Established::ElementsKind));
            facts.set_object(object);
            if !remove && !known_implies {
                facts.set_elements_kind(object, kind);
            }
        }
        Op::AllocateObject {
            shape, property_count, ..
        } => {
            // A new object of the shape, with every property undefined.
            new_object(facts, node_id);
            facts.set_unexposed(node_id);
            facts.set_shapes(
                node_id,
                &[ShapeCheck {
                    shape,
                    dictionary_generation: None,
                }],
            );
            facts.set_anchor(node_id, Established::Shapes, node_id);
            let undefined = graph.constant(crate::ir::value::UNDEFINED);
            for offset in 0..property_count {
                facts.set_contents(
                    Location::Named {
                        object: node_id,
                        offset,
                    },
                    undefined,
                );
            }
        }
        Op::InitializeNamed { offset } => {
            // NB: Nothing else can see the object yet, so no other object's
            //     property is the same one.
            facts.set_contents(
                Location::Named {
                    object: input(0),
                    offset,
                },
                input(1),
            );
        }
        // NB: SliceArguments is a runtime call that makes a new array and
        //     runs nothing else.
        Op::AllocateFunction { .. } | Op::SliceArguments => new_object(facts, node_id),
        Op::AllocateArray { count, shared } => {
            new_object(facts, node_id);
            if count != 0 {
                let kind = if shared.is_some() {
                    ElementsKind::PackedOrShared
                } else {
                    ElementsKind::Packed
                };
                facts.set_elements_kind(node_id, kind);
                facts.set_anchor(node_id, Established::ElementsKind, node_id);
            }
        }
        Op::CheckAppendableArray | Op::CheckArray | Op::CheckDate | Op::CheckTypedArray => {
            facts.set_object(checked_input());
        }
        ref op => {
            refined = node.repr.and_then(|_| op.refined_input()).map(input);
            facts.apply(&op.properties(), &graph.stable_shapes);
        }
    }
    debug_assert_eq!(
        refined.is_some(),
        graph.node(node_id).repr.is_some() && graph.node(node_id).op.refined_input().is_some()
    );
    if remove {
        if let Some(replacement) = replacement {
            decisions.replacements.replace(node_id, replacement);
        }
        decisions.removed.insert(node_id.index());
    } else if let Some(value) = refined
        && !becomes_assumption
    {
        set_anchors(&graph.node(node_id).op, node_id, value, facts);
    }
}

/// Records what the check or refinement `node` of `value` with `op`, which stays, establishes about the value.
fn set_anchors(op: &Op, node: NodeId, value: NodeId, facts: &mut Facts) {
    // NB: Nothing changes that a value is an object, so what established it first serves the most uses.
    if establishes_object(op) && facts.anchor(value, Established::Object).is_none() {
        facts.set_anchor(value, Established::Object, node);
    }
    let established = match op {
        Op::CheckString
        | Op::Refine {
            condition: BranchCondition::String,
            holds: true,
        } => Established::String,
        Op::CheckShape { .. }
        | Op::Refine {
            condition: BranchCondition::Shape(_),
            holds: true,
        } => Established::Shapes,
        Op::CheckElements { .. }
        | Op::Refine {
            condition: BranchCondition::ElementsKind(_),
            holds: true,
        } => Established::ElementsKind,
        Op::CheckValue { .. } => Established::Value,
        _ => return,
    };
    facts.set_anchor(value, established, node);
}

/// Whether a value that passed a node with `op`, or that it made, is an object.
fn establishes_object(op: &Op) -> bool {
    op.checks_object()
        || matches!(
            op,
            Op::AllocateObject { .. } | Op::AllocateFunction { .. } | Op::AllocateArray { .. } | Op::SliceArguments
        )
}

/// Whether what passed a node with `op` passes the check (or the refinement) `test` of the same value too.
fn establishes(op: &Op, test: &Op) -> bool {
    match test {
        Op::CheckString
        | Op::Refine {
            condition: BranchCondition::String,
            holds: true,
        } => matches!(
            op,
            Op::CheckString
                | Op::Refine {
                    condition: BranchCondition::String,
                    holds: true
                }
        ),
        Op::CheckObject
        | Op::Refine {
            condition: BranchCondition::Object,
            holds: true,
        } => establishes_object(op),
        Op::CheckShape { shapes } => establishes_shapes(op, shapes),
        Op::Refine {
            condition: BranchCondition::Shape(shape),
            holds: true,
        } => establishes_shapes(op, core::slice::from_ref(shape)),
        Op::CheckElements { kind }
        | Op::Refine {
            condition: BranchCondition::ElementsKind(kind),
            holds: true,
        } => {
            let known = match op {
                Op::CheckElements { kind }
                | Op::Refine {
                    condition: BranchCondition::ElementsKind(kind),
                    holds: true,
                } => *kind,
                Op::AllocateArray { count, shared } if *count != 0 => {
                    if shared.is_some() {
                        ElementsKind::PackedOrShared
                    } else {
                        ElementsKind::Packed
                    }
                }
                _ => return false,
            };
            elements_kind_implies(known, *kind) == Some(true)
        }
        Op::CheckValue { expected, .. } => {
            matches!(op, Op::CheckValue { expected: known, .. } if known == expected)
        }
        _ => false,
    }
}

/// Whether what passed a node with `op`, or what it made or changed, has one of `shapes`.
fn establishes_shapes(op: &Op, shapes: &[ShapeCheck]) -> bool {
    match op {
        Op::CheckShape { shapes: known } => known.iter().all(|shape| shapes.contains(shape)),
        Op::Refine {
            condition: BranchCondition::Shape(shape),
            holds: true,
        } => shapes.contains(shape),
        Op::AllocateObject { shape, .. } | Op::AddNamed { shape, .. } => shapes.contains(&ShapeCheck {
            shape: *shape,
            dictionary_generation: None,
        }),
        _ => false,
    }
}

/// How many refinements of one value `refinements_of()` follows.
const REFINEMENT_LIMIT: usize = 16;

/// `value` and what it refines, after the replacements: the nodes that what uses the value depends on. Ends after
/// `REFINEMENT_LIMIT` nodes, as replacements from a round that is not the last can lead back to where they started.
fn refinements_of(graph: &Graph, decisions: &Decisions, value: NodeId) -> impl Iterator<Item = NodeId> {
    let mut next = Some(decisions.replacements.resolve(value));
    core::iter::from_fn(move || {
        let node = next?;
        next = graph
            .node(node)
            .op
            .refined_input()
            .map(|index| decisions.replacements.resolve(graph.node(node).inputs[index]));
        Some(node)
    })
    .take(REFINEMENT_LIMIT)
}

/// What can replace the check `check` of `value`, which is known to pass from what `established` it: a value that
/// depends on the node that did, and on everything that the check's input depends on.
fn established_value(
    graph: &Graph,
    facts: &Facts,
    decisions: &Decisions,
    check: NodeId,
    value: NodeId,
    established: Established,
) -> Option<NodeId> {
    let anchor = facts.anchor(value, established)?;
    let check = graph.node(check);
    // NB: What is known can be more than what the anchor tests, such as from branches that failed.
    if !establishes(&graph.node(anchor).op, &check.op) {
        return None;
    }
    let input = decisions.replacements.resolve(check.inputs[0]);
    // NB: AddNamed makes no value. What uses the object after it reads what it writes, so it stays behind it.
    let anchored = match graph.node(anchor).op {
        Op::AddNamed { .. } => decisions.replacements.resolve(graph.node(anchor).inputs[0]),
        _ => decisions.replacements.resolve(anchor),
    };
    if refinements_of(graph, decisions, input).any(|node| node == anchored) {
        return Some(input);
    }
    let is_covered = |node: NodeId| {
        let test = &graph.node(node);
        if test.op.refined_input().is_none() {
            return true;
        }
        // NB: Shapes and kinds of elements change, so only what established the current ones counts.
        let current = match test.op {
            Op::CheckShape { .. }
            | Op::Refine {
                condition: BranchCondition::Shape(_),
                ..
            } => Some(Established::Shapes),
            Op::CheckElements { .. }
            | Op::Refine {
                condition: BranchCondition::ElementsKind(_),
                ..
            } => Some(Established::ElementsKind),
            _ => None,
        };
        let current = current.map(|established| facts.anchor(value, established));
        refinements_of(graph, decisions, anchored).any(|other| {
            other == node
                || current.is_none_or(|current| current == Some(other)) && establishes(&graph.node(other).op, &test.op)
        })
    };
    let mut count = 0;
    let covers_input = refinements_of(graph, decisions, input)
        .inspect(|_| count += 1)
        .all(is_covered);
    (covers_input && count < REFINEMENT_LIMIT).then_some(anchored)
}

/// The location a load reads or an element store writes.
fn accessed_location(graph: &Graph, decisions: &Decisions, access: NodeId) -> Option<Location> {
    let node = graph.node(access);
    let input = |index: usize| decisions.value(graph, node.inputs[index]);
    Some(match node.op {
        Op::LoadNamed { offset, .. } => Location::Named {
            object: input(0),
            offset,
        },
        Op::LoadDirectGetter { getter, descriptor } => Location::DirectGetter {
            object: storage_object(graph, decisions, input(0)),
            getter,
            immutable: descriptor.field.immutable,
        },
        Op::LoadGlobalBinding { environment, index } => Location::GlobalBinding { environment, index },
        Op::LoadEnvironmentBinding { index } | Op::LoadImmutableEnvironmentBinding { index } => Location::Binding {
            environment: input(0),
            index,
        },
        Op::LoadElementAt { kind } | Op::StoreElementAt { kind } => Location::Element {
            storage: storage_object(graph, decisions, input(0)),
            index: index_value(graph, decisions, input(1)),
            kind,
        },
        Op::LoadDateValue => Location::DateValue {
            object: storage_object(graph, decisions, input(0)),
        },
        Op::CallIntrinsic {
            intrinsic: intrinsic @ (Intrinsic::MapLookup | Intrinsic::WeakMapLookup),
        } => Location::CollectionEntry {
            collection: input(0),
            key: input(1),
            weak: intrinsic == Intrinsic::WeakMapLookup,
        },
        ref op => {
            let count = ElementCount::loaded_by(op);
            if count.is_none() && !matches!(op, Op::LoadTypedArrayDataOffset) {
                return None;
            }
            let object = storage_object(graph, decisions, input(0));
            match count {
                Some(count) => Location::ElementCount { count, object },
                None => Location::TypedArrayDataOffset { object },
            }
        }
    })
}

/// The value that the index `index` of an element access is, as the
/// analysis knows it: refinements of a value (like the bounds checks of each
/// access) and int32 checks and unboxings of a value are the same index.
fn index_value(graph: &Graph, decisions: &Decisions, index: NodeId) -> NodeId {
    let mut index = decisions.value(graph, index);
    while matches!(graph.node(index).op, Op::CheckInt32 | Op::UnboxInt32) {
        index = decisions.value(graph, graph.node(index).inputs[0]);
    }
    index
}

/// The object whose address or whose typed array data address is
/// `address`, or `address` itself if it is none's.
fn storage_object(graph: &Graph, decisions: &Decisions, address: NodeId) -> NodeId {
    // NB: Before value numbering, an object may have several addresses,
    //     and every access of a typed array computes its data address.
    //     Writes that change the storage offset of a typed array, or how
    //     objects store their elements, forget the elements of every storage.
    let node = graph.node(address);
    match node.op {
        Op::CellAddress => decisions.value(graph, node.inputs[0]),
        Op::TypedArrayDataAddress => {
            let offset = graph.node(graph.unrefined(decisions.value(graph, node.inputs[0])));
            match offset.op {
                Op::LoadTypedArrayDataOffset => storage_object(graph, decisions, offset.inputs[0]),
                _ => address,
            }
        }
        _ => address,
    }
}

/// `object` is a new object, which is what it is by its definition.
fn new_object(facts: &mut Facts, object: NodeId) {
    facts.set_object(object);
    facts.set_anchor(object, Established::Object, object);
}

/// The code is known to be valid from here on, which what is known about
/// shapes relies on.
fn validate(facts: &mut Facts, stable_shapes: &[CellId], decisions: &mut Decisions) {
    facts.validate(stable_shapes, &mut decisions.stable_shapes);
}

/// A load of `location` by `node`: replaced by what the location is known
/// to hold (returning true), or what it holds from now on.
fn reuse_contents(facts: &mut Facts, location: Location, node: NodeId, decisions: &mut Decisions) -> bool {
    match facts.contents(location) {
        Some(value) => {
            decisions.replacements.replace(node, value);
            true
        }
        None => {
            facts.set_contents(location, node);
            false
        }
    }
}
