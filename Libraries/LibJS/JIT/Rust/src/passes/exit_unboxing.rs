/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Exit unboxing: frame states take unboxed values instead of their boxings.
//!
//! Unboxed operations box their results for the interpreter's slots, but
//! where only exits read a boxing, it is computed (and kept in a register or
//! spilled) on the fast path for nothing: exits box int32, double and
//! boolean values themselves. Frame states then take the unboxed value,
//! which dominates its boxing and thus the exit, and dead code elimination
//! removes the boxing.
//!
//! The same change to the frame states in a loop lets us move a
//! BoxFloat64 out of its header when only code after the loop needs it.

use super::dominators::Dominators;
use crate::ir::BinaryOp;
use crate::ir::BlockId;
use crate::ir::Graph;
use crate::ir::Node;
use crate::ir::Op;
use crate::ir::value;
use ak::Zone;
use ak::ZoneBitSet;
use ak::ZoneVec;

fn is_boxing(op: &Op) -> bool {
    matches!(op, Op::BoxInt32 | Op::BoxFloat64 | Op::BoxBool)
}

/// Only one input can make an increment or decrement overflow. Materialize
/// that constant at the exit so the original input need not stay live across
/// the operation.
fn input_on_overflow(graph: &Graph, node: &Node) -> Option<i32> {
    match node.op {
        Op::Int32Binary {
            op: op @ (BinaryOp::Add | BinaryOp::Sub),
        } => match (op, graph.int32_constant(node.inputs[1])?) {
            (BinaryOp::Add, 1) | (BinaryOp::Sub, -1) => Some(i32::MAX),
            (BinaryOp::Sub, 1) | (BinaryOp::Add, -1) => Some(i32::MIN),
            _ => None,
        },
        _ => None,
    }
}

/// A loop carrying an unboxed double may still box it on every iteration
/// for a use after the loop. Try placing the boxing on an edge out of
/// the loop. The walk below checks that it would still dominate all
/// its uses outside frame states.
fn boxing_exits<'w>(graph: &Graph, dominators: &mut Dominators, work: &'w Zone) -> ZoneVec<'w, (BlockId, BlockId)> {
    let mut exits = ZoneVec::new_in(work);
    if !graph.blocks.iter().any(|block| block.is_loop_header) {
        return exits;
    }
    dominators.ensure_numbered(graph);
    for loop_ in dominators.loops(graph) {
        let header = loop_.header;
        let body = &graph.block(header).body;
        if !body.iter().any(|&node| graph.node(node).op == Op::BoxFloat64) {
            continue;
        }
        let Some(exit) = loop_
            .blocks
            .iter()
            .flat_map(|block| graph.successors(BlockId::from_index(block)))
            .find(|block| {
                !loop_.blocks.contains(block.index())
                    && graph.block(*block).predecessors.len() == 1
                    && !graph.block(*block).is_cold
            })
        else {
            continue;
        };
        if dominators.dominates(header, exit) {
            exits.push((header, exit));
        }
    }
    exits
}

pub fn run(graph: &mut Graph, work: &Zone, dominators: &mut Dominators) {
    let exits = boxing_exits(graph, dominators, work);
    let mut targets = ZoneVec::new_in(work);
    if !exits.is_empty() {
        targets.resize(graph.nodes.len(), None);
        for &(header, exit) in &exits {
            for &id in &graph.block(header).body {
                if graph.node(id).op == Op::BoxFloat64 {
                    targets[id.index()] = Some(exit);
                }
            }
        }
    }

    // NB: Frame states in the loop cannot use a boxing moved to its
    //     exit. Keep other live boxings in frame states, where they
    //     cost nothing more than the unboxed value would.
    let mut used = ZoneBitSet::new_in(graph.nodes.len(), work);
    let mut overflows = ZoneVec::new_in(work);
    for (index, block) in graph.blocks.iter().enumerate() {
        for node in block.nodes() {
            let data = graph.node(node);
            if let Some(frame) = data.frame_state
                && !graph.stress_exits
                && let Some(limit) = input_on_overflow(graph, data)
            {
                overflows.push((node, frame, data.inputs[0], limit));
            }
            for (position, input) in data.inputs.iter().enumerate() {
                if let Some(&Some(exit)) = targets.get(input.index()) {
                    // A phi reads each input on its edge.
                    let user = if data.op == Op::Phi {
                        block.predecessors[position]
                    } else {
                        BlockId::from_index(index)
                    };
                    if dominators.dominates(exit, user) {
                        continue;
                    }
                }
                used.insert(input.index());
            }
        }
    }
    for &(header, exit) in &exits {
        let [source, target] = graph.blocks.get_disjoint_mut([header.index(), exit.index()]).unwrap();
        let start = target.body.len();
        source.body.retain(|node| {
            if targets[node.index()].is_none() || used.contains(node.index()) {
                return true;
            }
            target.body.push(*node);
            false
        });
        // Place the boxings before any uses in the exit block itself.
        target.body.rotate_left(start);
    }

    let nodes = &graph.nodes;
    for frame_state in &mut graph.frame_states {
        for (_, value) in &mut frame_state.values {
            let node = &nodes[value.index()];
            if is_boxing(&node.op) && !used.contains(value.index()) {
                *value = node.inputs[0];
            }
        }
    }

    for (node, frame, input, limit) in overflows.iter().copied() {
        // A CheckInt32 proves the tagged input held this same integer.
        // Its own exit still needs the actual value if that check fails.
        let checked = graph.node(input);
        let tagged = (checked.op == Op::CheckInt32).then(|| checked.inputs[0]);
        let is_input = |value| value == input || Some(value) == tagged;
        let state = graph.frame_state(frame);
        if !state.values.iter().any(|&(_, value)| is_input(value)) {
            continue;
        }
        // Other checks sharing this state can exit for other inputs.
        let mut copy = state.clone();
        let constant = graph.constant(value::int32(limit));
        for (_, value) in &mut copy.values {
            if is_input(*value) {
                *value = constant;
            }
        }
        graph.nodes[node.index()].frame_state = Some(graph.add_frame_state(copy));
    }
}
