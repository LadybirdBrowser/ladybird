/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Loop invariant code motion.
//!
//! Nodes in a loop whose inputs are all defined outside of it, which have
//! no effects and read no memory the loop may write, move to the loop's
//! preheader: the one block outside the loop that enters it. Loads of the
//! slots that nothing writes (`Graph::unwritten_slots`) read memory no loop
//! writes, even one that calls. Loops entered
//! from several blocks (like the function entry and an on-stack replacement
//! entry) first get a preheader that merges what those bring.
//!
//! Checks and other nodes that may exit move too, only in loops whose header
//! has a frame state to exit with: the interpreter then resumes at the loop
//! header, with the values the preheader brings into the loop. Those from
//! blocks that not every iteration runs (like the code after a `continue`),
//! but for cold ones, move speculatively: they may exit where the loop would
//! never have run them, and exit with `ExitKind::Hoisted` instead of their
//! own kind, unless that is `ExitKind::Invalidated`. Hoisting a check whose kind of exit was taken at the loop header
//! before is never repeated, nor are speculative hoists where one of them
//! exited there, so a speculation that fails costs one exit, and keeps the
//! other checks moving.
//!
//! Some checks make no value: that the code is still valid, and that a
//! prototype chain is. What relies on them does not depend on them as an
//! input, so where one stays in the loop, no load after it moves.
//!
//! If every ordinary element store goes through the same elements check,
//! a guard before the stores can let loads of other arrays leave the loop.
//! The store exits before touching an object one of those loads read.

use ak::Zone;
use ak::ZoneMap;
use ak::ZoneSet;
use ak::ZoneVec;

use super::dominators::{Dominators, Loop};
use super::edit;
use super::facts::ElementCount;
use crate::code::ExitKind;
use crate::code::Repr;
use crate::codegen::lowering_info::Clobbers;
use crate::codegen::lowering_info::lowering_info;
use crate::ir::BinaryOp;
use crate::ir::Block;
use crate::ir::BlockId;
use crate::ir::BranchCondition;
use crate::ir::Comparison;
use crate::ir::ElementsKind;
use crate::ir::FrameStateId;
use crate::ir::Graph;
use crate::ir::Locations;
use crate::ir::Node;
use crate::ir::NodeId;
use crate::ir::Op;

/// Gives each loop header that several earlier blocks outside the loop
/// enter, or one that also leads elsewhere, a preheader: a new block right
/// before the header that they jump to instead, with phis of what they
/// bring.
/// Returns whether it added any.
fn add_preheaders(graph: &mut Graph, dominators: &Dominators, work: &Zone) -> bool {
    let count = graph.blocks.len();
    let mut order = ZoneVec::new_in(work);
    let mut predecessors = ZoneVec::new_in(work);
    let mut back_edge_sources = ZoneVec::new_in(work);
    let mut entries = ZoneVec::new_in(work);
    let mut phis = ZoneVec::new_in(work);
    let mut back_inputs = ZoneVec::new_in(work);
    let mut entry_inputs = ZoneVec::new_in(work);
    for header in (0..count).map(BlockId::from_index) {
        predecessors.assign(&graph.block(header).predecessors);
        back_edge_sources.clear();
        entries.clear();
        for predecessor in predecessors.iter().copied() {
            if dominators.dominates(header, predecessor) {
                back_edge_sources.push(predecessor);
            } else {
                entries.push(predecessor);
            }
        }
        // NB: Edges from later blocks the header does not dominate are
        //     back edges of cycles around the header, which an on-stack
        //     replacement entry inside them reaches without the header.
        if back_edge_sources.is_empty()
            || entries.is_empty()
            || entries.iter().any(|entry| entry.index() > header.index())
            || (entries.len() == 1 && *graph.successors(entries[0]) == [header])
        {
            order.push(header);
            continue;
        }
        let preheader = graph.add_block(Block {
            predecessors: graph.list(&entries),
            ..graph.new_block()
        });
        for entry in &entries {
            graph.replace_successor(*entry, header, preheader);
        }
        phis.assign(&graph.block(header).phis);
        for phi in phis.iter().copied() {
            back_inputs.clear();
            entry_inputs.clear();
            for (predecessor, input) in predecessors.iter().zip(graph.node(phi).inputs.iter().copied()) {
                if back_edge_sources.contains(predecessor) {
                    back_inputs.push(input);
                } else {
                    entry_inputs.push(input);
                }
            }
            let entering = if entry_inputs.iter().all(|input| *input == entry_inputs[0]) {
                entry_inputs[0]
            } else {
                let merged = graph.add(Op::Phi, &entry_inputs, graph.node(phi).repr);
                graph.blocks[preheader.index()].phis.push(merged);
                merged
            };
            let inputs = &mut graph.nodes[phi.index()].inputs;
            inputs.clear();
            inputs.push(entering);
            inputs.extend_from_slice(&back_inputs);
        }
        let jump = graph.add(Op::Jump { target: header }, &[], None);
        graph.blocks[preheader.index()].control = Some(jump);
        let header_predecessors = &mut graph.blocks[header.index()].predecessors;
        header_predecessors.clear();
        header_predecessors.push(preheader);
        header_predecessors.extend_from_slice(&back_edge_sources);
        order.push(preheader);
        order.push(header);
    }
    if graph.blocks.len() == count {
        return false;
    }
    graph.reorder_blocks(&order, work);
    true
}

