/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Branch fusion: a branch on a comparison that nothing else uses compares
//! the comparison's inputs itself, so code generation emits a compare and a
//! conditional jump instead of materializing a boolean and testing it.
//! A constant operand goes on the right, where it is an immediate.
//!
//! A comparison that only branches use, wherever they are, fuses with each
//! of them if at most one of its inputs is no constant: comparisons are pure
//! and their inputs dominate every branch on their result, so each branch
//! compares the same values again. That input then lives up to the last
//! branch, where the boolean lived, so no more values are live at any point
//! than before.
//!
//! A block that only branches on a phi of booleans (where an instruction's
//! paths join, like those of a comparison) hands the branch to its
//! predecessors first: each branches on its own boolean, or jumps where it
//! is a constant or a branch before it decides it, so that its comparison
//! fuses with the branch there. So does a block that only branches on a
//! boolean from before its one predecessor jumps to it, like one that follows
//! an inlined call.

use super::edit;
use crate::code::Repr;
use crate::ir::Block;
use crate::ir::BlockId;
use crate::ir::BranchCondition;
use crate::ir::Comparison;
use crate::ir::Graph;
use crate::ir::NodeId;
use crate::ir::Op;
use ak::Zone;
use ak::ZoneBitSet;
use ak::ZoneVec;

/// The comparison of swapped operands that has the same result.
fn mirrored(comparison: Comparison) -> Comparison {
    match comparison {
        Comparison::LessThan => Comparison::GreaterThan,
        Comparison::LessThanEquals => Comparison::GreaterThanEquals,
        Comparison::GreaterThan => Comparison::LessThan,
        Comparison::GreaterThanEquals => Comparison::LessThanEquals,
        Comparison::Below => Comparison::Above,
        Comparison::BelowOrEqual => Comparison::AboveOrEqual,
        Comparison::Above => Comparison::Below,
        Comparison::AboveOrEqual => Comparison::BelowOrEqual,
        Comparison::StrictlyEquals
        | Comparison::StrictlyInequals
        | Comparison::LooselyEquals
        | Comparison::LooselyInequals => comparison,
    }
}

/// How many nodes and frame states use each node.
pub(super) fn count_uses<'w>(graph: &Graph, work: &'w Zone) -> ZoneVec<'w, u32> {
    let mut uses = ZoneVec::from_elem_in(0u32, graph.nodes.len(), work);
    let mut frame_state_uses = ZoneVec::from_elem_in(0u32, graph.frame_states.len(), work);
    for block in &graph.blocks {
        for node in block.nodes() {
            let data = graph.node(node);
            for &input in &data.inputs {
                uses[input.index()] += 1;
            }
            if let Some(frame_state) = data.frame_state {
                frame_state_uses[frame_state.index()] += 1;
            }
        }
    }
    for (id, &count) in frame_state_uses.iter().enumerate() {
        if count == 0 {
            continue;
        }
        for (_, value) in graph.frame_state_values(crate::ir::FrameStateId(id as u32), work) {
            uses[value.index()] += count;
        }
    }
    uses
}

/// How many branches on booleans test each node.
fn count_boolean_branch_uses<'w>(graph: &Graph, work: &'w Zone) -> ZoneVec<'w, u32> {
    let mut uses = ZoneVec::from_elem_in(0u32, graph.nodes.len(), work);
    for block in &graph.blocks {
        let Some(control) = block.control else {
            continue;
        };
        if let Op::Branch {
            condition: BranchCondition::Bool,
            ..
        } = graph.node(control).op
        {
            uses[graph.node(control).inputs[0].index()] += 1;
        }
    }
    uses
}

/// The truth of `condition` in `block`, if a branch on it decides it there:
/// a branch on it that one side reaches `block` from, through blocks of one
/// predecessor each (like the true side of an `||`, which tests the same
/// boolean again where the paths join).
fn decided_truth(graph: &Graph, block: BlockId, condition: NodeId) -> Option<bool> {
    let mut block = block;
    // NB: Blocks of one predecessor each form a cycle only where no entry
    //     reaches them, so a walk longer than the blocks gives up.
    for _ in 0..graph.blocks.len() {
        let [predecessor] = graph.block(block).predecessors.as_slice() else {
            return None;
        };
        let control = graph.control(*predecessor);
        if let Op::Branch {
            condition: BranchCondition::Bool,
            if_true,
            if_false,
        } = control.op
            && control.inputs[0] == condition
            && if_true != if_false
        {
            return Some(if_true == block);
        }
        block = *predecessor;
    }
    None
}

