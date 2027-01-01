/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Liveness of SSA values, the pre-pass of the register allocator.
//!
//! Constants are never live: they are rematerialized at every use. A value
//! used by a frame state is live at the node carrying it; for calls, frame
//! state uses happen after the call returns.

use ak::Zone;
use ak::ZoneVec;

use super::RegisterClass;
use super::Size;
use super::check_items;
use crate::CompileFailure;
use crate::codegen::lowering_info::Clobbers as LoweringClobbers;
use crate::codegen::lowering_info::InputConstraint;
use crate::codegen::lowering_info::lowering_info;
use crate::ir::BlockId;
use crate::ir::FrameStateId;
use crate::ir::Graph;
use crate::ir::NodeId;
use crate::ir::Op;
use crate::tables::Lists;
use crate::tables::Run;

/// A value that nobody uses.
const DEAD_OUTPUT: u8 = 1 << 0;
/// A value that must have a stack slot that holds it from its definition on.
const NEEDS_SPILL: u8 = 1 << 1;
/// Two bits, one per input the output may overwrite (see `InPlace`).
const REUSE_INPUT: u8 = 1 << 2;

/// In place of the frame state uses of a frame state: they are not listed yet.
const NOT_LISTED: Run = Run::NOT_WRITTEN;

/// The liveness of the values of a graph, in tables in the work zone of a compile.
///
/// No table here is a set that grows. A graph in SSA form makes that possible: a value is live into exactly the blocks
/// that a walk up from its uses passes before it reaches the block of its definition, so one walk for each value
/// gives all the blocks at one time. The values are walked in the order of their indices, so the list of the values
/// that are live into a block is sorted as it is written.
pub(super) struct ValueLiveness<'w> {
    /// The predecessor each merge takes its register state from, if any.
    pub state_predecessors: ZoneVec<'w, Option<BlockId>>,
    /// The values live into each block, sorted.
    pub live_in: Lists<'w, NodeId>,
    /// For each node, the values whose last use (on this path) it is, as a part of `dying`.
    deaths: ZoneVec<'w, Run>,
    dying: ZoneVec<'w, NodeId>,
    /// For each value, `DEAD_OUTPUT`, `NEEDS_SPILL` and the `REUSE_INPUT` bits.
    flags: ZoneVec<'w, u8>,
    /// The position of each node in linear order.
    pub positions: ZoneVec<'w, u32>,
    /// For each block, the most registers of each class (indexed by `RegisterClass`) that a node of it needs with every
    /// value live there in one.
    pub pressure: ZoneVec<'w, [u32; 2]>,
    /// For each value, the positions of the nodes that use it in a register, in order. A phi input is used
    /// at the control node of its predecessor, where the moves into the phis are.
    uses: Lists<'w, u32>,
    // NB: Only fill() reads what is below.
    /// The block of each node.
    blocks: ZoneVec<'w, u32>,
    /// The uses of values as inputs, as the value in the high half and the position in the low half.
    use_pairs: ZoneVec<'w, u64>,
    /// Where the walks up start: the value in the high half and the block in the low half.
    seeds: ZoneVec<'w, u64>,
    /// For each block, the value (plus one) that was last found live into it.
    marks: ZoneVec<'w, u32>,
    /// The blocks a walk up has still to pass.
    pending: ZoneVec<'w, u32>,
    /// What the walks found: the block in the high half and the value in the low half, in the order of the values.
    in_pairs: ZoneVec<'w, u64>,
    /// For each frame state, the allocated values that a node uses through it, as a part of `frame_uses`.
    frame_runs: ZoneVec<'w, Run>,
    frame_uses: ZoneVec<'w, NodeId>,
    /// For each value, the block (plus one) whose backwards walk has it live at the place it is at.
    live: ZoneVec<'w, u32>,
    /// The clobber counts where the backwards walk first found each live value.
    live_since: ZoneVec<'w, u32>,
}

/// Whether a node is a value the register allocator tracks.
pub(super) fn is_allocated_value(graph: &Graph, node: NodeId) -> bool {
    let node = graph.node(node);
    node.repr.is_some() && !matches!(node.op, Op::Constant(_) | Op::VirtualObject { .. })
}