/// The one predecessor outside the loop, if it only enters the loop.
fn preheader(graph: &Graph, loop_: &Loop) -> Option<BlockId> {
    let mut entries = graph
        .block(loop_.header)
        .predecessors
        .iter()
        .filter(|predecessor| !loop_.blocks.contains(predecessor.index()));
    let (Some(preheader), None) = (entries.next(), entries.next()) else {
        return None;
    };
    (*graph.successors(*preheader) == [loop_.header]).then_some(*preheader)
}

struct StoreGuard {
    block: BlockId,
    target: NodeId,
    state: FrameStateId,
}

/// Find one branch that guards every write to ordinary indexed storage.
/// Its failure edge exits before the store, so taking the same exit when
/// the object aliases a hoisted load preserves earlier effects of the iteration.
fn store_guard(graph: &Graph, loop_: &Loop, block_of: &[Option<usize>], dominators: &Dominators) -> Option<StoreGuard> {
    let mut address = None;
    let mut before_stores = None;
    for block in loop_.blocks.iter() {
        for node in graph.block_nodes(BlockId::from_index(block)) {
            let data = graph.node(node);
            if !data.op.properties().writes.intersects(Locations::ELEMENTS_AND_COUNTS) {
                continue;
            }
            match data.op {
                Op::StoreElementAt { .. } | Op::CallStoreIndexedElement => {}
                _ => return None,
            }
            let base = graph.unrefined(data.inputs[0]);
            if address.replace(base).is_some_and(|other| other != base) {
                return None;
            }

            // The guard goes at the end of a block, so it must strictly dominate each store.
            let store = BlockId::from_index(block);
            let mut before = before_stores.unwrap_or(store);
            while before == store || !dominators.dominates(before, store) {
                before = dominators.idom(before)?;
            }
            before_stores = Some(before);
        }
    }

    let address = address?;
    let target = object_at(graph, address)?;
    let refinement = graph.node(target);
    let Op::Refine {
        condition: BranchCondition::ElementsKind(kind),
        holds: true,
    } = refinement.op
    else {
        return None;
    };
    let success = BlockId::from_index(block_of[target.index()]?);
    let &[block] = graph.block(success).predecessors.as_slice() else {
        return None;
    };
    let branch = graph.control(block);
    let Op::Branch {
        condition: BranchCondition::ElementsKind(checked),
        if_true,
        if_false,
    } = branch.op
    else {
        return None;
    };
    if !loop_.blocks.contains(block.index())
        || if_true != success
        || kind != checked
        || branch.inputs[0] != refinement.inputs[0]
    {
        return None;
    }
    // A read can check the elements every iteration while only some iterations store to them.
    // Prefer a bounds check on the store path in that case. Its own exit state accounts for any
    // intervening effects, for example a store to a typed array.
    let mut guard = block;
    let mut failure = if_false;
    let mut current = before_stores?;
    while dominators.dominates(success, current) && !dominators.runs_every_iteration(current, &loop_.back_edge_sources)
    {
        let control = graph.control(current);
        if let Op::Branch {
            condition: BranchCondition::IndexInBounds,
            if_false,
            ..
        } = control.op
            && let length = graph.node(control.inputs[1])
            && length.op == Op::LoadElementsLength
            && graph.unrefined(length.inputs[0]) == address
            && matches!(
                graph.control(if_false).op,
                Op::Exit {
                    kind: ExitKind::OutOfBounds
                }
            )
        {
            guard = current;
            failure = if_false;
            break;
        }
        current = dominators.idom(current)?;
    }

    let failure_block = graph.block(failure);
    if failure_block.predecessors != [guard] || !failure_block.phis.is_empty() || !failure_block.body.is_empty() {
        return None;
    }
    let exit = graph.control(failure);
    if !matches!(exit.op, Op::Exit { .. }) {
        return None;
    }
    let state = exit.frame_state?;
    let frame = graph.frame_state(state);
    if graph
        .exit_sites
        .contains(&(frame.executable, frame.pc, ExitKind::Hoisted))
    {
        return None;
    }
    Some(StoreGuard {
        block: guard,
        target: branch.inputs[0],
        state,
    })
}

