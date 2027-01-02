/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Graph edits shared by the passes: replacing values, removing nodes, and
//! cleaning up the control flow graph after control nodes lost successors.

use crate::code::{ExitKind, Repr};
use crate::ir::BlockId;
use crate::ir::FrameState;
use crate::ir::FrameStateId;
use crate::ir::Graph;
use crate::ir::Node;
use crate::ir::NodeId;
use crate::ir::Op;
use crate::snapshot::CellId;
use ak::Zone;
use ak::ZoneBitSet;
use ak::ZoneVec;

/// Values to replace by other values, as a pass decides them.
pub struct Replacements<'w> {
    /// Values without a replacement map to themselves.
    map: ZoneVec<'w, NodeId>,
    initial_node_count: usize,
}

impl Clone for Replacements<'_> {
    fn clone(&self) -> Self {
        Self {
            map: self.map.clone(),
            initial_node_count: self.initial_node_count,
        }
    }

    fn clone_from(&mut self, other: &Self) {
        // Keep the memory of the map for the next round.
        self.map.assign(&other.map);
        self.initial_node_count = other.initial_node_count;
    }
}

impl<'w> Replacements<'w> {
    /// No replacements, which keep their table in `work`.
    pub fn new(graph: &Graph, work: &'w Zone) -> Self {
        Self {
            map: ZoneVec::new_in(work),
            initial_node_count: graph.nodes.len(),
        }
    }

    /// Forgets all replacements. The table keeps its memory.
    pub fn clear(&mut self) {
        self.map.clear();
    }

    fn grow(&mut self, size: usize) {
        let start = self.map.len();
        self.map.resize(size, NodeId(0));
        // ZoneVec keeps its length in a u32, so check the conversion once.
        let mut next = NodeId::from_index(start);
        for value in &mut self.map[start..] {
            *value = next;
            next.0 += 1;
        }
    }

    /// Makes every use of `value` a use of `replacement` instead.
    pub fn replace(&mut self, value: NodeId, replacement: NodeId) {
        debug_assert_ne!(value, replacement);
        if value.index() >= self.map.len() {
            self.grow((value.index() + 1).max(self.initial_node_count));
        }
        self.map[value.index()] = replacement;
    }