/// For a merge or a loop header: the predecessor whose register state the
/// block starts with, the first one in linear order, which comes before it.
/// Every other predecessor (another one before it, a cold one or a back
/// edge after it) jumps to it, and moves its values to match that state at
/// its end. `None` for blocks with one predecessor, and for merges that
/// start with every value in its stack slot.
pub(super) fn state_predecessor(graph: &Graph, block: BlockId) -> Option<BlockId> {
    let data = graph.block(block);
    if data.predecessors.len() < 2 {
        return None;
    }
    let first = *data.predecessors.iter().min()?;
    if first >= block {
        return None;
    }
    let others_conform = data
        .predecessors
        .iter()
        .filter(|predecessor| **predecessor != first)
        .all(|predecessor| matches!(graph.control(*predecessor).op, Op::Jump { .. }));
    others_conform.then_some(first)
}

/// The input of each phi of `successor` that flows in from `block`.
pub(super) fn phi_inputs_from<'g>(
    graph: &'g Graph<'g>,
    block: BlockId,
    successor: BlockId,
) -> impl Iterator<Item = (NodeId, NodeId)> + 'g {
    let successor_block = graph.block(successor);
    let index = if successor_block.phis.is_empty() {
        0
    } else {
        successor_block
            .predecessors
            .iter()
            .position(|predecessor| *predecessor == block)
            .expect("successors list their predecessors")
    };
    successor_block
        .phis
        .iter()
        .map(move |phi| (*phi, graph.node(*phi).inputs[index]))
}

fn pair(high: u32, low: u32) -> u64 {
    u64::from(high) << 32 | u64::from(low)
}

fn high(pair: u64) -> u32 {
    (pair >> 32) as u32
}

fn low(pair: u64) -> u32 {
    pair as u32
}

impl<'w> ValueLiveness<'w> {
    /// The liveness of the values of `graph`, which has `size`. A compile fails if the lists of the liveness grow
    /// past their limit (see `check_items()`).
    pub fn compute(graph: &Graph, size: &Size, work: &'w Zone) -> Result<Self, CompileFailure> {
        let mut liveness = Self {
            state_predecessors: ZoneVec::with_capacity_in(size.blocks, work),
            live_in: Lists::new_in(work),
            deaths: ZoneVec::from_elem_in(Run::default(), size.nodes, work),
            // NB: Most values die once for each use.
            dying: ZoneVec::with_capacity_in(size.inputs, work),
            flags: ZoneVec::from_elem_in(0, size.nodes, work),
            positions: ZoneVec::from_elem_in(0, size.nodes, work),
            pressure: ZoneVec::with_capacity_in(size.blocks, work),
            uses: Lists::with_capacity_in(size.nodes, size.inputs, work),
            blocks: ZoneVec::from_elem_in(0, size.nodes, work),
            use_pairs: ZoneVec::with_capacity_in(size.inputs, work),
            seeds: ZoneVec::with_capacity_in(size.inputs, work),
            marks: ZoneVec::from_elem_in(0, size.blocks, work),
            pending: ZoneVec::with_capacity_in(size.blocks, work),
            in_pairs: ZoneVec::new_in(work),
            frame_runs: ZoneVec::from_elem_in(NOT_LISTED, size.frame_states, work),
            frame_uses: ZoneVec::new_in(work),
            live: ZoneVec::from_elem_in(0, size.nodes, work),
            live_since: ZoneVec::from_elem_in(0, size.nodes, work),
        };
        liveness.fill(graph, work)?;
        Ok(liveness)
    }

    #[inline]
    pub fn is_live_in(&self, block: BlockId, value: NodeId) -> bool {
        self.live_in.get(block.index()).binary_search(&value).is_ok()
    }

    /// The values whose last use (on this path) `node` is.
    pub fn dies_at(&self, node: NodeId) -> &[NodeId] {
        &self.dying[self.deaths[node.index()].range()]
    }

    /// Whether the output of `node` may take the register of input `index`.
    pub fn can_overwrite_input(&self, node: NodeId, index: usize) -> bool {
        self.flags[node.index()] & (REUSE_INPUT << index) != 0
    }

    /// Whether nobody uses `value`.
    pub fn is_dead_output(&self, value: NodeId) -> bool {
        self.flags[value.index()] & DEAD_OUTPUT != 0
    }