fn object_at(graph: &Graph, address: NodeId) -> Option<NodeId> {
    let node = graph.node(address);
    (node.op == Op::CellAddress).then(|| node.inputs[0])
}

/// The object whose ordinary indexed storage this node reads. Different
/// objects cannot share writable storage, unlike views of a typed array buffer.
fn read_object(graph: &Graph, node: NodeId) -> Option<NodeId> {
    let data = graph.node(node);
    let object = match data.op {
        Op::CheckElements {
            kind:
                ElementsKind::Packed | ElementsKind::Holey | ElementsKind::PackedOrShared | ElementsKind::HoleyOrShared,
        } => data.inputs[0],
        Op::LoadElementsLength
        | Op::LoadElementsCapacity
        | Op::LoadElementAt {
            kind:
                ElementsKind::Packed | ElementsKind::Holey | ElementsKind::PackedOrShared | ElementsKind::HoleyOrShared,
        } => object_at(graph, graph.unrefined(data.inputs[0]))?,
        _ => return None,
    };
    Some(graph.unrefined(object))
}

/// For a[i] and b[i] in the same block, check i against the smaller
/// bound. Both counts are in the preheader, so their unsigned minimum
/// can go there too. GVN keeps the first check and its exit state.
fn combine_bounds(graph: &mut Graph, check: NodeId, bounds: &mut ZoneMap<NodeId, NodeId>) -> Option<NodeId> {
    let index = graph.unrefined(graph.node(check).inputs[0]);
    let Some(first) = bounds.remove(&index) else {
        bounds.insert(index, check);
        return None;
    };
    let a = graph.node(first).inputs[1];
    let b = graph.node(check).inputs[1];
    if a == b {
        return None;
    }
    let limit = graph.add(Op::Uint32Min, &[a, b], Some(Repr::Int32));
    graph.nodes[first.index()].inputs[1] = limit;
    graph.nodes[check.index()].inputs[1] = limit;
    Some(limit)
}

/// The index, bound and first block of the body of a counted loop.
struct Counter {
    index: NodeId,
    limit: NodeId,
    body: BlockId,
}

fn loop_counter(graph: &Graph, dominators: &Dominators, header: BlockId, back_edge: BlockId) -> Option<Counter> {
    let phis = &graph.block(header).phis;
    // With a test at the top, every path to the back edge must take the true arm.
    if let Some(test) = graph.int32_branch(header)
        && test.comparison == Comparison::LessThan
        && test.if_false != test.if_true
        && graph.block(test.if_true).predecessors == [header]
        && dominators.dominates(test.if_true, back_edge)
        && phis.contains(&test.lhs)
    {
        return Some(Counter {
            index: test.lhs,
            limit: test.rhs,
            body: test.if_true,
        });
    }

    // Loop rotation for on-stack replacement can leave the test on the back edge,
    // possibly with a block that only jumps to the header in between.
    let (latch, taken) = if let Op::Jump { .. } = graph.control(back_edge).op {
        let [latch] = graph.block(back_edge).predecessors[..] else {
            return None;
        };
        (latch, back_edge)
    } else {
        (back_edge, header)
    };
    let test = graph.int32_branch(latch)?;
    if test.comparison != Comparison::LessThan || test.if_true != taken || test.if_false == taken {
        return None;
    }
    let index = graph.unrefined(*graph.node(test.lhs).inputs.first()?);
    if !phis.contains(&index) || graph.unrefined(graph.node(index).inputs[1]) != test.lhs {
        return None;
    }
    Some(Counter {
        index,
        limit: test.rhs,
        body: header,
    })
}

