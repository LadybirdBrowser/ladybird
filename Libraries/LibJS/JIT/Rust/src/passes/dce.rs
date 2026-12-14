/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Dead code elimination: removes nodes whose values nobody uses, as long
//! as running them has no effect beyond producing their value. Frame states
//! count as uses, since exits need their values. Int32 arithmetic only
//! exits to produce a value that is no int32, so it goes too. Branches both
//! of whose edges lead to the same place, doing nothing, become jumps.

use super::edit;
use crate::ir::Graph;
use crate::ir::Op;
use ak::Zone;
use ak::ZoneVec;

/// Whether a node can be dropped when its value is unused.
fn is_removable(op: &Op) -> bool {
    if matches!(op, Op::Phi | Op::Int32Binary { .. }) {
        return true;
    }
    let info = op.info();
    if info.is_control || info.exit_kind.is_some() {
        return false;
    }
    let properties = info.properties();
    !properties.can_lazy_exit && !properties.allocates && properties.writes.is_empty() && !properties.runs_code
}

/// Returns whether folding branches may have exposed more branches to fold.
pub fn run(graph: &mut Graph, work: &Zone) -> bool {
    remove_dead_nodes(graph, work);
    // NB: Branches whose edges did the same are left jumping where they go,
    //     which leaves what only they used dead.
    if edit::fold_branches_to_one_target(graph, work) {
        remove_dead_nodes(graph, work);
        return true;
    }
    false
}

fn remove_dead_nodes(graph: &mut Graph, work: &Zone) {
    let count = graph.nodes.len();
    let live = work.alloc_slice_fill(count, false);
    let live_frames = work.alloc_slice_fill(graph.frame_states.len(), false);
    let mut pending = ZoneVec::with_capacity_in(count.min(256), work);
    // Visit users before their inputs where possible. By the time we reach
    // a live input we've already marked it and needn't look at its effects.
    for root in graph.blocks.iter().flat_map(|block| block.nodes()).rev() {
        if live[root.index()] {
            continue;
        }
        let data = graph.node(root);
        if data.repr.is_some() && is_removable(&data.op) {
            continue;
        }
        live[root.index()] = true;
        let mut current = Some(data);
        while let Some(data) = current {
            for &input in &data.inputs {
                if !live[input.index()] {
                    live[input.index()] = true;
                    pending.push(input);
                }
            }
            let mut frame = data.frame_state;
            while let Some(id) = frame {
                if live_frames[id.index()] {
                    break;
                }
                live_frames[id.index()] = true;
                let state = graph.frame_state(id);
                for &(_, value) in &state.values {
                    if !live[value.index()] {
                        live[value.index()] = true;
                        pending.push(value);
                    }
                }
                frame = state.parent;
            }
            current = pending.pop().map(|next| graph.node(next));
        }
    }
    for block in &mut graph.blocks {
        block.body.retain(|node| live[node.index()]);
        block.phis.retain(|node| live[node.index()]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::{Repr, ResumeMode};
    use crate::ir::{BinaryOp, Block, FrameState, NodeId};
    use crate::snapshot::CellId;

    #[test]
    fn unused_cycles_of_pure_values_are_removed() {
        let mut graph = Graph::default();
        graph.add_block(Block::default());
        let constant = graph.add(Op::Constant(1), &[], Some(Repr::Int32), 0);
        let phi = graph.add(Op::Phi, &[], Some(Repr::Int32), 0);
        let add = graph.add(
            Op::Int32Binary {
                op: BinaryOp::BitwiseOr,
            },
            &[phi, constant],
            Some(Repr::Int32),
            0,
        );
        graph.nodes[phi.index()].inputs.assign(&[phi, add]);
        graph.blocks[0].phis.push(phi);
        graph.blocks[0].body.push(add);
        let returned = graph.add(Op::Return, &[constant], None, 0);
        graph.blocks[0].control = Some(returned);
        remove_dead_nodes(&mut graph, crate::test_zone());
        assert!(graph.blocks[0].phis.is_empty());
        assert!(graph.blocks[0].body.is_empty());
        assert_eq!(graph.blocks[0].control, Some(returned));
    }

    #[test]
    fn shared_frame_states_keep_nested_virtual_object_properties_alive() {
        let mut graph = Graph::default();
        graph.add_block(Block::default());
        let constant = graph.add(Op::Constant(1), &[], Some(Repr::Int32), 0);
        let boxed = graph.add(Op::BoxInt32, &[constant], Some(Repr::Tagged), 0);
        let object = graph.add(
            Op::VirtualObject {
                kind: crate::ir::VirtualObjectKind::Object {
                    shape: CellId::from_address(1),
                },
                allocation: NodeId(0),
            },
            &[boxed],
            Some(Repr::Tagged),
            0,
        );
        let frame = graph.add_frame_state(FrameState {
            executable: 0,
            pc: 0,
            mode: ResumeMode::ResumeAt,
            values: ak::ZoneVec::from_slice_in(&[(0, object)], crate::test_zone()),
            in_frame: ak::ZoneVec::new_in(crate::test_zone()),
            parent: None,
            passed_argument_count: None,
            legacy_arguments: 0..0,
        });
        graph.blocks[0].body.push(boxed);
        for _ in 0..2 {
            let check = graph.add(Op::CheckObject, &[boxed], Some(Repr::Tagged), 0);
            graph.nodes[check.index()].frame_state = Some(frame);
            graph.blocks[0].body.push(check);
        }
        let returned = graph.add(Op::Return, &[constant], None, 0);
        graph.blocks[0].control = Some(returned);
        remove_dead_nodes(&mut graph, crate::test_zone());
        assert!(graph.blocks[0].body.contains(&boxed));
        assert_eq!(graph.blocks[0].body.len(), 3);
    }
}
