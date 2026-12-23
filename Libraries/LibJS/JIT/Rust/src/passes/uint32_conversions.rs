/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Uint32 conversions: the ways to spell `x >>> 0` with a branch.
//!
//! Code compiled from C++ often reads an int32 `x` as an unsigned number with
//! `x >= 0 ? x : 4294967296 + x`, mostly in a function of its own that every
//! unsigned comparison calls twice. The value where the paths join is
//! `Uint32ToFloat64` of the bits of `x`, or `x` itself where it is known not
//! to be negative (like an element of a Uint16Array), without a branch.
//!
//! The pass runs before truncation, which makes comparisons of such values
//! unsigned comparisons of their bits, and before representation selection,
//! which would make the phi one of doubles.

use super::edit;
use super::edit::Replacements;
use crate::code::Repr;
use crate::ir::BinaryOp;
use crate::ir::BlockId;
use crate::ir::BranchCondition;
use crate::ir::Comparison;
use crate::ir::Graph;
use crate::ir::NodeId;
use crate::ir::Op;
use crate::ir::value;
use ak::Zone;

/// 2^32, what the conversion adds to negative values.
const TWO_TO_THE_32: f64 = 4_294_967_296.0;

/// A phi that is the uint32 value of the bits of an int32.
struct Conversion {
    /// The block that branches on the sign of the integer.
    branch: BlockId,
    /// Where it goes if the integer is not negative.
    if_non_negative: BlockId,
    join: BlockId,
    phi: NodeId,
    integer: NodeId,
}

/// The value that `value` checks, boxes, unboxes or converts, all of which keep the number it is.
fn converted_value(graph: &Graph, mut value: NodeId) -> NodeId {
    loop {
        value = graph.unrefined(value);
        let node = graph.node(value);
        match node.op {
            Op::CheckInt32 | Op::CheckNumber | Op::UnboxInt32 | Op::BoxInt32 | Op::Int32ToFloat64 => {
                value = node.inputs[0];
            }
            _ => return value,
        }
    }
}

fn is_two_to_the_32(graph: &Graph, value: NodeId) -> bool {
    let value = converted_value(graph, value);
    graph
        .constant_value(value)
        .is_some_and(|bits| match graph.node(value).repr {
            Some(Repr::Float64) => f64::from_bits(bits) == TWO_TO_THE_32,
            Some(Repr::Tagged) => value::is_double(bits) && f64::from_bits(bits) == TWO_TO_THE_32,
            _ => false,
        })
}

/// Whether `value` is the boxed double `4294967296 + integer`.
fn is_wrapped_integer(graph: &Graph, value: NodeId, integer: NodeId) -> bool {
    let boxed = graph.node(graph.unrefined(value));
    if boxed.op != Op::BoxFloat64 {
        return false;
    }
    let sum = graph.node(graph.unrefined(boxed.inputs[0]));
    if sum.op != (Op::Float64Binary { op: BinaryOp::Add }) {
        return false;
    }
    let is_integer = |operand: NodeId| converted_value(graph, operand) == integer;
    (is_two_to_the_32(graph, sum.inputs[0]) && is_integer(sum.inputs[1]))
        || (is_two_to_the_32(graph, sum.inputs[1]) && is_integer(sum.inputs[0]))
}

/// Whether the path `block` to `join` does nothing but compute a number from `integer` and constants.
fn only_converts(graph: &Graph, block: BlockId, join: BlockId, integer: NodeId) -> bool {
    let block = graph.block(block);
    let control = block.control.expect("every block has a control node");
    block.phis.is_empty()
        && graph.node(control).op == (Op::Jump { target: join })
        && block.body.iter().all(|node| match graph.node(*node).op {
            // NB: These always pass here, but checks of other values may stand for conversions that run code.
            Op::CheckInt32 | Op::CheckNumber => {
                let checked = converted_value(graph, *node);
                checked == integer || is_two_to_the_32(graph, checked)
            }
            Op::UnboxInt32
            | Op::BoxInt32
            | Op::Int32ToFloat64
            | Op::BoxFloat64
            | Op::Float64Binary { op: BinaryOp::Add }
            | Op::Refine { .. } => true,
            _ => false,
        })
}

/// The conversion whose paths join in `join`, if they do nothing else.
fn conversion_joining_in(graph: &Graph, join: BlockId) -> Option<Conversion> {
    let &[phi] = graph.block(join).phis.as_slice() else {
        return None;
    };
    let &[first, second] = graph.block(join).predecessors.as_slice() else {
        return None;
    };
    let (&[branch], &[other_branch]) = (
        graph.block(first).predecessors.as_slice(),
        graph.block(second).predecessors.as_slice(),
    ) else {
        return None;
    };
    if branch != other_branch || first == second {
        return None;
    }

    let control = graph.control(branch);
    let Op::Branch {
        condition: BranchCondition::Bool,
        if_true,
        if_false,
    } = control.op
    else {
        return None;
    };
    let compare = graph.node(graph.unrefined(control.inputs[0]));
    let Op::Int32Compare { comparison } = compare.op else {
        return None;
    };
    if graph.int32_constant(compare.inputs[1]) != Some(0) {
        return None;
    }
    let (if_non_negative, if_negative) = match comparison {
        Comparison::GreaterThanEquals => (if_true, if_false),
        Comparison::LessThan => (if_false, if_true),
        _ => return None,
    };

    let integer = compare.inputs[0];
    let converted = converted_value(graph, integer);
    let inputs = &graph.node(phi).inputs;
    let (unchanged, wrapped) = if (first, second) == (if_non_negative, if_negative) {
        (inputs[0], inputs[1])
    } else {
        (inputs[1], inputs[0])
    };
    if graph.node(phi).repr != Some(Repr::Tagged)
        || converted_value(graph, unchanged) != converted
        || !is_wrapped_integer(graph, wrapped, converted)
        || !only_converts(graph, first, join, converted)
        || !only_converts(graph, second, join, converted)
    {
        return None;
    }
    Some(Conversion {
        branch,
        if_non_negative,
        join,
        phi,
        integer,
    })
}

pub fn run(graph: &mut Graph, work: &Zone) {
    let mut replacements = Replacements::new(graph, work);
    let mut changed = false;
    for join in 0..graph.blocks.len() {
        let Some(conversion) = conversion_joining_in(graph, BlockId::from_index(join)) else {
            continue;
        };
        // NB: Frame states of the start of the join may refer to the phi, so its replacement has to be computed
        //     before that.
        let append = |graph: &mut Graph, op: Op<'static>, input: NodeId, repr: Repr| {
            let node = graph.add(op, &[input], Some(repr));
            graph.blocks[conversion.branch.index()].body.push(node);
            node
        };
        let boxed = if graph.is_non_negative_int32(conversion.integer) {
            append(graph, Op::BoxInt32, conversion.integer, Repr::Tagged)
        } else {
            let number = append(graph, Op::Uint32ToFloat64, conversion.integer, Repr::Float64);
            append(graph, Op::BoxFloat64, number, Repr::Tagged)
        };
        replacements.replace(conversion.phi, boxed);
        graph.blocks[conversion.join.index()].phis.clear();
        let control = graph.control_id(conversion.branch);
        edit::make_jump(graph, control, conversion.if_non_negative);
        changed = true;
    }
    if changed {
        replacements.apply(graph);
        edit::clean_up_control_flow(graph, work);
    }
}