/// If both arms start by checking the same array bound, that check
/// runs on every iteration which reaches this branch. For example, in
/// `if (flag || value < a[i]) a[i] = value` the store checks the index
/// even when the branch skips the load.
fn shared_bounds(graph: &Graph, dominators: &Dominators, branch: BlockId, index: NodeId) -> Option<[BlockId; 2]> {
    let Op::Branch { if_true, if_false, .. } = graph.control(branch).op else {
        return None;
    };
    let first = |mut arm| {
        // Skip a block splitting a critical edge.
        if graph.block(arm).body.is_empty()
            && let Op::Jump { target } = graph.control(arm).op
        {
            arm = target;
        }
        // An edge from outside this branch might bypass the loop test.
        if arm == branch || !dominators.dominates(branch, arm) {
            return None;
        }
        let check = graph.node(*graph.block(arm).body.first()?);
        (check.op == Op::CheckBounds && check.inputs[0] == index).then(|| (arm, check.inputs[1]))
    };
    let (left, a) = first(if_true)?;
    let (right, b) = first(if_false)?;
    // The hoisted loads have not been merged yet. Recognize two loads
    // of the same field or two unsigned minima of the same fields. This
    // only decides whether to hoist. Guard each bound independently.
    let field = |id| {
        let load = graph.node(id);
        let count = ElementCount::loaded_by(&load.op)?;
        let object = object_at(graph, graph.unrefined(load.inputs[0]))?;
        Some((graph.unrefined(object), count))
    };
    let same_field = |x, y| x == y || field(x).is_some_and(|key| field(y) == Some(key));
    if !same_field(a, b) {
        let (a, b) = (graph.node(a), graph.node(b));
        if a.op != Op::Uint32Min
            || b.op != Op::Uint32Min
            || !same_field(a.inputs[0], b.inputs[0])
            || !same_field(a.inputs[1], b.inputs[1])
        {
            return None;
        }
    }
    (left != right).then_some([left, right])
}

/// Checks at the entrance to a loop all resume at the loop header.
struct LoopGuards<'a, 'w, 'd> {
    preheader: BlockId,
    state: FrameStateId,
    dominators: &'a Dominators<'d>,
    block_of: &'a mut ZoneVec<'w, Option<usize>>,
}

impl LoopGuards<'_, '_, '_> {
    fn available(&self, id: NodeId) -> bool {
        self.block_of[id.index()]
            .is_none_or(|block| self.dominators.dominates(BlockId::from_index(block), self.preheader))
    }

    fn emit<'z>(&mut self, graph: &mut Graph<'z>, op: Op<'z>, inputs: &[NodeId]) -> NodeId {
        let repr = (!matches!(op, Op::CheckLoopLimit | Op::CheckSliceLimit)).then_some(Repr::Int32);
        let id = graph.add(op, inputs, repr);
        // A constant added between guards has no defining block.
        self.block_of.resize(id.index(), None);
        self.block_of.push(Some(self.preheader.index()));
        graph.blocks[self.preheader.index()].body.push(id);
        if let Some(kind) = graph.node(id).op.exit_kind() {
            graph.nodes[id.index()].frame_state = Some(self.state);
            if !matches!(kind, ExitKind::Hoisted | ExitKind::SliceBounds) {
                graph.speculatively_hoisted.push(id);
            }
        }
        id
    }
}

