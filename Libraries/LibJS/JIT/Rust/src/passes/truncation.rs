/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Truncation: int32 operations whose results only reach users that read
//! their low 32 bits stop checking for overflow.
//!
//! Additions, subtractions and unsigned right shifts of int32 values exit
//! where the result is no int32, so that the interpreter can produce the
//! number. But where every user converts the result with ToInt32 or
//! ToUint32 (`(a + b) | 0`, shifts, other bitwise operations, stores to
//! integer typed arrays), the low 32 bits of the result are all that
//! matters, and the operation wraps instead (`Op::Int32WrappingBinary`).
//!
//! Wrapping additions and subtractions read only the low 32 bits of their
//! operands too: the sum of int32 values that wrapped is congruent modulo
//! 2^32 to the exact sum, which doubles hold exactly as long as it stays
//! below 2^53, so chains like `(a + b + c) | 0` wrap as a whole. So do the
//! wrapping multiplications of `Math.imul`.
//!
//! Frame states need the exact value, so values they hold do not wrap.
//! The pass runs before simplification removes the `x | 0` that ToInt32 of
//! an int32 builds.
//!
//! Comparisons of uint32 values (`(a >>> 0) < (b >>> 0)`, whose results
//! may also be doubles) only read the bits of the shifted values as well:
//! they first become unsigned comparisons of those bits, which leaves the
//! shifts unused. The other operand may also be an int32 that is never
//! negative, like an element of a Uint16Array.

use super::simplify::constant_number;
use crate::code::Repr;
use crate::ir::AtomicsOperation;
use crate::ir::BinaryOp;
use crate::ir::ElementsKind;
use crate::ir::FrameStateId;
use crate::ir::Graph;
use crate::ir::NodeId;
use crate::ir::Op;
use crate::ir::TypedArrayElement;
use ak::Zone;
use ak::ZoneVec;

/// The operations that wrap where their users only read the low 32 bits.
fn can_wrap(op: &Op) -> bool {
    matches!(
        op,
        Op::Int32Binary {
            op: BinaryOp::Add | BinaryOp::Sub | BinaryOp::UnsignedRightShift
        }
    )
}

/// Whether input `index` of `user` only reads its low 32 bits, given the
/// nodes that are to wrap.
fn reads_low_bits(graph: &Graph, user: NodeId, index: usize, wrapping: &[bool]) -> bool {
    match graph.node(user).op {
        Op::Int32Binary { op } | Op::Int32WrappingBinary { op } if op.is_bitwise() => true,
        Op::Int32Binary {
            op: BinaryOp::Add | BinaryOp::Sub,
        } => wrapping[user.index()],
        // NB: The low 32 bits of a product only depend on the low 32 bits of
        //     its factors.
        Op::Int32WrappingBinary {
            op: BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul,
        } => true,
        Op::StoreDataViewValue { element } => index == 2 && !element.is_float(),
        // NB: A store returns its operand, which compiled code then boxes.
        Op::AtomicsAccess { op, .. } => op != AtomicsOperation::Store && (2..2 + op.operand_count()).contains(&index),
        // NB: Clamped elements clamp the value instead.
        Op::StoreElementAt {
            kind: ElementsKind::TypedArray(element),
        } => {
            index == 2
                && !matches!(
                    element,
                    TypedArrayElement::Uint8Clamped | TypedArrayElement::Float32 | TypedArrayElement::Float64
                )
        }
        _ => false,
    }
}

/// An operand of a comparison of uint32 values.
enum Uint32Operand {
    /// The `Repr::Int32` value whose bits are the uint32 value.
    Bits(NodeId),
    /// The same for a value that is never negative, which signed
    /// comparisons compare just as well.
    NonNegative(NodeId),
    Constant(u32),
}

/// The uint32 value `number` is, if it is one.
fn uint32_constant(number: f64) -> Option<Uint32Operand> {
    (number.fract() == 0.0 && (0.0..4294967296.0).contains(&number)).then_some(Uint32Operand::Constant(number as u32))
}

/// What `value`, an operand of an int32 comparison (or a float64 one, if
/// `float64`), is as a uint32 value, if it is one.
fn uint32_operand(graph: &Graph, value: NodeId, float64: bool) -> Option<Uint32Operand> {
    let node = graph.node(graph.unrefined(value));
    let shifted_by_zero = |node: &crate::ir::Node| {
        graph
            .constant_value(node.inputs[1])
            .is_some_and(|amount| amount & 31 == 0)
            .then_some(Uint32Operand::Bits(node.inputs[0]))
    };
    match (&node.op, float64) {
        (Op::Constant(bits), false) => {
            let integer = (*bits as u32).cast_signed();
            (integer >= 0).then_some(Uint32Operand::Constant(integer.cast_unsigned()))
        }
        (Op::Constant(bits), true) => uint32_constant(f64::from_bits(*bits)),
        (
            Op::Int32Binary {
                op: BinaryOp::UnsignedRightShift,
            }
            | Op::Int32WrappingBinary {
                op: BinaryOp::UnsignedRightShift,
            },
            false,
        ) => shifted_by_zero(node),
        // NB: Simplification has not removed the boxing of operands yet.
        //     Comparing a number needs no check that it is an int32.
        (Op::CheckNumber | Op::UnboxDouble, true) | (Op::CheckInt32 | Op::UnboxInt32, false) => {
            let boxed = graph.node(graph.unrefined(node.inputs[0]));
            match boxed.op {
                Op::BoxFloat64 => uint32_operand(graph, boxed.inputs[0], true),
                Op::BoxInt32 => uint32_operand(graph, boxed.inputs[0], false),
                _ => constant_number(graph, node.inputs[0]).and_then(uint32_constant),
            }
        }
        (Op::Int32ToFloat64, true) => uint32_operand(graph, node.inputs[0], false),
        (Op::Uint32ToFloat64, true) => {
            let bits = graph.node(node.inputs[0]);
            let is_shift = matches!(
                bits.op,
                Op::Int32WrappingBinary {
                    op: BinaryOp::UnsignedRightShift
                }
            );
            let shifted = is_shift.then(|| shifted_by_zero(bits)).flatten();
            shifted.or(Some(Uint32Operand::Bits(node.inputs[0])))
        }
        (_, false) if graph.is_non_negative_int32(value) => Some(Uint32Operand::NonNegative(value)),
        _ => None,
    }
}