/// Makes the predecessors of each block that only branches on a phi of
/// booleans, which nothing else uses, branch on their input of the phi
/// themselves (through a new block on each edge, which jumps on), or jump
/// to the target of a constant one or one that a branch decides. The one
/// predecessor of a block without phis branches on the boolean itself.
fn thread_boolean_branches(graph: &mut Graph, uses: &[u32], work: &Zone) -> bool {
    let block_count = graph.blocks.len();
    // NB: A block whose jump becomes a branch gets the two blocks of its edges. It then jumps nowhere, so it gets
    //     no more.
    let mut new_blocks: ZoneVec<Option<[BlockId; 2]>> = ZoneVec::from_elem_in(None, block_count, work);
    let mut threaded = ZoneBitSet::new_in(block_count, work);
    let mut predecessors = ZoneVec::new_in(work);
    let mut inputs = ZoneVec::new_in(work);
    for block in 0..block_count {
        let data = &graph.blocks[block];
        let Some(control) = data.control else {
            continue;
        };
        let Op::Branch {
            condition: BranchCondition::Bool,
            if_true,
            if_false,
        } = graph.node(control).op
        else {
            continue;
        };
        let condition = graph.node(control).inputs[0];
        match data.phis.as_slice() {
            [phi] if *phi == condition && uses[phi.index()] == 1 => inputs.assign(&graph.node(*phi).inputs),
            [] if data.predecessors.len() == 1 => inputs.assign(&[condition]),
            _ => continue,
        }
        let block_id = BlockId::from_index(block);
        let jumps_here = |predecessor: &BlockId| {
            graph.control(*predecessor).op == Op::Jump { target: block_id } && predecessor.index() < block
        };
        if !data.body.is_empty()
            || data.is_loop_header
            || if_true.index() <= block
            || if_false.index() <= block
            || !data.predecessors.iter().all(jumps_here)
        {
            continue;
        }
        predecessors.assign(&data.predecessors);
        for (predecessor, input) in predecessors.iter().copied().zip(inputs.iter().copied()) {
            let truth = (graph.node(input).repr == Some(Repr::Bool))
                .then(|| graph.constant_value(input).map(|bits| bits != 0))
                .flatten()
                .or_else(|| decided_truth(graph, predecessor, input));
            let predecessor_control = graph.control_id(predecessor);
            if let Some(truth) = truth {
                let target = if truth { if_true } else { if_false };
                edit::make_jump(graph, predecessor_control, target);
                add_predecessor(graph, target, predecessor, block_id);
                continue;
            }
            let is_cold = graph.block(predecessor).is_cold;
            let edges = [if_true, if_false].map(|target| {
                let edge = graph.add_block(Block {
                    predecessors: graph.list(&[predecessor]),
                    is_cold,
                    ..graph.new_block()
                });
                let jump = graph.add(Op::Jump { target }, &[], None);
                graph.blocks[edge.index()].control = Some(jump);
                add_predecessor(graph, target, edge, block_id);
                edge
            });
            let data = &mut graph.nodes[predecessor_control.index()];
            data.op = Op::Branch {
                condition: BranchCondition::Bool,
                if_true: edges[0],
                if_false: edges[1],
            };
            data.inputs.assign(&[input]);
            assert!(
                new_blocks[predecessor.index()].is_none(),
                "a block gets the blocks of one branch"
            );
            new_blocks[predecessor.index()] = Some(edges);
        }
        // NB: Nothing reaches the block anymore.
        for target in [if_true, if_false] {
            remove_predecessor(graph, target, block_id);
        }
        threaded.insert(block);
    }
    if threaded.is_empty() {
        return false;
    }
    // NB: The new blocks follow their predecessor, before their targets.
    let order = ZoneVec::from_iter_in(
        (0..block_count)
            .filter(|block| !threaded.contains(*block))
            .flat_map(|block| {
                core::iter::once(BlockId::from_index(block)).chain(new_blocks[block].into_iter().flatten())
            }),
        work,
    );
    graph.reorder_blocks(&order, work);
    // NB: Where every predecessor jumps to the same target, nothing reaches
    //     the other target anymore.
    edit::remove_unreachable_blocks(graph, work);
    true
}