    /// Whether `value` must have a stack slot that holds it from its definition on: a value that is live across a
    /// call, or live into a loop header (or a merge without a state predecessor).
    pub fn needs_spill(&self, value: NodeId) -> bool {
        self.flags[value.index()] & NEEDS_SPILL != 0
    }

    /// The positions of the nodes that use `value` in a register, in order.
    pub fn use_positions(&self, value: NodeId) -> &[u32] {
        self.uses.get(value.index())
    }

    /// Lists the allocated values of the frame state `frame`, if they are not listed yet.
    fn list_frame_uses(&mut self, graph: &Graph, frame: FrameStateId, work: &Zone) -> Result<(), CompileFailure> {
        if self.frame_runs[frame.index()] != NOT_LISTED {
            return Ok(());
        }
        let start = self.frame_uses.len();
        for (_, value) in graph.frame_state_values(frame, work) {
            if is_allocated_value(graph, value) {
                self.frame_uses.push(value);
            }
        }
        self.frame_runs[frame.index()] = Run::new(start, self.frame_uses.len());
        // NB: How many values the frame states of a graph have in all is known only when they are listed.
        check_items(self.frame_uses.len())
    }

    /// Start a walk up from a use in this block unless it also defines the value.
    fn add_seed(&mut self, value: NodeId, block: usize) -> Result<(), CompileFailure> {
        if self.blocks[value.index()] as usize == block {
            return Ok(());
        }
        // A use as a phi input on the outgoing edge starts the same walk as a use in the block.
        let seed = block as u32;
        if self.live[value.index()] == seed + 1 {
            return Ok(());
        }
        self.live[value.index()] = seed + 1;
        // NB: The frame states of the nodes give a block seeds that its inputs do not tell, so the seeds of one
        //     block alone can be past the limit.
        check_items(self.seeds.len() + 1)?;
        self.seeds.push(pair(value.0, seed));
        Ok(())
    }

    /// Returns whether to visit the predecessors of this block.
    fn mark_live_in(&mut self, block: u32, value: u32, definition: u32) -> bool {
        let mark = &mut self.marks[block as usize];
        if block == definition || *mark == value + 1 {
            return false;
        }
        *mark = value + 1;
        self.live_in.count(block as usize);
        self.in_pairs.push(pair(block, value));
        true
    }