    /// What a use of `value` uses after the replacements.
    pub fn resolve(&self, mut value: NodeId) -> NodeId {
        while let Some(&next) = self.map.get(value.index())
            && next != value
        {
            value = next;
        }
        value
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Applies the replacements to the inputs and frame states, then forgets them.
    pub fn apply(&mut self, graph: &mut Graph) {
        if self.is_empty() {
            return;
        }
        // The graph may have grown since the last replacement.
        if self.map.len() < graph.nodes.len() {
            self.grow(graph.nodes.len());
        }
        // Only now that all replacements are final can we flatten the chains.
        // Update the whole chain so that even a long one takes linear time.
        for index in 0..self.map.len() {
            let next = self.map[index];
            if next.index() == index {
                continue;
            }
            let replacement = self.resolve(next);
            let mut current = NodeId::from_index(index);
            while self.map[current.index()] != replacement {
                current = core::mem::replace(&mut self.map[current.index()], replacement);
            }
        }
        for node in &mut graph.nodes {
            for input in &mut node.inputs {
                *input = self.map[input.index()];
            }
        }
        for frame_state in &mut graph.frame_states {
            for (_, value) in &mut frame_state.values {
                *value = self.map[value.index()];
            }
        }
        self.clear();
    }
}

/// Makes every use of a refined value (see `Op::refined_input()`) a use of
/// the value it refines, once the passes no longer move or share nodes:
/// `Refine` nodes go away, and checks no longer have a value, so that
/// refining costs no register. This also lets us fold the addresses of
/// embedded cells, since no load can move above its check anymore.
pub fn remove_refinements(graph: &mut Graph, work: &Zone) {
    let mut replacements = Replacements::new(graph, work);
    let mut removed = ZoneBitSet::new_in(graph.nodes.len(), work);
    let mut addresses = ZoneVec::new_in(work);
    let mut object_inputs = ZoneBitSet::new_in(graph.nodes.len(), graph.zone);
    // A single predecessor's last check holds here as well. Start
    // fresh at entries, joins and predecessors not visited yet.
    let last_objects = work.alloc_slice_fill(graph.blocks.len(), None);
    for (index, block) in graph.blocks.iter().enumerate() {
        let mut last_object = match block.predecessors.as_slice() {
            [predecessor] => last_objects[predecessor.index()],
            _ => None,
        };
        for node in block.body.iter().chain(&block.control) {
            let data = graph.node(*node);
            // Independent checks like a.length and a[i] may both use a itself.
            // A direct refinement can also tell us about later uses of the same value.
            if let Some(&first) = data.inputs.first() {
                let refined = graph.is_refined_to_object(first);
                if refined || last_object == Some(first) {
                    object_inputs.insert(node.index());
                }
                if refined || data.op.checks_object() {
                    last_object = Some(graph.unrefined(first));
                }
            }
            if data.op == Op::CellAddress
                && let Some(bits) = graph.constant_value(data.inputs[0])
            {
                let address = graph.cell_address_of(bits);
                if graph.embedded_cells.contains(&CellId::from_address(address)) {
                    addresses.push((*node, address));
                }
            }
            let Some(index) = data.op.refined_input() else {
                continue;
            };
            if data.repr.is_some() {
                replacements.replace(*node, data.inputs[index]);
            }
            if matches!(data.op, Op::Refine { .. }) {
                removed.insert(node.index());
            } else {
                graph.nodes[node.index()].repr = None;
            }
        }
        last_objects[index] = last_object;
    }
    for &(node, address) in &addresses {
        replacements.replace(node, graph.typed_constant(address, Repr::Pointer));
        removed.insert(node.index());
    }
    // NB: No node moves above another one anymore, so each stays below the check its input depended on. Value numbering
    //     still merges nodes, but keeps the one that dominates the others, which is below its own check.
    graph.object_inputs = object_inputs;
    replacements.apply(graph);
    remove_body_nodes(graph, &removed);
}

/// Removes the nodes in `removed` from the bodies of their blocks. The
/// set must not include phis. Nodes added after it was made are kept.
pub fn remove_body_nodes(graph: &mut Graph, removed: &ZoneBitSet) {
    if removed.is_empty() {
        return;
    }
    let is_removed = |node: &NodeId| node.index() < removed.capacity() && removed.contains(node.index());
    for block in &mut graph.blocks {
        block.body.retain(|node| !is_removed(node));
        debug_assert!(!block.phis.iter().any(is_removed));
    }
}

/// Makes the int32 operation `node` wrap around instead of checking its
/// result, which it then never exits for.
pub fn make_wrapping(graph: &mut Graph, node: NodeId) {
    let data = &mut graph.nodes[node.index()];
    let Op::Int32Binary { op } = data.op else {
        unreachable!("only int32 operations wrap");
    };
    data.op = Op::Int32WrappingBinary { op };
    data.frame_state = None;
}

/// The number of incoming edges of each block reachable from an entry.
/// An entry may have none, so only unreached blocks have no count.
fn incoming_edges<'w>(graph: &Graph, work: &'w Zone) -> &'w [Option<usize>] {
    let incoming = work.alloc_slice_fill(graph.blocks.len(), None);
    let mut pending = ZoneVec::new_in(work);
    for entry in graph.entries() {
        if incoming[entry.index()].replace(0).is_none() {
            pending.push(entry);
        }
    }
    while let Some(block) = pending.pop() {
        graph.control(block).op.for_each_successor(|successor| {
            let count = incoming[successor.index()].get_or_insert_with(|| {
                pending.push(successor);
                0
            });
            *count += 1;
        });
    }
    incoming
}

/// Drops the blocks no entry reaches, if there are any.
pub fn remove_unreachable_blocks(graph: &mut Graph, work: &Zone) {
    // Block zero is an entry. If every later block lists an earlier one as its first predecessor,
    // they're all reachable. This suffices for most graphs in the order the builder makes them.
    if graph.blocks.iter().enumerate().skip(1).all(|(index, block)| {
        block
            .predecessors
            .first()
            .is_some_and(|predecessor| predecessor.index() < index)
    }) {
        return;
    }

    let incoming = incoming_edges(graph, work);
    if incoming.iter().any(Option::is_none) {
        remove_edges_and_blocks(graph, incoming, work);
    }
}

/// Brings predecessor lists and phis in line with the control nodes after
/// passes changed them to branch to fewer blocks, then drops the blocks no
/// entry reaches anymore and the phis left with a single distinct input.
pub fn clean_up_control_flow(graph: &mut Graph, work: &Zone) {
    remove_edges_and_blocks(graph, incoming_edges(graph, work), work);
}

