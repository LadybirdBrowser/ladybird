/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Bounds fusion: a check of an index against the smaller of two bounds,
//! which nothing else uses, compares the index with each of them. Finding the
//! smaller one takes a comparison of its own, so this takes one less.
//!
//! The bounds of packed and holey elements are of this form (see
//! `element_storage_and_bound()`). The passes before this one see a single
//! bound, which leaves loops with a single comparison where it is invariant.

use super::branch_fusion::count_uses;
use super::edit;
use crate::ir::Block;
use crate::ir::BranchCondition;
use crate::ir::Graph;
use crate::ir::Op;
use ak::Zone;
use ak::ZoneBitSet;

pub fn run(graph: &mut Graph, work: &Zone) {
    let has_bounds = |block: &Block| block.body.iter().any(|node| graph.node(*node).op == Op::Uint32Min);
    if !graph.blocks.iter().any(has_bounds) {
        return;
    }
    let uses = count_uses(graph, work);
    let mut removed = ZoneBitSet::new_in(graph.nodes.len(), work);
    for block in 0..graph.blocks.len() {
        // NB: Only a check right after its bound fuses with it, so that no value lives longer than before.
        for position in 0..graph.blocks[block].body.len() {
            let bound = graph.blocks[block].body[position];
            let next = graph.blocks[block].body.get(position + 1).copied();
            let Some(check) = next.or(graph.blocks[block].control) else {
                continue;
            };
            if graph.node(bound).op != Op::Uint32Min || uses[bound.index()] != 1 {
                continue;
            }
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
                _ => continue,
            };
            let [index, count] = graph.node(check).inputs[..] else {
                unreachable!("a bounds check has two inputs");
            };
            if count != bound {
                continue;
            }
            let [first, second] = graph.node(bound).inputs[..] else {
                unreachable!("a minimum has two inputs");
            };
            let data = &mut graph.nodes[check.index()];
            data.op = op;
            data.inputs.assign(&[index, first, second]);
            removed.insert(bound.index());
        }
    }
    edit::remove_body_nodes(graph, &removed);
}