/// Removes `predecessor` from the predecessors of `target`, and its inputs
/// from the phis of `target`.
fn remove_predecessor(graph: &mut Graph, target: BlockId, predecessor: BlockId) {
    let index = graph
        .block(target)
        .predecessors
        .iter()
        .position(|block| *block == predecessor)
        .expect("the threaded block is a predecessor of its targets");
    graph.blocks[target.index()].predecessors.remove(index);
    for phi in &graph.blocks[target.index()].phis {
        graph.nodes[phi.index()].inputs.remove(index);
    }
}

/// Makes `predecessor` a predecessor of `target`, with the inputs to its
/// phis that `like` (a predecessor of it already) gives them.
fn add_predecessor(graph: &mut Graph, target: BlockId, predecessor: BlockId, like: BlockId) {
    let index = graph
        .block(target)
        .predecessors
        .iter()
        .position(|block| *block == like)
        .expect("the target is a successor of the threaded block");
    graph.blocks[target.index()].predecessors.push(predecessor);
    for phi in &graph.blocks[target.index()].phis {
        let input: NodeId = graph.nodes[phi.index()].inputs[index];
        graph.nodes[phi.index()].inputs.push(input);
    }
}

pub fn run(graph: &mut Graph, work: &Zone) {
    let has_bool_branch = graph.blocks.iter().any(|block| {
        block.control.is_some_and(|control| {
            matches!(
                graph.node(control).op,
                Op::Branch {
                    condition: BranchCondition::Bool,
                    ..
                }
            )
        })
    });
    if !has_bool_branch {
        return;
    }
    // NB: Threading moves the uses of each phi's inputs to the branches.
    let mut uses = count_uses(graph, work);
    if thread_boolean_branches(graph, &uses, work) {
        // NB: Fusion removes comparisons whose uses are all branches, so it
        //     counts them again, without the blocks threading dropped.
        uses = count_uses(graph, work);
    }
    let branch_uses = count_boolean_branch_uses(graph, work);
    let count = graph.nodes.len();
    let mut removed = ZoneBitSet::new_in(count, work);
    let mut inputs = ZoneVec::new_in(work);
    for block in 0..graph.blocks.len() {
        let control = graph.control_id(BlockId::from_index(block));
        let Op::Branch {
            condition: BranchCondition::Bool,
            if_true,
            if_false,
        } = graph.node(control).op
        else {
            continue;
        };
        let comparison = graph.node(control).inputs[0];
        // NB: Only branches may use the comparison, so that the boolean goes
        //     away. A comparison in the branch's block keeps its inputs alive
        //     no longer than to its end; elsewhere, it may keep one input
        //     alive in place of the boolean, but not two.
        let constant = |input: &NodeId| graph.constant_value(*input).is_some();
        let only_branches = uses[comparison.index()] == branch_uses[comparison.index()];
        let in_block = uses[comparison.index()] == 1 && graph.blocks[block].body.contains(&comparison);
        let variable_inputs = graph
            .node(comparison)
            .inputs
            .iter()
            .filter(|input| !constant(input))
            .count();
        if !only_branches || (!in_block && variable_inputs > 1) {
            continue;
        }
        let condition = match graph.node(comparison).op {
            Op::Int32Compare { comparison } => BranchCondition::Int32(comparison),
            Op::Float64Compare { comparison } => BranchCondition::Float64(comparison),
            Op::TaggedEquals { equal } => BranchCondition::TaggedEquals { equal },
            _ => continue,
        };
        inputs.assign(&graph.node(comparison).inputs);
        // NB: Code generation takes a constant on the right as an immediate.
        let condition = if constant(&inputs[0]) && !constant(&inputs[1]) {
            inputs.swap(0, 1);
            match condition {
                BranchCondition::Int32(comparison) => BranchCondition::Int32(mirrored(comparison)),
                BranchCondition::Float64(comparison) => BranchCondition::Float64(mirrored(comparison)),
                condition => condition,
            }
        } else {
            condition
        };
        let data = &mut graph.nodes[control.index()];
        data.op = Op::Branch {
            condition,
            if_true,
            if_false,
        };
        data.inputs.assign(&inputs);
        removed.insert(comparison.index());
    }
    edit::remove_body_nodes(graph, &removed);
}