/// In `for (let i = start; i < n; ++i) ... a[i] ...`, check once on entry
/// that the start is non-negative and the array covers the loop limit.
fn guard_loop_limit(graph: &mut Graph, loop_: &Loop, mut guards: LoopGuards, replacements: &mut edit::Replacements) {
    let header = loop_.header;
    let dominators = guards.dominators;
    let [entry, back_edge] = graph.block(header).predecessors[..] else {
        return;
    };
    if entry != guards.preheader {
        return;
    }
    let Some(Counter { index, limit, body }) = loop_counter(graph, dominators, header, back_edge) else {
        return;
    };
    let phi = graph.node(index);
    let start = phi.inputs[0];
    let next = graph.unrefined(phi.inputs[1]);
    let Some((step, exits_on_overflow)) = graph.int32_step(index, next) else {
        return;
    };
    let post_test = body == header;
    if step < 0
        || graph
            .int32_constant(start)
            .is_some_and(|start| start < 0 || (post_test && start == i32::MAX))
    {
        return;
    }
    // A wrapping increment must not turn a nonnegative index into a
    // negative one. A bottom test only bounds subsequent iterations.
    let max = if post_test {
        i32::MAX
    } else {
        graph.int32_constant(limit).unwrap_or(i32::MAX)
    };
    let step_fits = i64::from(max) - 1 + step <= i64::from(i32::MAX);
    if !exits_on_overflow && !step_fits {
        return;
    }
    let frame = graph.frame_state(guards.state);
    if graph
        .exit_sites
        .contains(&(frame.executable, frame.pc, ExitKind::Hoisted))
    {
        return;
    }

    let mut counts = ZoneVec::new_in(guards.block_of.zone());
    // Walk the dominator tree from the back edge up to the start of
    // the body. Each block on this path runs on every iteration.
    let mut current = back_edge;
    loop {
        let mut cover = |graph: &Graph, check| {
            let data = graph.node(check);
            if data.op != Op::CheckBounds || data.inputs[0] != index {
                return false;
            }
            let count = data.inputs[1];
            if (post_test || count != limit) && (!guards.available(limit) || !guards.available(count)) {
                return false;
            }
            // combine_bounds can give two checks the same count.
            if counts.last() != Some(&count) {
                counts.push(count);
            }
            replacements.replace(check, index);
            true
        };
        for &check in &graph.block(current).body {
            cover(graph, check);
        }
        if let Some(arms) = shared_bounds(graph, dominators, current, index) {
            for arm in arms {
                if cover(graph, graph.block(arm).body[0]) {
                    graph.blocks[arm.index()].body.remove(0);
                }
            }
        }
        graph.blocks[current.index()]
            .body
            .retain(|node| replacements.resolve(*node) == *node);
        if current == body {
            break;
        }
        current = dominators.idom(current).unwrap();
    }
    if counts.is_empty() {
        return;
    }

    // A do-while loop runs the first iteration even if start >= limit.
    // Include it in the range we check against each array.
    let limit = if post_test {
        let one = graph.typed_constant(1, Repr::Int32);
        let after_first = guards.emit(graph, Op::Int32Binary { op: BinaryOp::Add }, &[start, one]);
        guards.emit(graph, Op::Int32Max, &[after_first, limit])
    } else {
        limit
    };
    for &count in &counts {
        if count == limit {
            continue;
        }
        // When iterating to a.length, only the capacity needs checking.
        let bound = graph.node(count);
        let count = if bound.op == Op::Uint32Min && bound.inputs[0] == limit {
            bound.inputs[1]
        } else {
            count
        };
        guards.emit(graph, Op::CheckLoopLimit, &[limit, count]);
    }
    // This also covers a counter merged with an OSR entry.
    if !graph.is_non_negative_int32(start) {
        let guard = guards.emit(graph, Op::CheckNonNegativeInt32, &[start]);
        graph.nodes[index.index()].inputs[0] = guard;
    }

    // The limit also proves the increment cannot overflow, provided
    // the increment runs in the body and not before a failing test.
    if step_fits
        && exits_on_overflow
        && guards.block_of[next.index()].is_some_and(|block| dominators.dominates(body, BlockId::from_index(block)))
    {
        edit::make_wrapping(graph, next);
    }

    if guards.available(limit) {
        guard_slices(graph, loop_, &mut guards, Counter { index, limit, body }, replacements);
    }
}

enum SliceStart {
    Origin,
    Merged,
}

/// For a subscript `i - base - offset`, look for a loop that starts
/// at `base + offset`. An OSR entry can join it at a later index.
/// Do not speculate that an unrelated start is past the base, as in
/// `for (let i = 0; i < n; ++i) if (i >= width) use(a[i - width])`.
fn slice_start(graph: &Graph, guards: &LoopGuards, start: NodeId, base: NodeId, offset: i32) -> Option<SliceStart> {
    let origin = |first| {
        if offset == 0 {
            return Some(first);
        }
        let source = graph.unrefined(*graph.node(first).inputs.first()?);
        let (step, _) = graph.int32_step(source, first)?;
        (step == i64::from(offset)).then_some(source)
    };
    if origin(start) == Some(base) {
        return Some(SliceStart::Origin);
    }
    // Entries can load the same argument separately. This match
    // only selects candidates. Check the merged values at run time.
    let slot = |value| {
        let check = graph.node(value);
        if check.op != Op::CheckInt32 {
            return None;
        }
        let Op::LoadSlot { slot } = graph.node(check.inputs[0]).op else {
            return None;
        };
        graph.is_unwritten_slot(slot).then_some(slot)
    };
    let phis = &graph.block(guards.preheader).phis;
    if graph.osr_entries.is_empty() || !phis.contains(&start) {
        return None;
    }
    let mut matched = false;
    for (i, &entry) in graph.node(start).inputs.iter().enumerate() {
        let from = if phis.contains(&base) {
            graph.node(base).inputs[i]
        } else {
            base
        };
        let from = graph.unrefined(from);
        if let Some(value) = origin(graph.unrefined(entry))
            && (value == from || slot(value).is_some_and(|id| slot(from) == Some(id)))
        {
            matched = true;
        } else if !graph
            .osr_entries
            .iter()
            .any(|&(_, block)| guards.block_of[entry.index()] == Some(block.index()))
        {
            return None;
        }
    }
    matched.then_some(SliceStart::Merged)
}