fn remove_edges_and_blocks(graph: &mut Graph, incoming: &[Option<usize>], work: &Zone) {
    let block_count = graph.blocks.len();
    let remaining_edges = work.alloc_slice_fill(block_count, (None, 0usize));
    let mut keep = ZoneVec::new_in(work);
    for (block, count) in incoming.iter().enumerate() {
        let Some(count) = count else {
            continue;
        };
        // Edges can only disappear. If the count hasn't changed, neither
        // the predecessors nor any of the phi inputs need filtering.
        let predecessors = &graph.blocks[block].predecessors;
        if *count == predecessors.len() {
            continue;
        }
        keep.clear();
        keep.extend(predecessors.iter().map(|predecessor| {
            if incoming[predecessor.index()].is_none() {
                return false;
            }
            // Keep the first n occurrences of a predecessor that still
            // has n edges here, along with the corresponding phi inputs.
            let (target, remaining) = &mut remaining_edges[predecessor.index()];
            if *target != Some(BlockId::from_index(block)) {
                *target = Some(BlockId::from_index(block));
                *remaining = graph
                    .successors(*predecessor)
                    .iter()
                    .filter(|to| to.index() == block)
                    .count();
            }
            if *remaining == 0 {
                return false;
            }
            *remaining -= 1;
            true
        }));
        debug_assert_eq!(keep.iter().filter(|keep| **keep).count(), *count);
        let mut index = 0;
        graph.blocks[block].predecessors.retain(|_| {
            let retained = keep[index];
            index += 1;
            retained
        });
        for phi in &graph.blocks[block].phis {
            let mut index = 0;
            graph.nodes[phi.index()].inputs.retain(|_| {
                let retained = keep[index];
                index += 1;
                retained
            });
        }
    }

    if incoming.iter().any(Option::is_none) {
        graph.retain_blocks(|block| incoming[block.index()].is_some(), work);
    }
    remove_trivial_phis(graph, work);
}

/// Makes the control node `control` jump to `target`, without inputs and
/// a frame state, which jumps never have.
pub fn make_jump(graph: &mut Graph, control: NodeId, target: BlockId) {
    let node = &mut graph.nodes[control.index()];
    node.op = Op::Jump { target };
    node.inputs.clear();
    node.frame_state = None;
}

/// Makes branches whose edges both lead to the same place, through blocks
/// that only jump on, jumps: where the target's phis get the same values
/// from both. Returns whether it changed any.
pub fn fold_branches_to_one_target(graph: &mut Graph, work: &Zone) -> bool {
    // NB: Where an edge leads, and the block it enters that from.
    // NB: Blocks that only jump on can make a loop, which leads nowhere.
    let end_of = |graph: &Graph, mut block: BlockId, mut from: BlockId| {
        for _ in 0..graph.blocks.len() {
            let data = graph.block(block);
            let Op::Jump { target } = graph.control(block).op else {
                return (block, from);
            };
            if !data.phis.is_empty() || !data.body.is_empty() || target == block {
                return (block, from);
            }
            from = block;
            block = target;
        }
        (block, from)
    };
    let mut changed = false;
    for block in 0..graph.blocks.len() {
        let block_id = BlockId::from_index(block);
        let control = graph.control_id(block_id);
        let Op::Branch { if_true, if_false, .. } = graph.node(control).op else {
            continue;
        };
        let (true_end, true_from) = end_of(graph, if_true, block_id);
        let (false_end, false_from) = end_of(graph, if_false, block_id);
        if true_end != false_end {
            continue;
        }
        let target = graph.block(true_end);
        let input_from = |from: BlockId| target.predecessors.iter().position(|block| *block == from);
        let (Some(true_index), Some(false_index)) = (input_from(true_from), input_from(false_from)) else {
            continue;
        };
        if target
            .phis
            .iter()
            .any(|phi| graph.node(*phi).inputs[true_index] != graph.node(*phi).inputs[false_index])
        {
            continue;
        }
        make_jump(graph, control, if_true);
        changed = true;
    }
    if changed {
        clean_up_control_flow(graph, work);
    }
    changed
}

/// Only speculate on a phi input if we can resume at the block and the check never exited there.
pub fn can_check_at_entry(graph: &Graph, block: BlockId, kind: ExitKind) -> bool {
    let Some(state) = graph.block(block).start_frame_state else {
        return false;
    };
    let state = graph.frame_state(state);
    !graph.exit_sites.contains(&(state.executable, state.pc, kind))
}

