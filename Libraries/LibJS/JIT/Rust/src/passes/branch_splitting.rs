/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Branch splitting: a block that joins two paths only to branch on which of
//! them it came from goes away. Where an instruction's paths join with a
//! boolean phi of constants (like the "done" result of a for-in loop's next
//! key), and the next instruction branches on it, each path jumps straight
//! to its side of the branch instead, and the code there sees the values of
//! its own path rather than phis of both. A for-in loop's body then reads
//! the key the cache holds, not a phi that also holds `undefined`.

use ak::Zone;
use ak::ZoneVec;

use super::dominators::Dominators;
use crate::ir::BlockId;
use crate::ir::BranchCondition;
use crate::ir::FrameStateId;
use crate::ir::Graph;
use crate::ir::NodeId;
use crate::ir::Op;
use ak::ZoneBitSet;

/// A block to split, the block that branches (itself or the one it
/// jumps to), and for each side the predecessor that takes it and its
/// target. Both sides get copies of the nodes in `moved`.
struct Split<'w> {
    block: BlockId,
    branch_block: BlockId,
    sides: [(BlockId, BlockId); 2],
    moved: ZoneVec<'w, NodeId>,
    uses: ZoneVec<'w, Use>,
    frame_state_sides: ZoneVec<'w, (FrameStateId, usize)>,
    /// Every block the split would edit, including those where it
    /// would rename an input or a value in a shared frame state.
    touched: ZoneVec<'w, BlockId>,
    valid: bool,
}

impl Split<'_> {
    fn copies(&self, block: BlockId) -> bool {
        block == self.block || block == self.branch_block
    }

    /// The side that reads a value, or rule out this split if neither
    /// target dominates the read. A phi reads at its predecessor, but
    /// the block containing the phi is the one we would edit.
    fn record_side(&mut self, dominators: &Dominators, block: BlockId, read_at: BlockId) -> Option<usize> {
        let Some(side) = (0..2).find(|side| dominators.dominates(self.sides[*side].1, read_at)) else {
            self.valid = false;
            return None;
        };
        self.touched.push(block);
        Some(side)
    }
}

/// One input to rename if the split succeeds.
struct Use {
    node: NodeId,
    index: usize,
    side: usize,
}

/// The lists that the splits use, which each split clears.
struct Lists<'w> {
    renames: [ZoneVec<'w, (NodeId, NodeId)>; 2],
    copies: ZoneVec<'w, NodeId>,
}

/// Whether a copy of `node` can run at the start of each side instead: an
/// `AssumeValid`, or a node without effects that cannot exit.
fn is_movable(graph: &Graph, node: NodeId) -> bool {
    let data = graph.node(node);
    if data.op == Op::AssumeValid {
        return true;
    }
    let properties = data.op.properties();
    data.frame_state.is_none()
        && data.op.exit_kind().is_none()
        && !data.op.is_control()
        && !properties.is_call
        && properties.reads.is_empty()
        && properties.has_no_effects()
}

/// Whether `block` has the shape of a split.
fn find_split<'w>(graph: &Graph, block: BlockId, work: &'w Zone) -> Option<Split<'w>> {
    let data = graph.block(block);
    if data.phis.is_empty() || data.is_loop_header || data.predecessors.len() != 2 {
        return None;
    }
    let movable = |body: &[NodeId]| body.iter().all(|node| is_movable(graph, *node));
    let branch_block = match graph.control(block).op {
        Op::Jump { target } if target.index() > block.index() => {
            let target_data = graph.block(target);
            if target_data.predecessors != [block] || !target_data.phis.is_empty() || target_data.is_loop_header {
                return None;
            }
            target
        }
        Op::Branch { .. } => block,
        _ => return None,
    };
    let branch_data = graph.block(branch_block);
    if !movable(&data.body) || (branch_block != block && !movable(&branch_data.body)) {
        return None;
    }
    let control = graph.control(branch_block);
    let Op::Branch {
        condition: BranchCondition::Bool,
        if_true,
        if_false,
    } = control.op
    else {
        return None;
    };
    let condition = control.inputs[0];
    if !data.phis.contains(&condition) {
        return None;
    }
    let mut sides = [None, None];
    for (predecessor, input) in data.predecessors.iter().zip(&graph.node(condition).inputs) {
        let side = match graph.constant_value(*input)? {
            0 => 1,
            _ => 0,
        };
        if sides[side].is_some() {
            return None;
        }
        // NB: An edge is redirected by replacing its target, which must not also be the other edge of a branch.
        let control = graph.control(*predecessor);
        if !matches!(control.op, Op::Jump { .. } | Op::Branch { .. })
            || control
                .op
                .successors()
                .iter()
                .filter(|successor| **successor == block)
                .count()
                != 1
        {
            return None;
        }
        sides[side] = Some(*predecessor);
    }
    let targets = [if_true, if_false];
    if if_true == if_false {
        return None;
    }
    for target in targets {
        let target_data = graph.block(target);
        if target_data.predecessors != [branch_block]
            || !target_data.phis.is_empty()
            || target_data.is_loop_header
            || target.index() <= branch_block.index()
        {
            return None;
        }
    }
    let mut moved = ZoneVec::from_slice_in(&data.body, work);
    if branch_block != block {
        moved.extend_from_slice(&branch_data.body);
    }
    // NB: Refines must stay at the head of their block, so the copies of the moved nodes cannot go before one.
    let starts_with_refine = |target: BlockId| {
        graph
            .block(target)
            .body
            .first()
            .is_some_and(|node| matches!(graph.node(*node).op, Op::Refine { .. }))
    };
    if !moved.is_empty() && targets.into_iter().any(starts_with_refine) {
        return None;
    }
    let sides = [(sides[0]?, targets[0]), (sides[1]?, targets[1])];
    Some(Split {
        block,
        branch_block,
        sides,
        moved,
        uses: ZoneVec::new_in(work),
        frame_state_sides: ZoneVec::new_in(work),
        touched: ZoneVec::from_slice_in(&[block, branch_block, sides[0].0, sides[1].0, if_true, if_false], work),
        valid: true,
    })
}

