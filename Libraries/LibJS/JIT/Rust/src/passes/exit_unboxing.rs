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

use crate::ir::BinaryOp;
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

pub fn run(graph: &mut Graph, work: &Zone) {
    // NB: Boxings that other nodes use stay in frame states, where they
    //     cost nothing more than the unboxed value would.
    let mut used = ZoneBitSet::new_in(graph.nodes.len(), work);
    let mut overflows = ZoneVec::new_in(work);
    for block in &graph.blocks {
        for node in block.nodes() {
            let data = graph.node(node);
            if let Some(frame) = data.frame_state
                && !graph.stress_exits
                && let Some(limit) = input_on_overflow(graph, data)
            {
                overflows.push((node, frame, data.inputs[0], limit));
            }
            for input in &data.inputs {
                used.insert(input.index());
            }
        }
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