/// Collect the operations that may wrap and turn comparisons of uint32
/// values into unsigned comparisons of their bits.
fn collect_candidates<'w>(graph: &mut Graph, work: &'w Zone) -> ZoneVec<'w, NodeId> {
    let mut candidates = ZoneVec::new_in(work);
    for block in 0..graph.blocks.len() {
        for index in 0..graph.blocks[block].body.len() {
            let node = graph.blocks[block].body[index];
            let (comparison, float64) = match graph.node(node).op {
                Op::Int32Compare { comparison } => (comparison, false),
                Op::Float64Compare { comparison } => (comparison, true),
                ref op => {
                    if can_wrap(op) {
                        candidates.push(node);
                    }
                    continue;
                }
            };
            let inputs = &graph.node(node).inputs;
            let (Some(lhs), Some(rhs)) = (
                uint32_operand(graph, inputs[0], float64),
                uint32_operand(graph, inputs[1], float64),
            ) else {
                continue;
            };
            // NB: Simplification folds comparisons of constants, and makes those of values that are never negative
            //     signed ones, which other passes know more about.
            if !matches!(lhs, Uint32Operand::Bits(_)) && !matches!(rhs, Uint32Operand::Bits(_)) {
                continue;
            }
            let inputs = [lhs, rhs].map(|operand| match operand {
                Uint32Operand::Bits(value) | Uint32Operand::NonNegative(value) => value,
                Uint32Operand::Constant(integer) => graph.typed_constant(u64::from(integer), Repr::Int32),
            });
            let data = &mut graph.nodes[node.index()];
            data.op = Op::Int32Compare {
                comparison: comparison.unsigned(),
            };
            data.inputs.assign(&inputs);
        }
    }
    candidates
}

pub fn run(graph: &mut Graph, work: &Zone) {
    let candidates = collect_candidates(graph, work);
    if candidates.is_empty() {
        return;
    }
    let wrapping = work.alloc_slice_fill(graph.nodes.len(), false);
    for node in &candidates {
        wrapping[node.index()] = true;
    }

    // Only keep the uses of candidates. For the other nodes we just need
    // to know if a boxing of a candidate is used at all.
    let mut uses = ZoneVec::new_in(work);
    let used = work.alloc_slice_fill(graph.nodes.len(), false);
    // The node each frame state belongs to alone, if any: those of nodes
    // that wrap go away with their exits.
    let mut owners = ZoneVec::from_elem_in(Owner::None, graph.frame_states.len(), work);
    for block in &graph.blocks {
        if let Some(frame_state) = block.start_frame_state {
            share(&mut owners, frame_state, Owner::Shared);
        }
        for node in block.nodes() {
            let data = graph.node(node);
            if let Some(frame_state) = data.frame_state {
                share(&mut owners, frame_state, Owner::Node(node));
            }
            for (index, &input) in data.inputs.iter().enumerate() {
                used[input.index()] = true;
                if wrapping[input.index()] {
                    uses.push((input, node, index));
                }
            }
        }
    }
    for frame_state in &graph.frame_states {
        if let Some(parent) = frame_state.parent {
            share(&mut owners, parent, Owner::Shared);
        }
    }

    // Start from every candidate wrapping, and drop those with users that
    // need more than the low 32 bits until none is left. Values of frame
    // states that stay need all their bits too. As fewer operations wrap,
    // the set of values required by frame states can only grow.
    loop {
        let mut changed = false;
        for (frame_state, owner) in graph.frame_states.iter().zip(&owners) {
            if matches!(owner, Owner::Node(node) if wrapping[node.index()]) {
                continue;
            }
            for (_, value) in &frame_state.values {
                used[value.index()] = true;
                if wrapping[value.index()] {
                    wrapping[value.index()] = false;
                    changed = true;
                }
            }
        }
        // Visit users before their inputs where possible, so a chain of
        // additions can stop wrapping in one pass.
        for &(input, user, index) in uses.iter().rev() {
            if !wrapping[input.index()] {
                continue;
            }
            // NB: The builder boxes every result it writes to a slot.
            //     Dead code elimination will remove unused boxings.
            if !used[user.index()] && graph.node(user).op == Op::BoxInt32 {
                continue;
            }
            if !reads_low_bits(graph, user, index, wrapping) {
                wrapping[input.index()] = false;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    for &node in &candidates {
        if wrapping[node.index()] {
            super::edit::make_wrapping(graph, node);
        }
    }
}

#[derive(Clone, Copy)]
enum Owner {
    None,
    Node(NodeId),
    Shared,
}

fn share(owners: &mut [Owner], frame_state: FrameStateId, owner: Owner) {
    let current = &mut owners[frame_state.index()];
    *current = match *current {
        Owner::None => owner,
        _ => Owner::Shared,
    };
}