    /// Fills the tables, which `compute()` made for `graph`.
    fn fill(&mut self, graph: &Graph, work: &Zone) -> Result<(), CompileFailure> {
        let block_count = graph.blocks.len();

        let mut position = 0;
        for (index, block) in graph.blocks.iter().enumerate() {
            for node in block.nodes() {
                self.positions[node.index()] = position;
                self.blocks[node.index()] = index as u32;
                position += 1;
            }
        }

        // Each value is live into the blocks that use it, except for the one that defines it.
        for (index, block) in graph.blocks.iter().enumerate() {
            for node_id in block.body.iter().chain(&block.control) {
                let node = graph.node(*node_id);
                for input in &node.inputs {
                    if is_allocated_value(graph, *input) {
                        self.add_seed(*input, index)?;
                    }
                }
                if let Some(frame) = node.frame_state {
                    self.list_frame_uses(graph, frame, work)?;
                    for use_index in self.frame_runs[frame.index()].range() {
                        self.add_seed(self.frame_uses[use_index], index)?;
                    }
                }
            }
            let block_id = BlockId::from_index(index);
            // The predecessor of a block with phis has only one outgoing edge (see verify_edges()).
            if let [successor] = *graph.successors(block_id) {
                for (_, input) in phi_inputs_from(graph, block_id, successor) {
                    if is_allocated_value(graph, input) {
                        self.add_seed(input, index)?;
                    }
                }
            }
        }

        self.live.fill(0);

        // Walk up from the uses of each value, as far as the block of its definition.
        self.live_in.begin_counts(block_count);
        self.seeds.sort_unstable();
        let mut index = 0;
        while index < self.seeds.len() {
            let value = high(self.seeds[index]);
            let definition = self.blocks[value as usize];
            self.pending.clear();
            while index < self.seeds.len() && high(self.seeds[index]) == value {
                let block = low(self.seeds[index]);
                index += 1;
                if self.mark_live_in(block, value, definition) {
                    self.pending.push(block);
                }
            }
            while let Some(mut block) = self.pending.pop() {
                // Walk straight to the last predecessor. Most blocks have only one, so there's
                // usually no need to push anything onto the worklist.
                while let Some((last, others)) = graph.blocks[block as usize].predecessors.split_last() {
                    for predecessor in others {
                        if self.mark_live_in(predecessor.0, value, definition) {
                            self.pending.push(predecessor.0);
                        }
                    }
                    block = last.0;
                    if !self.mark_live_in(block, value, definition) {
                        break;
                    }
                }
            }
            // NB: How many blocks a value is live into is known only when its walk is done.
            check_items(self.in_pairs.len())?;
        }
        // NB: The pairs are in the order of the values, so the list of each block comes out sorted.
        self.live_in.end_counts(NodeId(0));
        for &pair in &self.in_pairs {
            self.live_in.fill(high(pair) as usize, NodeId(low(pair)));
        }
        self.live_in.end_fill();

        // Collect the register uses here, where we already look up each node's input constraints.
        self.uses.begin_counts(graph.nodes.len());

        // OPTIMIZATION: Rather than marking every value live across each call there, which takes time quadratic in
        //               the size of code that keeps many values live past many of them (like a large array literal
        //               of arrays), the walk counts the calls, notes the count where each value becomes live, and
        //               compares it where the value is defined or the block starts.
        for (index, block) in graph.blocks.iter().enumerate() {
            let first_use = self.use_pairs.len();
            let mut note_register_use = |value: NodeId, user: NodeId| {
                self.uses.count(value.index());
                self.use_pairs.push(pair(value.0, self.positions[user.index()]));
            };
            let mut calls = 0u32;
            // How many values of each class are live where the walk is.
            let mut live_counts = [0u32; 2];
            let mut pressure = [0u32; 2];
            let class_of = |value: NodeId| RegisterClass::of(graph.node(value).repr) as usize;
            let block_id = BlockId::from_index(index);
            let check_spill = |flags: &mut [u8], since: u32, calls: u32, value: usize| {
                if calls != since {
                    flags[value] |= NEEDS_SPILL;
                }
            };
            // Walk the block backwards from the values live at its end. A mark means
            // the value is live from its definition to the use we saw first. In SSA
            // we can't see another use once we walk past its definition.
            let mark = index as u32 + 1;
            // A value is live out of this block if it is live into a successor or is used by a phi
            // on the edge to that successor.
            // Marking the same value again is harmless, so we don't need to form the union.
            let mut mark_live_out = |live: &mut [u32], live_since: &mut [u32], value: NodeId| {
                live_counts[class_of(value)] += u32::from(live[value.index()] != mark);
                live[value.index()] = mark;
                live_since[value.index()] = calls;
            };
            for &successor in graph.successors(block_id).iter() {
                for &value in self.live_in.get(successor.index()) {
                    mark_live_out(&mut self.live, &mut self.live_since, value);
                }
                for (_, input) in phi_inputs_from(graph, block_id, successor) {
                    if is_allocated_value(graph, input) {
                        mark_live_out(&mut self.live, &mut self.live_since, input);
                        note_register_use(input, graph.control_id(block_id));
                    }
                }
            }
            for node_id in block.body.iter().chain(&block.control).rev() {
                let node = graph.node(*node_id);
                let output_was_live = self.live[node_id.index()] == mark;
                if output_was_live {
                    live_counts[class_of(*node_id)] -= 1;
                    check_spill(
                        &mut self.flags,
                        self.live_since[node_id.index()],
                        calls,
                        node_id.index(),
                    );
                } else if is_allocated_value(graph, *node_id) {
                    self.flags[node_id.index()] |= DEAD_OUTPUT;
                }
                let info = lowering_info(node);
                let is_call = info.clobbers == LoweringClobbers::CallerSaved;
                calls += u32::from(is_call);

                // A use makes the value live immediately, so another use at this node (including
                // in its frame state) cannot record a second death. A frame state can use the
                // output itself. In that case its last use may already be later in this block.
                let deaths = self.dying.len();
                self.live[node_id.index()] = 0;
                let mut use_value = |value: NodeId| {
                    if self.live[value.index()] == mark {
                        return false;
                    }
                    self.live[value.index()] = mark;
                    live_counts[class_of(value)] += u32::from(value != *node_id);
                    if value != *node_id || !output_was_live {
                        self.dying.push(value);
                        self.live_since[value.index()] = calls;
                    }
                    true
                };
                // Mark the frame first. An input that becomes live afterwards is needed neither by an exit
                // nor after the node, so the node can write its result over it.
                if let Some(frame) = node.frame_state {
                    for &value in &self.frame_uses[self.frame_runs[frame.index()].range()] {
                        if value != *node_id && is_call {
                            self.flags[value.index()] |= NEEDS_SPILL;
                        }
                        use_value(value);
                    }
                }
                let mut reusable = 0;
                for (index, &input) in node.inputs.iter().enumerate() {
                    if !is_allocated_value(graph, input) {
                        continue;
                    }
                    // A use that can read the value in place keeps it live. Only a use that requires a register
                    // should influence when the allocator expects to reload the value.
                    if index < info.inputs.len() && info.inputs.get(index) != InputConstraint::Anywhere {
                        note_register_use(input, *node_id);
                    }
                    let dies_here = use_value(input);
                    if dies_here && index < info.in_place.input_count() {
                        reusable |= REUSE_INPUT << index;
                    }
                }
                self.deaths[node_id.index()] = Run::new(deaths, self.dying.len());
                let mut needed = live_counts;
                needed[RegisterClass::General as usize] += u32::from(info.temps);
                // Constants take a register where the node needs them in one.
                for index in 0..info.inputs.len() {
                    let input = node.inputs[index];
                    if matches!(graph.node(input).op, Op::Constant(_))
                        && matches!(
                            info.inputs.get(index),
                            InputConstraint::Register | InputConstraint::Fixed(_)
                        )
                        && !node.inputs[..index].contains(&input)
                    {
                        needed[class_of(input)] += 1;
                    }
                }
                // The output takes one too, unless it is computed in that of an input that dies.
                if reusable != 0 {
                    self.flags[node_id.index()] |= reusable;
                } else if is_allocated_value(graph, *node_id) {
                    needed[class_of(*node_id)] += 1;
                }
                for (most, needed) in pressure.iter_mut().zip(needed) {
                    *most = (*most).max(needed);
                }
            }
            // The walk saw this block's uses last to first. Keep each value's positions in linear order.
            self.use_pairs[first_use..].reverse();
            self.pressure.push(pressure);
            for phi in &block.phis {
                if self.live[phi.index()] != mark {
                    self.flags[phi.index()] |= DEAD_OUTPUT;
                }
            }
            if calls != 0 {
                // The values live at the start of the block are its live-ins and the phis
                // that have a use in this block or are live out of it.
                for value in self.live_in.get(index).iter().chain(&block.phis) {
                    if self.live[value.index()] == mark {
                        check_spill(&mut self.flags, self.live_since[value.index()], calls, value.index());
                    }
                }
            }
            // NB: Most merges start with the register state of one of their
            //     predecessors (see `state_predecessor()`).
            let predecessors = &block.predecessors;
            let predecessor = state_predecessor(graph, block_id);
            self.state_predecessors.push(predecessor);
            if (predecessors.len() > 1 || predecessors.first().is_some_and(|predecessor| *predecessor >= block_id))
                && predecessor.is_none()
            {
                for value in self.live_in.get(index) {
                    self.flags[value.index()] |= NEEDS_SPILL;
                }
            }
            // NB: The frame states of the nodes give a block deaths that its inputs do not tell.
            check_items(self.dying.len())?;
        }
        self.uses.end_counts(0);
        for &entry in &self.use_pairs {
            self.uses.fill(high(entry) as usize, low(entry));
        }
        self.uses.end_fill();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code::{Repr, ResumeMode};
    use crate::ir::{Block, FrameState};

    #[test]
    fn shared_frames_and_duplicate_uses_have_one_last_use_per_value() {
        let mut graph = Graph::default();
        graph.add_block(Block::default());
        let value = graph.add(Op::LoadSlot { slot: 0 }, &[], Some(Repr::Tagged));
        graph.blocks[0].body.push(value);
        let frame = graph.add_frame_state(FrameState {
            executable: 0,
            pc: 0,
            mode: ResumeMode::ResumeAt,
            values: ak::ZoneVec::from_slice_in(&[(0, value), (1, value)], crate::test_zone()),
            in_frame: ak::ZoneVec::new_in(crate::test_zone()),
            parent: None,
            passed_argument_count: None,
            legacy_arguments: 0..0,
        });
        let mut checks = Vec::new();
        for _ in 0..2 {
            let check = graph.add(Op::CheckObject, &[value], Some(Repr::Tagged));
            graph.nodes[check.index()].frame_state = Some(frame);
            graph.blocks[0].body.push(check);
            checks.push(check);
        }
        let constant = graph.add(Op::Constant(0), &[], Some(Repr::Tagged));
        let returned = graph.add(Op::Return, &[constant], None);
        graph.blocks[0].control = Some(returned);
        let size = Size::of(&graph).unwrap();
        let liveness = ValueLiveness::compute(&graph, &size, crate::test_zone()).unwrap();
        assert!(liveness.dies_at(checks[0]).is_empty());
        assert_eq!(liveness.dies_at(checks[1]), [value]);
        assert!(!liveness.is_dead_output(value));
        assert!(liveness.live_in.get(0).is_empty());
    }

    #[test]
    fn frame_state_referencing_the_output_preserves_its_later_last_use() {
        let mut graph = Graph::default();
        graph.add_block(Block::default());
        let value = graph.add(Op::LoadSlot { slot: 0 }, &[], Some(Repr::Tagged));
        graph.blocks[0].body.push(value);
        let frame = graph.add_frame_state(FrameState {
            executable: 0,
            pc: 0,
            mode: ResumeMode::ResumeAfter { dst: 0 },
            values: ak::ZoneVec::from_slice_in(&[(0, value)], crate::test_zone()),
            in_frame: ak::ZoneVec::new_in(crate::test_zone()),
            parent: None,
            passed_argument_count: None,
            legacy_arguments: 0..0,
        });
        graph.nodes[value.index()].frame_state = Some(frame);
        let returned = graph.add(Op::Return, &[value], None);
        graph.blocks[0].control = Some(returned);

        let size = Size::of(&graph).unwrap();
        let liveness = ValueLiveness::compute(&graph, &size, crate::test_zone()).unwrap();
        assert!(liveness.dies_at(value).is_empty());
        assert_eq!(liveness.dies_at(returned), [value]);
    }

    #[test]
    fn a_phi_live_out_across_a_call_needs_a_spill() {
        let mut graph = Graph::default();
        for predecessors in [vec![], vec![BlockId(0)], vec![BlockId(1)]] {
            graph.add_block(Block {
                predecessors: graph.list(&predecessors),
                ..Block::default()
            });
        }
        let input = graph.add(Op::LoadSlot { slot: 0 }, &[], Some(Repr::Tagged));
        graph.blocks[0].body.push(input);
        graph.blocks[0].control = Some(graph.add(Op::Jump { target: BlockId(1) }, &[], None));
        let phi = graph.add(Op::Phi, &[input], Some(Repr::Tagged));
        graph.blocks[1].phis.push(phi);
        let call = graph.add(
            Op::Generic {
                opcode: crate::bytecode::OpCode::Call,
                executable: 0,
                pc: 0,
                call: None,
            },
            &[],
            None,
        );
        graph.blocks[1].body.push(call);
        graph.blocks[1].control = Some(graph.add(Op::Jump { target: BlockId(2) }, &[], None));
        graph.blocks[2].control = Some(graph.add(Op::Return, &[phi], None));
        let size = Size::of(&graph).unwrap();
        let liveness = ValueLiveness::compute(&graph, &size, crate::test_zone()).unwrap();
        assert!(liveness.is_live_in(BlockId(2), phi));
        assert!(liveness.needs_spill(phi));
        assert!(!liveness.needs_spill(input));
    }

    #[test]
    fn an_input_read_in_place_keeps_a_value_live_without_needing_a_register() {
        let mut graph = Graph::default();
        let entry = graph.add_block(Block::default());
        let target = graph.add_block(Block::default());
        let guarded = graph.add(Op::LoadSlot { slot: 0 }, &[], Some(Repr::Tagged));
        let object = graph.add(Op::LoadSlot { slot: 1 }, &[], Some(Repr::Tagged));
        graph.blocks[entry.index()].body.extend_from_slice(&[guarded, object]);
        graph.blocks[entry.index()].control = Some(graph.add(Op::Jump { target }, &[], None));

        let check = graph.add(Op::CheckNoAlias, &[guarded, object], None);
        let returned = graph.add(Op::Return, &[object], None);
        graph.blocks[target.index()].predecessors.push(entry);
        graph.blocks[target.index()].body.push(check);
        graph.blocks[target.index()].control = Some(returned);

        let size = Size::of(&graph).unwrap();
        let liveness = ValueLiveness::compute(&graph, &size, crate::test_zone()).unwrap();
        assert!(liveness.is_live_in(target, guarded));
        assert_eq!(liveness.dies_at(check), [guarded]);
        assert!(liveness.use_positions(guarded).is_empty());
        assert_eq!(
            liveness.use_positions(object),
            [liveness.positions[check.index()], liveness.positions[returned.index()]]
        );
    }

    #[test]
    fn a_use_on_a_phi_edge_keeps_the_input_live_to_the_end_of_the_block() {
        let mut graph = Graph::default();
        let entry = graph.add_block(Block::default());
        let target = graph.add_block(Block::default());
        let value = graph.add(Op::LoadSlot { slot: 0 }, &[], Some(Repr::Tagged));
        let check = graph.add(Op::CheckObject, &[value], Some(Repr::Tagged));
        let jump = graph.add(Op::Jump { target }, &[], None);
        graph.blocks[entry.index()].body.extend_from_slice(&[value, check]);
        graph.blocks[entry.index()].control = Some(jump);

        let phi = graph.add(Op::Phi, &[value], Some(Repr::Tagged));
        let unused = graph.add(Op::Phi, &[check], Some(Repr::Tagged));
        let returned = graph.add(Op::Return, &[phi], None);
        graph.blocks[target.index()].predecessors.push(entry);
        graph.blocks[target.index()].phis.extend_from_slice(&[phi, unused]);
        graph.blocks[target.index()].control = Some(returned);

        let size = Size::of(&graph).unwrap();
        let liveness = ValueLiveness::compute(&graph, &size, crate::test_zone()).unwrap();
        assert!(liveness.live_in.get(target.index()).is_empty());
        assert!(liveness.dies_at(check).is_empty());
        assert!(!liveness.is_dead_output(check));
        assert_eq!(liveness.dies_at(returned), [phi]);
        assert!(!liveness.is_dead_output(phi));
        assert!(liveness.is_dead_output(unused));
    }

    #[test]
    fn many_blocks_with_short_live_ranges() {
        let mut graph = Graph::default();
        let block_count = 8192;
        let mut values = Vec::new();
        for index in 0..block_count {
            let mut block = Block::default();
            let value = if index == 0 {
                graph.add(Op::LoadSlot { slot: 0 }, &[], Some(Repr::Tagged))
            } else {
                block.predecessors.push(BlockId::from_index(index - 1));
                graph.add(Op::CheckObject, &[values[index - 1]], Some(Repr::Tagged))
            };
            values.push(value);
            block.body.push(value);
            block.control = Some(if index + 1 == block_count {
                graph.add(Op::Return, &[value], None)
            } else {
                graph.add(
                    Op::Jump {
                        target: BlockId::from_index(index + 1),
                    },
                    &[],
                    None,
                )
            });
            graph.add_block(block);
        }
        let size = Size::of(&graph).unwrap();
        // NB: The second time, the zone holds what the first time left in it.
        for _ in 0..2 {
            let liveness = ValueLiveness::compute(&graph, &size, crate::test_zone()).unwrap();
            assert!(liveness.live_in.get(0).is_empty());
            for index in 1..block_count {
                assert_eq!(liveness.live_in.get(index), [values[index - 1]]);
                assert!(liveness.is_live_in(BlockId::from_index(index), values[index - 1]));
                assert_eq!(liveness.dies_at(values[index]), [values[index - 1]]);
                assert!(!liveness.is_dead_output(values[index - 1]));
            }
            assert_eq!(
                liveness.dies_at(graph.blocks[block_count - 1].control.unwrap()),
                [values[block_count - 1]]
            );
        }
    }
}