/// The subtraction of the base from the loop index and the optional
/// constant subtracted from the result.
fn slice_index(graph: &Graph, index: NodeId, at: NodeId) -> Option<(NodeId, i32)> {
    let sub = Op::Int32Binary { op: BinaryOp::Sub };
    let node = graph.node(at);
    if node.op != sub {
        return None;
    }
    let lhs = node.inputs[0];
    if lhs == index {
        return Some((at, 0));
    }
    if graph.node(lhs).op != sub || graph.node(lhs).inputs[0] != index {
        return None;
    }
    let offset = graph.int32_constant(node.inputs[1])?;
    (offset > 0).then_some((lhs, offset))
}

fn guard_slices(
    graph: &mut Graph,
    loop_: &Loop,
    guards: &mut LoopGuards,
    Counter { index, limit, body }: Counter,
    replacements: &mut edit::Replacements,
) {
    let frame = graph.frame_state(guards.state);
    if graph
        .exit_sites
        .contains(&(frame.executable, frame.pc, ExitKind::SliceBounds))
    {
        return;
    }
    let start = graph.unrefined(graph.node(index).inputs[0]);
    let dominators = guards.dominators;
    let mut bases = ZoneSet::new_in(guards.block_of.zone());
    for block in loop_.blocks.iter() {
        let current = BlockId::from_index(block);
        if !dominators.dominates(body, current) {
            continue;
        }
        let always = dominators.runs_every_iteration(current, &loop_.back_edge_sources);
        let mut removed = false;
        for position in 0..graph.block(current).body.len() {
            let check = graph.block(current).body[position];
            let data = graph.node(check);
            if data.op != Op::CheckBounds {
                continue;
            }
            let at = data.inputs[0];
            let count = data.inputs[1];
            let Some((diff, offset)) = slice_index(graph, index, at) else {
                continue;
            };
            let base = graph.unrefined(graph.node(diff).inputs[1]);
            // The first subtraction must itself be below the loop test.
            let Some(block) = guards.block_of[diff.index()] else {
                continue;
            };
            if !dominators.dominates(body, BlockId::from_index(block)) || !guards.available(base) {
                continue;
            }

            // Only a check on every path justifies checking the full span.
            // A conditional access can still use the simpler arithmetic.
            let cover = always && guards.available(count);
            if !cover && offset == 0 {
                continue;
            }
            let Some(alignment) = slice_start(graph, guards, start, base, offset) else {
                continue;
            };
            if cover && let Some(capacity) = graph.int32_constant(count) {
                if capacity == 0 {
                    continue;
                }
                if let (Some(base), Some(limit)) = (graph.int32_constant(base), graph.int32_constant(limit))
                    && i64::from(limit) - i64::from(base) - i64::from(offset) > i64::from(capacity.cast_unsigned())
                {
                    continue;
                }
            }

            // The start is non-negative. Check the origin as an unsigned
            // value so an overflow of base + offset cannot pass.
            let add = || Op::Int32WrappingBinary { op: BinaryOp::Add };
            let origin = if matches!(alignment, SliceStart::Merged) {
                let origin = if offset == 0 {
                    base
                } else {
                    let k = graph.typed_constant(u64::from(offset.cast_unsigned()), Repr::Int32);
                    guards.emit(graph, add(), &[base, k])
                };
                guards.emit(graph, Op::CheckSliceLimit, &[origin, start]);
                origin
            } else {
                start
            };

            // Add a loop-invariant bias so that an address calculation
            // can form the index without overwriting the counter.
            let zero = graph.typed_constant(0, Repr::Int32);
            let bias = guards.emit(graph, Op::Int32WrappingBinary { op: BinaryOp::Sub }, &[zero, origin]);
            if cover {
                // 0 <= i - origin < span. Clamp the span to zero for
                // an empty range. A bottom test includes the first trip.
                let end = if body == loop_.header {
                    limit
                } else {
                    guards.emit(graph, Op::Int32Max, &[limit, origin])
                };
                let span = guards.emit(graph, add(), &[end, bias]);
                guards.emit(graph, Op::CheckSliceLimit, &[span, count]);
                replacements.replace(check, at);
                removed = true;
            }
            if offset > 0 {
                bases.insert(base);
                // i < INT32_MAX and base >= -offset. Keep checking
                // i - base for overflow if base might be below -1.
                if offset == 1 || graph.is_non_negative_int32(base) {
                    edit::make_wrapping(graph, diff);
                }
            }
            let node = &mut graph.nodes[at.index()];
            node.op = add();
            node.frame_state = None;
            node.inputs.assign(&[index, bias]);
        }
        if removed {
            graph.blocks[block]
                .body
                .retain(|node| replacements.resolve(*node) == *node);
        }
    }

    // A positive offset also rules out i == base.
    if bases.is_empty() {
        return;
    }
    for block in loop_.blocks.iter() {
        for position in 0..graph.blocks[block].body.len() {
            let id = graph.blocks[block].body[position];
            let data = graph.node(id);
            if let Op::Int32Compare { comparison } = data.op
                && let Some(equal) = comparison.equality()
                && ((data.inputs[0] == index && bases.contains(&data.inputs[1]))
                    || (data.inputs[1] == index && bases.contains(&data.inputs[0])))
            {
                let value = graph.typed_constant(u64::from(!equal), Repr::Bool);
                guards.block_of.resize(graph.nodes.len(), None);
                replacements.replace(id, value);
            }
        }
    }
}

