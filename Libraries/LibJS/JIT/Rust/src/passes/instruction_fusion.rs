/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Fuse adjacent instructions where the first is used only by the second.
//! Do this after refinement removal, since refinements are uses too.
//!
//! A check of an index against the smaller of two bounds compares the index
//! with each of them. Finding the smaller one would take another comparison.
//!
//! The bounds of packed and holey elements are of this form (see
//! `element_storage_and_bound()`). The passes before this one see a single
//! bound, which leaves loops with a single comparison where it is invariant.
//!
//! If the length, capacity, check and element load are adjacent and the
//! counts have no other uses, the load itself can do both checks.
//!
//! A check against a typed array length can compare directly with the
//! length in memory, without loading it into a register first.
//!
//! A branch on the result of a bitwise AND can test the bits directly,
//! without computing the masked value into a register.
//!
//! Also use the counts to move a typeof needed only at an exit to that
//! exit. This keeps its input live instead of the name it would produce.

use super::branch_fusion::count_uses;
use super::edit;
use crate::ir::BinaryOp;
use crate::ir::BlockId;
use crate::ir::BranchCondition;
use crate::ir::ElementsKind;
use crate::ir::Graph;
use crate::ir::NodeId;
use crate::ir::Op;
use ak::Zone;
use ak::ZoneBitSet;
use ak::ZoneVec;

fn fuse_bounds(graph: &mut Graph, bound: NodeId, check: NodeId) -> bool {
    let op = match graph.node(check).op {
        Op::CheckBounds => Op::CheckBothBounds,
        Op::Branch {
            condition: BranchCondition::IndexInBounds,
            if_true,
            if_false,
        } => Op::Branch {
            condition: BranchCondition::IndexInBothBounds,
            if_true,
            if_false,
        },
        _ => return false,
    };
    let [index, count] = graph.node(check).inputs[..] else {
        unreachable!("a bounds check has two inputs");
    };
    if count != bound {
        return false;
    }
    let [first, second] = graph.node(bound).inputs[..] else {
        unreachable!("a minimum has two inputs");
    };
    let data = &mut graph.nodes[check.index()];
    data.op = op;
    data.inputs.assign(&[index, first, second]);
    true
}

/// A load right after a CheckBothBounds can check both counts itself, if they were
/// loaded for just this check. Use the same storage pointer for the capacity and the load.
fn fuse_element_load(graph: &mut Graph, block: usize, position: usize, uses: &[u32], removed: &mut ZoneBitSet) {
    if position < 2 {
        return;
    }
    let Some(&[length, capacity, _, check, load]) = graph.blocks[block].body.get(position - 2..position + 3) else {
        return;
    };
    let bounds = graph.node(check);
    if bounds.inputs[1..] != [length, capacity]
        || uses[length.index()] != 1
        || uses[capacity.index()] != 1
        || uses[check.index()] != 0
        || graph.node(length).op != Op::LoadElementsLength
        || graph.node(capacity).op != Op::LoadElementsCapacity
    {
        return;
    }
    let object = graph.node(length).inputs[0];
    let Op::LoadElementAt { kind } = graph.node(load).op else {
        return;
    };
    if matches!(kind, ElementsKind::TypedArray(_))
        || graph.node(capacity).inputs[0] != object
        || graph.node(load).inputs[..] != [object, bounds.inputs[0]]
    {
        return;
    }
    // A speculative check must still report a Hoisted exit at the loop header.
    if graph.speculatively_hoisted.contains(&check) {
        return;
    }
    let state = bounds.frame_state;
    let node = &mut graph.nodes[load.index()];
    node.op = Op::LoadElementChecked;
    node.frame_state = state;
    for id in [length, capacity, check] {
        removed.insert(id.index());
    }
}

fn fuse_typed_array_bounds(graph: &mut Graph, length: NodeId, check: NodeId) -> bool {
    if graph.node(check).op != Op::CheckBounds || graph.node(check).inputs[1] != length {
        return false;
    }
    let array = graph.node(length).inputs[0];
    let data = &mut graph.nodes[check.index()];
    data.op = Op::CheckTypedArrayBounds;
    data.inputs[1] = array;
    true
}

fn fuse_bit_test(graph: &mut Graph, and: NodeId, branch: NodeId) -> bool {
    let control = graph.node(branch);
    let Op::Branch {
        condition: BranchCondition::Int32(comparison),
        if_true,
        if_false,
    } = control.op
    else {
        return false;
    };
    let Some(zero) = comparison.equality() else {
        return false;
    };
    if control.inputs[0] != and || graph.int32_constant(control.inputs[1]) != Some(0) {
        return false;
    }
    let [value, mask] = graph.node(and).inputs[..] else {
        unreachable!("an AND has two inputs");
    };
    let data = &mut graph.nodes[branch.index()];
    data.op = Op::Branch {
        condition: BranchCondition::Int32Test { zero },
        if_true,
        if_false,
    };
    data.inputs.assign(&[value, mask]);
    true
}

pub fn run(graph: &mut Graph, work: &Zone) {
    // Count uses (including frame states) only for graphs with a candidate.
    let make_tables = |graph: &Graph| (count_uses(graph, work), ZoneBitSet::new_in(graph.nodes.len(), work));
    let mut tables = None;
    let mut deferred = ZoneVec::new_in(work);
    for index in 0..graph.blocks.len() {
        // Only fuse adjacent instructions so that no value lives longer than before.
        for position in 0..graph.blocks[index].body.len() {
            let block = &graph.blocks[index];
            let input = block.body[position];
            let next = block.body.get(position + 1).copied();
            let fuse = match graph.node(input).op {
                Op::Uint32Min => fuse_bounds,
                Op::LoadTypedArrayLength => fuse_typed_array_bounds,
                Op::Int32Binary {
                    op: BinaryOp::BitwiseAnd,
                } if next.is_none() => fuse_bit_test,
                _ => continue,
            };
            let Some(user) = next.or(block.control) else {
                continue;
            };
            let (uses, removed) = tables.get_or_insert_with(|| make_tables(graph));
            if uses[input.index()] == 1 && fuse(graph, input, user) {
                removed.insert(input.index());
                if graph.node(user).op == Op::CheckBothBounds {
                    fuse_element_load(graph, index, position, uses, removed);
                }
            }
        }

        // A switch on typeof can test tags directly and still need the name
        // to resume at a case it has never reached. Move the pure computation
        // to the unconditional exit if its frame state is the only use.
        // The exit has no successors, so this cannot move work into a loop.
        let control = graph.control(BlockId::from_index(index));
        if !matches!(control.op, Op::Exit { .. }) {
            continue;
        }
        let frame = control.frame_state.expect("an exit has a frame state");
        for &(_, value) in &graph.frame_state(frame).values {
            if graph.node(value).op != Op::Typeof {
                continue;
            }
            let (uses, removed) = tables.get_or_insert_with(|| make_tables(graph));
            if uses[value.index()] == 1 {
                removed.insert(value.index());
                deferred.push((index, value));
            }
        }
    }
    if let Some((_, removed)) = tables {
        edit::remove_body_nodes(graph, &removed);
        for (index, value) in deferred {
            graph.blocks[index].body.push(value);
        }
    }
}
