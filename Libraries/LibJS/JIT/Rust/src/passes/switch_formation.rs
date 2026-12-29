/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Switch formation: a run of blocks that each only compare one int32 with
//! another constant, the way the bytecode of a `switch` statement tests its
//! cases one after the other, becomes one `Int32Switch`, which finds the case
//! with jump tables and binary searches.
//!
//! The first block of the run may do anything before its branch. The blocks
//! after it have to be empty, and only reached from the block before them.
//!
//! This runs once the branches have their final form, so it also finds the
//! tests of `if (x === 1) ... else if (x === 2) ...`.

use crate::ir::BlockId;
use crate::ir::BranchCondition;
use crate::ir::Graph;
use crate::ir::NodeId;
use crate::ir::Op;
use ak::Zone;
use ak::ZoneBitSet;
use ak::ZoneVec;

/// Shorter runs compare as often as a switch of their cases would.
const MIN_CASE_COUNT: usize = 5;

/// A block that ends in a comparison of an int32 with a constant.
struct Test {
    value: NodeId,
    constant: i32,
    matched: BlockId,
    otherwise: BlockId,
}

fn test_at_end_of(graph: &Graph, block: BlockId) -> Option<Test> {
    let control = graph.control(block);
    let Op::Branch {
        condition: BranchCondition::Int32(comparison),
        if_true,
        if_false,
    } = control.op
    else {
        return None;
    };
    let (matched, otherwise) = if comparison.equality()? {
        (if_true, if_false)
    } else {
        (if_false, if_true)
    };
    Some(Test {
        value: control.inputs[0],
        constant: graph.int32_constant(control.inputs[1])?,
        matched,
        otherwise,
    })
}

/// Whether `block` does nothing but its test, for control that comes from
/// `predecessor` only.
fn only_tests(graph: &Graph, block: BlockId, predecessor: BlockId) -> bool {
    let block = graph.block(block);
    block.phis.is_empty() && block.body.is_empty() && block.predecessors.as_slice() == [predecessor]
}

pub fn run(graph: &mut Graph, work: &Zone) {
    let mut absorbed = ZoneBitSet::new_in(graph.blocks.len(), work);
    // The blocks of runs that stay as they are, so that each run is only looked at once.
    let mut kept = ZoneBitSet::new_in(graph.blocks.len(), work);
    let mut cases: ZoneVec<'_, (i32, BlockId)> = ZoneVec::new_in(work);
    let mut run = ZoneVec::new_in(work);
    for index in 0..graph.blocks.len() {
        let head = BlockId::from_index(index);
        if absorbed.contains(index) || kept.contains(index) {
            continue;
        }
        let Some(first) = test_at_end_of(graph, head) else {
            continue;
        };
        cases.clear();
        run.clear();
        cases.push((first.constant, first.matched));
        run.push(head);
        let mut otherwise = first.otherwise;
        while let Some(test) = test_at_end_of(graph, otherwise)
            && test.value == first.value
            && only_tests(graph, otherwise, run[run.len() - 1])
        {
            cases.push((test.constant, test.matched));
            run.push(otherwise);
            otherwise = test.otherwise;
        }
        if cases.len() < MIN_CASE_COUNT {
            continue;
        }
        // NB: The first of several tests for the same value decides. That is not worth handling, as it takes a
        //     `switch` with a duplicate case, whose code would become unreachable here.
        cases.sort_unstable_by_key(|(constant, _)| *constant);
        if cases.windows(2).any(|pair| pair[0].0 == pair[1].0) {
            for block in &run {
                kept.insert(block.index());
            }
            continue;
        }
        for block in &run[1..] {
            absorbed.insert(block.index());
        }

        // NB: The targets are different blocks, as each edge of a branch has one of its own.
        for target in cases.iter().map(|(_, target)| *target).chain([otherwise]) {
            for predecessor in &mut graph.blocks[target.index()].predecessors {
                if absorbed.contains(predecessor.index()) {
                    *predecessor = head;
                }
            }
        }
        let zone = graph.zone;
        let control = graph.control_id(head);
        let node = &mut graph.nodes[control.index()];
        node.op = Op::Int32Switch {
            cases: zone.alloc_slice_from_iter(cases.iter().map(|(constant, _)| *constant)),
            targets: zone.alloc_slice_from_iter(cases.iter().map(|(_, target)| *target).chain([otherwise])),
        };
        node.inputs.assign(&[first.value]);
    }
    if !absorbed.is_empty() {
        graph.retain_blocks(|block| !absorbed.contains(block.index()), work);
    }
}