pub fn run(graph: &mut Graph, work: &Zone, dominators: &mut Dominators) {
    // NB: Loops have a back edge from a later block or the block itself.
    let has_loops = graph.blocks.iter().enumerate().any(|(index, block)| {
        block
            .predecessors
            .iter()
            .any(|predecessor| predecessor.index() >= index)
    });
    if !has_loops {
        return;
    }
    dominators.ensure_numbered(graph);
    if add_preheaders(graph, dominators, work) {
        // NB: The phis of headers that merged their entries in a preheader
        //     only take the value the preheader brings where the loop leaves
        //     it as it is, which is then invariant in the loop.
        edit::remove_trivial_phis(graph, work);
        dominators.compute(graph);
    }
    let loops = dominators.loops(graph);
    if loops.is_empty() {
        return;
    }
    let mut block_of = ZoneVec::from_elem_in(None, graph.nodes.len(), work);
    let mut hoisted = ZoneVec::new_in(work);
    let mut body = ZoneVec::new_in(work);
    let mut guarded = ZoneVec::new_in(work);
    let mut replacements = edit::Replacements::new(graph, work);
    for (index, block) in graph.blocks.iter().enumerate() {
        for node in block.nodes() {
            block_of[node.index()] = Some(index);
        }
    }

    // Inner loops come later in this order; hoisting out of them first lets
    // their invariants move on out of the outer loops.
    for loop_ in loops.iter().rev() {
        let Some(preheader) = preheader(graph, loop_) else {
            continue;
        };
        // NB: Code that runs may write anything. Calls of runtime helpers
        //     that run no code write what they say they do.
        let mut writes = Locations::NONE;
        'blocks: for block in loop_.blocks.iter() {
            for node in graph.block_nodes(BlockId::from_index(block)) {
                let properties = graph.node(node).op.properties();
                writes |= properties.writes;
                if properties.runs_code || writes == Locations::ALL {
                    writes = Locations::ALL;
                    break 'blocks;
                }
            }
        }
        let guard = if writes != Locations::ALL && writes.intersects(Locations::ELEMENTS_AND_COUNTS) {
            store_guard(graph, loop_, &block_of, dominators)
        } else {
            None
        };
        guarded.clear();
        let header_state = graph.block(loop_.header).start_frame_state;
        let mut exit_state: Option<Option<FrameStateId>> = None;
        hoisted.clear();
        let mut keeps_guard = false;
        for block in loop_.blocks.iter() {
            let block_id = BlockId::from_index(block);
            let runs_every_iteration = dominators.runs_every_iteration(block_id, &loop_.back_edge_sources);
            let is_cold = graph.block(block_id).is_cold;
            let before = hoisted.len();
            body.assign(&graph.block(block_id).body);
            let remove_hoisted = |graph: &mut Graph, block_of: &[Option<usize>]| {
                graph.blocks[block]
                    .body
                    .retain(|node| block_of[node.index()] == Some(block));
            };
            let mut bounds = ZoneMap::new_in(work);
            for node in body.iter().copied() {
                // NB: Hoisting below unsets this for the guards that move.
                let kept_guard_before = keeps_guard;
                let data = graph.node(node);
                keeps_guard |= data.op.info().guards_later_loads;
                let mut properties = data.op.properties();
                // OPTIMIZATION: Nothing writes these slots, so their loads leave even loops that call, like the
                //               reloads the builder puts at loop headers (see `GraphBuilder::merge()`).
                if let Op::LoadSlot { slot } = data.op
                    && graph.is_unwritten_slot(slot)
                {
                    properties.reads = Locations::NONE;
                }
                let invariant_inputs = data
                    .inputs
                    .iter()
                    .all(|input| block_of[input.index()].is_none_or(|block| !loop_.blocks.contains(block)));
                if !invariant_inputs {
                    if data.op == Op::CheckBounds
                        && block_of[data.inputs[1].index()] == Some(preheader.index())
                        && let Some(limit) = combine_bounds(graph, node, &mut bounds)
                    {
                        block_of.push(Some(preheader.index()));
                        hoisted.push(limit);
                    }
                    continue;
                }
                // NB: Refinements belong to the edge into their block. Calls in cold blocks
                //     stay there rather than run whenever the loop is entered.
                let may_call = lowering_info(data).clobbers != Clobbers::Nothing;
                // Keep a slice guard with the loop whose exit feedback it uses.
                let movable = !matches!(data.op, Op::Refine { .. } | Op::CheckSliceLimit)
                    && !(may_call && is_cold)
                    && properties.has_no_effects();
                if !movable || (kept_guard_before && !properties.reads.is_empty()) {
                    continue;
                }
                let mut needs_guard = None;
                // As in Facts::apply(), only running code can invalidate the compiled code.
                // Such a loop writes ALL above. An interrupt check or a store into a typed array
                // need not keep a validity check and the loads it guards in the loop.
                let conflicts = match data.op {
                    Op::AssumeValid => writes == Locations::ALL,
                    _ => properties.reads.intersects(writes),
                };
                if conflicts {
                    let Some(guard) = &guard else { continue };
                    let Some(object) = read_object(graph, node) else {
                        continue;
                    };
                    if graph.unrefined(guard.target) == object {
                        continue;
                    }
                    if !guarded.contains(&object) {
                        // Bound the extra checks and live values at the store.
                        if guarded.len() == 4 {
                            continue;
                        }
                        needs_guard = Some(object);
                    }
                }
                if let Some(kind) = data.op.exit_kind() {
                    let speculative = !runs_every_iteration || graph.speculatively_hoisted.contains(&node);
                    let exited = |kind| {
                        header_state.is_some_and(|state| {
                            let state = graph.frame_state(state);
                            graph.exit_sites.contains(&(state.executable, state.pc, kind))
                        })
                    };
                    // Invalidation keeps its own exit kind even when hoisted.
                    // It cannot have caused a previous Hoisted exit here.
                    let may_fail_speculation = speculative && kind != ExitKind::Invalidated;
                    if (speculative && is_cold) || exited(kind) || (may_fail_speculation && exited(ExitKind::Hoisted)) {
                        continue;
                    }
                    let state = *exit_state.get_or_insert_with(|| {
                        // frame_state_entering checks for definitions still in the header.
                        if block_id == loop_.header && hoisted.len() != before {
                            remove_hoisted(graph, &block_of);
                        }
                        let state = edit::frame_state_entering(graph, loop_.header, preheader, work)?;
                        Some(graph.add_frame_state(state))
                    });
                    let Some(state) = state else {
                        continue;
                    };
                    graph.nodes[node.index()].frame_state = Some(state);
                    if may_fail_speculation && !graph.speculatively_hoisted.contains(&node) {
                        graph.speculatively_hoisted.push(node);
                    }
                }
                block_of[node.index()] = Some(preheader.index());
                if let Some(object) = needs_guard {
                    guarded.push(object);
                }
                hoisted.push(node);
                keeps_guard = kept_guard_before;
            }
            // Remove the hoisted nodes together so moving many nodes stays linear.
            if hoisted.len() != before {
                remove_hoisted(graph, &block_of);
            }
        }
        graph.blocks[preheader.index()].body.extend_from_slice(&hoisted);
        if let Some(state) = exit_state.flatten() {
            guard_loop_limit(
                graph,
                loop_,
                LoopGuards {
                    preheader,
                    state,
                    dominators,
                    block_of: &mut block_of,
                },
                &mut replacements,
            );
        }
        if let Some(guard) = guard {
            for &object in &guarded {
                let check = graph.add_node(Node {
                    op: Op::CheckNoAlias,
                    inputs: graph.list(&[object, guard.target]),
                    repr: None,
                    frame_state: Some(guard.state),
                });
                block_of.push(Some(guard.block.index()));
                graph.blocks[guard.block.index()].body.push(check);
            }
        }
    }
    replacements.apply(graph);
}
