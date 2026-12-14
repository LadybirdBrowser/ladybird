/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Global value numbering of pure nodes: a node that computes the same
//! operation on the same inputs as a node dominating it is replaced by that
//! node. Nodes that read memory are left to check elimination, which knows
//! when memory changes.
//!
//! Nodes that may exit qualify too: the dominating node made the same check
//! on the same values, so this one cannot fail.

use ak::Zone;
use ak::ZoneVec;

use super::dominators::Dominators;
use super::edit;
use super::edit::Replacements;
use crate::ir::BlockId;
use crate::ir::Graph;
use crate::ir::Node;
use crate::ir::NodeId;
use crate::ir::Op;
use ak::FastHasher;
use ak::ZoneBitSet;
use core::hash::Hash;
use core::hash::Hasher;
use core::mem::discriminant;

fn is_numbered(op: &Op) -> bool {
    let properties = op.properties();
    properties.reads.is_empty()
        && properties.writes.is_empty()
        && !properties.allocates
        && !properties.runs_code
        && !properties.can_lazy_exit
        && !matches!(op, Op::Constant(_) | Op::Phi)
        && !op.is_control()
}

pub fn run(graph: &mut Graph, work: &Zone) {
    run_with_hash(graph, work, |node, replacements| {
        let mut hash = FastHasher::default();
        discriminant(&node.op).hash(&mut hash);
        node.inputs.len().hash(&mut hash);
        for input in &node.inputs {
            replacements.resolve(*input).hash(&mut hash);
        }
        hash.finish()
    });
}

fn run_with_hash(graph: &mut Graph, work: &Zone, hash: impl Fn(&Node, &Replacements) -> u64) {
    if graph
        .blocks
        .iter()
        .flat_map(|block| &block.body)
        .filter(|node| is_numbered(&graph.node(**node).op))
        .take(2)
        .count()
        < 2
    {
        return;
    }
    let dominators = Dominators::for_walk(graph, work);
    let mut replacements = Replacements::new(graph, work);
    let mut removed = ZoneBitSet::new_in(graph.nodes.len(), work);
    let mut changed = false;
    // Entries leave in reverse insertion order, so the stack doubles as
    // the collision chains. Each bucket holds the stack depth of its most
    // recent entry, or zero. Popping that entry restores the previous head.
    let bucket_count = graph.nodes.len().next_power_of_two();
    let bucket = |key: u64| key as usize & (bucket_count - 1);
    let mut heads = ZoneVec::from_elem_in(0usize, bucket_count, work);
    let mut added: ZoneVec<(u64, NodeId, usize)> = ZoneVec::new_in(work);

    // Iterative preorder walk of the dominator tree; leaving a block drops
    // what its nodes made available.
    enum Step {
        Enter(BlockId),
        Leave(usize),
    }
    let mut steps = ZoneVec::from_iter_in(
        (0..graph.blocks.len())
            .rev()
            .map(BlockId::from_index)
            .filter(|block| dominators.is_reachable(*block) && dominators.idom(*block).is_none())
            .map(Step::Enter),
        work,
    );
    while let Some(step) = steps.pop() {
        let block = match step {
            Step::Enter(block) => block,
            Step::Leave(checkpoint) => {
                while added.len() > checkpoint {
                    let (key, _, previous) = added.pop().expect("the scope added a node");
                    heads[bucket(key)] = previous;
                }
                continue;
            }
        };
        let checkpoint = added.len();
        for node_id in graph.block(block).body.iter().copied() {
            let node = graph.node(node_id);
            if !is_numbered(&node.op) {
                continue;
            }
            let key = hash(node, &replacements);
            let head = &mut heads[bucket(key)];
            let mut candidate = *head;
            let mut existing = None;
            while candidate != 0 {
                let (other_key, id, previous) = added[candidate - 1];
                candidate = previous;
                if other_key != key {
                    continue;
                }
                let other = graph.node(id);
                if other.op == node.op
                    && other.inputs.len() == node.inputs.len()
                    && other
                        .inputs
                        .iter()
                        .zip(&node.inputs)
                        .all(|(a, b)| replacements.resolve(*a) == replacements.resolve(*b))
                {
                    existing = Some(id);
                    break;
                }
            }
            if let Some(existing) = existing {
                if node.repr.is_some() {
                    replacements.replace(node_id, existing);
                }
                removed.insert(node_id.index());
                changed = true;
                continue;
            }
            added.push((key, node_id, *head));
            *head = added.len();
        }
        steps.push(Step::Leave(checkpoint));
        for child in dominators.children(block).iter().rev() {
            steps.push(Step::Enter(*child));
        }
    }
    if !changed {
        return;
    }
    replacements.apply(graph);
    edit::remove_nodes(graph, &removed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::Repr;
    use crate::ir::Block;

    #[test]
    fn hash_collisions_do_not_make_different_nodes_equivalent() {
        let mut graph = Graph::default();
        graph.add_block(Block::default());
        let a = graph.add(Op::Constant(1), &[], Some(Repr::Int32), 0);
        let b = graph.add(Op::Constant(2), &[], Some(Repr::Int32), 0);
        let first = graph.add(Op::BoxInt32, &[a], Some(Repr::Tagged), 0);
        let different_input = graph.add(Op::BoxInt32, &[b], Some(Repr::Tagged), 0);
        let different_operation = graph.add(Op::Int32ToFloat64, &[a], Some(Repr::Float64), 0);
        let duplicate = graph.add(Op::BoxInt32, &[a], Some(Repr::Tagged), 0);
        let returned = graph.add(Op::Return, &[duplicate], None, 0);
        graph.blocks[0]
            .body
            .assign(&[first, different_input, different_operation, duplicate]);
        graph.blocks[0].control = Some(returned);
        run_with_hash(&mut graph, crate::test_zone(), |_, _| 0);
        assert_eq!(graph.blocks[0].body, [first, different_input, different_operation]);
        assert_eq!(graph.node(returned).inputs, [first]);
    }

    #[test]
    fn leaving_a_branch_restores_colliding_entries_from_its_dominators() {
        let mut graph = Graph::default();
        let entry = graph.add_block(Block::default());
        let left = graph.add_block(Block::default());
        let right = graph.add_block(Block::default());
        let a = graph.add(Op::Constant(1), &[], Some(Repr::Int32), 0);
        let b = graph.add(Op::Constant(2), &[], Some(Repr::Int32), 0);
        let common = graph.add(Op::BoxInt32, &[a], Some(Repr::Tagged), 0);
        let branch = graph.add(
            Op::Branch {
                condition: crate::ir::BranchCondition::Bool,
                if_true: left,
                if_false: right,
            },
            &[],
            None,
            0,
        );
        graph.blocks[entry.index()].body.push(common);
        graph.blocks[entry.index()].control = Some(branch);
        for block in [left, right] {
            let local = graph.add(Op::BoxInt32, &[b], Some(Repr::Tagged), 0);
            let duplicate = graph.add(Op::BoxInt32, &[a], Some(Repr::Tagged), 0);
            let returned = graph.add(Op::Return, &[duplicate], None, 0);
            graph.blocks[block.index()].predecessors.push(entry);
            graph.blocks[block.index()].body.assign(&[local, duplicate]);
            graph.blocks[block.index()].control = Some(returned);
        }
        run_with_hash(&mut graph, crate::test_zone(), |_, _| 0);
        for block in [left, right] {
            assert_eq!(graph.block(block).body.len(), 1);
            assert_eq!(graph.node(graph.block(block).body[0]).inputs, [b]);
            assert_eq!(graph.control(block).inputs, [common]);
        }
    }
}