/// Collect the uses of every candidate in one walk of the graph. Every
/// use must lie on one side of its branch. Record the blocks containing
/// those uses too, so another split in this batch cannot copy them.
fn collect_uses(graph: &Graph, dominators: &Dominators, splits: &mut [Split], work: &Zone) {
    let owner = work.alloc_slice_fill(graph.nodes.len(), None::<usize>);
    for (index, split) in splits.iter().enumerate() {
        for value in graph.block(split.block).phis.iter().chain(&split.moved) {
            debug_assert!(owner[value.index()].is_none());
            owner[value.index()] = Some(index);
        }
    }

    // The definitions dominate their uses. Only a phi can be outside
    // these subtrees and still have an input read in one of them.
    let mut relevant = ZoneBitSet::new_in(graph.blocks.len(), work);
    let mut pending = ZoneVec::from_iter_in(splits.iter().map(|split| split.block), work);
    while let Some(block) = pending.pop() {
        if relevant.contains(block.index()) {
            continue;
        }
        relevant.insert(block.index());
        pending.extend(dominators.children_in_reverse(block));
    }

    let mut clean_frame_states = ZoneBitSet::new_in(graph.frame_states.len(), work);
    for (index, block) in graph.blocks.iter().enumerate() {
        let block_id = BlockId::from_index(index);
        if !dominators.is_reachable(block_id) {
            continue;
        }
        let mut record = |input: NodeId, node: NodeId, index: usize, at: BlockId| {
            let Some(candidate) = owner[input.index()] else {
                return;
            };
            let split = &mut splits[candidate];
            if !split.copies(block_id)
                && let Some(side) = split.record_side(dominators, block_id, at)
            {
                split.uses.push(Use { node, index, side });
            }
        };
        // A phi reads its input at the end of the predecessor.
        for &phi in &block.phis {
            for (index, (&predecessor, &input)) in block.predecessors.iter().zip(&graph.node(phi).inputs).enumerate() {
                record(input, phi, index, predecessor);
            }
        }
        if !relevant.contains(index) {
            continue;
        }
        for &node in block.body.iter().chain(&block.control) {
            for (index, &input) in graph.node(node).inputs.iter().enumerate() {
                record(input, node, index, block_id);
            }
        }
        // NB: Start frame states are renamed too: passes after this one still exit with them (see
        //     `edit::frame_state_entering()`).
        let frame_states = block
            .nodes()
            .filter_map(|node| graph.node(node).frame_state)
            .chain(block.start_frame_state);
        for frame_state in frame_states {
            for object in &graph.virtual_objects(frame_state, work) {
                for input in &graph.node(*object).inputs {
                    if let Some(candidate) = owner[input.index()] {
                        splits[candidate].valid = false;
                    }
                }
            }
            for frame in graph.frame_state_chain(frame_state) {
                if clean_frame_states.contains(frame.index()) {
                    continue;
                }
                let mut clean = true;
                for (_, value) in &graph.frame_state(frame).values {
                    let Some(candidate) = owner[value.index()] else {
                        continue;
                    };
                    clean = false;
                    let split = &mut splits[candidate];
                    // A moved node gets a fresh frame on each side. Its
                    // callers' frames are still shared.
                    if frame == frame_state && split.copies(block_id) {
                        continue;
                    }
                    let Some(side) = split.record_side(dominators, block_id, block_id) else {
                        continue;
                    };
                    let sides = &mut split.frame_state_sides;
                    match sides.iter().find(|(id, _)| *id == frame) {
                        Some((_, existing)) if *existing != side => split.valid = false,
                        Some(_) => {}
                        None => sides.push((frame, side)),
                    }
                }
                if clean {
                    clean_frame_states.insert(frame.index());
                }
            }
        }
    }
}