/// Checks a phi input on the incoming edge, before the jump to the phi's block.
pub fn check_at_end<'z>(
    graph: &mut Graph<'z>,
    predecessor: BlockId,
    value: NodeId,
    op: Op<'z>,
    repr: Repr,
    state: FrameState<'z>,
) -> NodeId {
    let check = Node {
        op,
        inputs: graph.list(&[value]),
        repr: Some(repr),
        frame_state: Some(graph.add_frame_state(state)),
    };
    let id = graph.add_node(check);
    graph.blocks[predecessor.index()].body.push(id);
    id
}

/// A frame state for exits at the end of `predecessor`, resuming at the
/// start of the bytecode block `block` with the values flowing into it from
/// there, if `block` has a start frame state (see
/// `Block::start_frame_state`).
pub fn frame_state_entering<'z>(
    graph: &Graph<'z>,
    block: BlockId,
    predecessor: BlockId,
    work: &Zone,
) -> Option<FrameState<'z>> {
    let (template, values) = values_entering(graph, block, predecessor, work)?;
    Some(frame_state_with_values(graph, template, values))
}

/// The values of a frame state, with the frame state it is made from (see `values_entering()`).
pub type EnteringValues<'w> = (FrameStateId, &'w [(u32, NodeId)]);

/// The values of the frame state of `frame_state_entering()`, in `work`, with the start frame state of `block` that it
/// is made from.
pub fn values_entering<'w>(
    graph: &Graph,
    block: BlockId,
    predecessor: BlockId,
    work: &'w Zone,
) -> Option<EnteringValues<'w>> {
    let data = graph.block(block);
    let template = data.start_frame_state?;
    let entry_index = data
        .predecessors
        .iter()
        .position(|block| *block == predecessor)
        .expect("the predecessor enters the block");
    let phis = &data.phis;
    let values = &graph.frame_state(template).values;
    // NB: Values made in the block do not exist before it.
    if values
        .iter()
        .any(|(_, value)| !phis.contains(value) && data.body.contains(value))
    {
        return None;
    }
    let values = work.alloc_slice_from_iter(values.iter().map(|(slot, value)| {
        if phis.contains(value) {
            (*slot, graph.node(*value).inputs[entry_index])
        } else {
            (*slot, *value)
        }
    }));
    Some((template, values))
}

/// The frame state `template` with `values` in place of its values.
pub fn frame_state_with_values<'z>(
    graph: &Graph<'z>,
    template: FrameStateId,
    values: &[(u32, NodeId)],
) -> FrameState<'z> {
    let template = graph.frame_state(template);
    FrameState {
        executable: template.executable,
        pc: template.pc,
        mode: template.mode,
        values: graph.list(values),
        in_frame: template.in_frame.clone(),
        parent: template.parent,
        passed_argument_count: template.passed_argument_count,
        legacy_arguments: template.legacy_arguments.clone(),
    }
}

/// Moves the cold blocks after all other blocks, keeping the order of
/// each, so that the code of every other block comes first and the cold
/// code is out of the way.
pub fn move_cold_blocks_last(graph: &mut Graph, work: &Zone) {
    if !graph.blocks.iter().any(|block| block.is_cold) {
        return;
    }
    let blocks = || (0..graph.blocks.len()).map(BlockId::from_index);
    let hot = blocks().filter(|block| !graph.block(*block).is_cold);
    let cold = blocks().filter(|block| graph.block(*block).is_cold);
    let order = ZoneVec::from_iter_in(hot.chain(cold), work);
    graph.reorder_blocks(&order, work);
}

/// Replaces phis whose inputs are all one value (or the phi itself) by
/// that value, until none is left.
pub fn remove_trivial_phis(graph: &mut Graph, work: &Zone) {
    // NB: Nothing adds nodes here.
    let mut replacements = Replacements::new(graph, work);
    let mut removed = ZoneBitSet::new_in(graph.nodes.len(), work);
    loop {
        removed.clear();
        for block in &graph.blocks {
            for phi in &block.phis {
                let mut distinct = graph.nodes[phi.index()]
                    .inputs
                    .iter()
                    .map(|input| replacements.resolve(*input))
                    .filter(|input| input != phi);
                let Some(first) = distinct.next() else {
                    continue;
                };
                if distinct.all(|input| input == first) {
                    replacements.replace(*phi, first);
                    removed.insert(phi.index());
                }
            }
        }
        if replacements.is_empty() {
            return;
        }
        replacements.apply(graph);
        for block in &mut graph.blocks {
            block.phis.retain(|node| !removed.contains(node.index()));
        }
    }
}

/// Drops the frame states no node uses anymore (directly or as the parent
/// of one it uses) and renumbers the others in their order.
pub fn remove_unused_frame_states(graph: &mut Graph, used: &[bool], work: &Zone) {
    // NB: No pass exits to the start of blocks anymore.
    for block in &mut graph.blocks {
        block.start_frame_state = None;
    }
    let count = graph.frame_states.len();
    debug_assert_eq!(used.len(), count);
    if used.iter().all(|used| *used) {
        return;
    }
    let mut new_index = ZoneVec::from_elem_in(None, count, work);
    let mut next = 0;
    for (index, used) in used.iter().enumerate() {
        if *used {
            new_index[index] = Some(FrameStateId(next));
            next += 1;
        }
    }
    let remap = |id: FrameStateId| new_index[id.index()].expect("used frame states only refer to used ones");
    let mut index = 0;
    graph.frame_states.retain_mut(|frame_state| {
        let used = used[index];
        index += 1;
        if used {
            frame_state.parent = frame_state.parent.map(remap);
        }
        used
    });
    for block in &graph.blocks {
        for node in block.nodes() {
            let node = &mut graph.nodes[node.index()];
            node.frame_state = node.frame_state.map(remap);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::Repr;

    #[test]
    fn removing_a_trivial_phi_can_make_another_one_trivial() {
        let mut graph = Graph::default();
        graph.add_block(crate::ir::Block::default());
        let a = graph.add(Op::Constant(1), &[], Some(Repr::Int32));
        let b = graph.add(Op::Constant(2), &[], Some(Repr::Int32));
        let first = graph.add(Op::Phi, &[a, a], Some(Repr::Int32));
        let second = graph.add(Op::Phi, &[a, first], Some(Repr::Int32));
        let third = graph.add(Op::Phi, &[b, second], Some(Repr::Int32));
        let boxed = graph.add(Op::BoxInt32, &[second], Some(Repr::Tagged));
        // Visit the phis in reverse so we must come back to `second` after replacing `first`.
        graph.blocks[0].phis.assign(&[third, second, first]);
        graph.blocks[0].body.push(boxed);

        remove_trivial_phis(&mut graph, crate::test_zone());

        assert_eq!(graph.blocks[0].phis, [third]);
        assert_eq!(graph.node(third).inputs, [b, a]);
        assert_eq!(graph.blocks[0].body, [boxed]);
        assert_eq!(graph.node(boxed).inputs, [a]);
    }

    #[test]
    fn replacements_allocate_lazily_and_follow_updated_chains() {
        let mut graph = Graph::default();
        for _ in 0..4 {
            graph.add(Op::Constant(0), &[], Some(Repr::Tagged));
        }
        let mut replacements = Replacements::new(&graph, crate::test_zone());
        assert_eq!(replacements.map.capacity(), 0);
        assert!(replacements.is_empty());
        assert_eq!(replacements.resolve(NodeId(0)), NodeId(0));
        replacements.replace(NodeId(0), NodeId(1));
        replacements.replace(NodeId(1), NodeId(2));
        assert_eq!(replacements.resolve(NodeId(0)), NodeId(2));
        replacements.replace(NodeId(1), NodeId(3));
        assert_eq!(replacements.resolve(NodeId(0)), NodeId(3));
        let added = graph.add(Op::Constant(0), &[], Some(Repr::Tagged));
        replacements.replace(added, NodeId(0));
        assert_eq!(replacements.resolve(added), NodeId(3));
        assert!(!replacements.is_empty());

        // Both the last replacement and a value that does not change can be
        // new to the table when we apply it.
        let last = graph.add(Op::Constant(1), &[], Some(Repr::Tagged));
        let unchanged = graph.add(Op::Constant(2), &[], Some(Repr::Tagged));
        replacements.replace(NodeId(3), last);
        let phi = graph.add(Op::Phi, &[added, NodeId(1), unchanged], Some(Repr::Tagged));
        let frame = graph.add_frame_state(FrameState {
            executable: 0,
            pc: 0,
            mode: crate::code::ResumeMode::ResumeAt,
            values: ZoneVec::from_slice_in(&[(0, NodeId(0)), (1, unchanged)], crate::test_zone()),
            in_frame: ZoneVec::new_in(crate::test_zone()),
            parent: None,
            passed_argument_count: None,
            legacy_arguments: 0..0,
        });
        replacements.apply(&mut graph);
        assert_eq!(graph.node(phi).inputs, [last, last, unchanged]);
        assert_eq!(graph.frame_state(frame).values, [(0, last), (1, unchanged)]);
        assert!(replacements.is_empty());
    }
}