/// `value`, or what `renames` renames it to.
fn renamed(renames: &[(NodeId, NodeId)], value: NodeId) -> NodeId {
    renames
        .iter()
        .find(|(from, _)| *from == value)
        .map_or(value, |(_, to)| *to)
}

fn apply_split(graph: &mut Graph, split: &Split, lists: &mut Lists) {
    let Lists { renames, copies } = lists;
    let block = graph.block(split.block);
    for (side, side_renames) in renames.iter_mut().enumerate() {
        let predecessor = split.sides[side].0;
        let index = block
            .predecessors
            .iter()
            .position(|block| *block == predecessor)
            .expect("the side's predecessor enters the block");
        side_renames.clear();
        side_renames.extend(block.phis.iter().map(|phi| (*phi, graph.node(*phi).inputs[index])));
    }
    // Each side starts with copies of the moved nodes, with its values.
    for (side, side_renames) in renames.iter_mut().enumerate() {
        let target = split.sides[side].1;
        copies.clear();
        for moved in &split.moved {
            let mut node = graph.node(*moved).clone();
            for input in &mut node.inputs {
                *input = renamed(side_renames, *input);
            }
            node.frame_state = node.frame_state.map(|id| {
                let mut frame_state = graph.frame_state(id).clone();
                for (_, value) in &mut frame_state.values {
                    *value = renamed(side_renames, *value);
                }
                graph.add_frame_state(frame_state)
            });
            let copy = graph.add_node(node);
            side_renames.push((*moved, copy));
            copies.push(copy);
        }
        let body = &mut graph.blocks[target.index()].body;
        copies.extend_from_slice(body);
        body.assign(copies);
    }
    let rename = |side: usize, value: NodeId| renamed(&renames[side], value);

    // Rename the uses of each side.
    for &Use { node, index, side } in &split.uses {
        let input = &mut graph.nodes[node.index()].inputs[index];
        *input = rename(side, *input);
    }
    for (frame_state, side) in split.frame_state_sides.iter().copied() {
        for (_, value) in &mut graph.frame_states[frame_state.0 as usize].values {
            *value = rename(side, *value);
        }
    }

    // Each side's predecessor jumps straight to its target.
    for side in 0..2 {
        let (predecessor, target) = split.sides[side];
        graph.replace_successor(predecessor, split.block, target);
        graph.blocks[target.index()].predecessors.assign(&[predecessor]);
    }
    graph.blocks[split.block.index()].predecessors.clear();
    for phi in &graph.blocks[split.block.index()].phis {
        graph.nodes[phi.index()].inputs.clear();
    }
}

/// Check candidates on one graph, then apply a set of independent edits.
/// No two of them can change the same block or copy a use the other
/// renames. Try any that overlap in the next round on the new graph.
fn split_batch(graph: &mut Graph, dominators: &mut Dominators, lists: &mut Lists, step: &Zone) -> bool {
    let mut splits = ZoneVec::new_in(step);
    for index in 0..graph.blocks.len() {
        if let Some(split) = find_split(graph, BlockId::from_index(index), step) {
            splits.push(split);
        }
    }
    if splits.is_empty() {
        return false;
    }
    dominators.compute(graph);
    splits.retain(|split| dominators.is_reachable(split.block));
    if splits.is_empty() {
        return false;
    }
    collect_uses(graph, dominators, &mut splits, step);

    let mut edited = ZoneBitSet::new_in(graph.blocks.len(), step);
    for split in &splits {
        if !split.valid || split.touched.iter().any(|block| edited.contains(block.index())) {
            continue;
        }
        for block in &split.touched {
            edited.insert(block.index());
        }
        apply_split(graph, split, lists);
    }
    !edited.is_empty()
}

pub fn run(graph: &mut Graph, work: &Zone, steps: &mut [Zone; 2]) {
    let [step, _] = steps;
    let mut lists = Lists {
        renames: [ZoneVec::new_in(work), ZoneVec::new_in(work)],
        copies: ZoneVec::new_in(work),
    };
    let mut dominators = Dominators::new_in(work);
    let mut changed = false;
    for _ in 0..graph.blocks.len() {
        if !step.scope(|step| split_batch(graph, &mut dominators, &mut lists, step)) {
            break;
        }
        changed = true;
    }
    // Each split updates the predecessors of both targets. Subsequent
    // splits ignore unreachable blocks, so drop them and renumber once.
    if changed {
        step.scope(|step| super::edit::clean_up_control_flow(graph, step));
    }
}
