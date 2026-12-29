/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The dominator tree of a graph's blocks.
//!
//! The entries (block 0 and the on-stack replacement entries) have no
//! immediate dominator, and neither has a block reached from several
//! entries.

use ak::Zone;
use ak::ZoneVec;

use crate::ir::BlockId;
use crate::ir::Graph;
use ak::ZoneBitSet;
use core::cell::OnceCell;

/// A block's children in reverse block order, as GVN pushes them onto its stack.
#[derive(Clone, Copy)]
struct Links {
    last_child: BlockId,
    previous_sibling: BlockId,
}

// MAX_BLOCKS leaves this value unused. Keep both links in eight bytes per block.
const NO_BLOCK: BlockId = BlockId(u32::MAX);

impl Links {
    const EMPTY: Self = Self {
        last_child: NO_BLOCK,
        previous_sibling: NO_BLOCK,
    };

    fn children(links: &[Self], parent: usize) -> impl Iterator<Item = BlockId> + '_ {
        let linked = |block| (block != NO_BLOCK).then_some(block);
        core::iter::successors(linked(links[parent].last_child), move |child| {
            linked(links[child.index()].previous_sibling)
        })
    }
}

/// A natural loop and the back edges to its header.
pub(super) struct Loop<'w> {
    pub header: BlockId,
    pub blocks: ZoneBitSet<'w>,
    pub back_edge_sources: ZoneVec<'w, BlockId>,
}

/// The dominator tree of a graph, in lists of a work zone. `compute()` makes them anew for the graph as it is then,
/// in the memory they have where it is enough.
pub struct Dominators<'w> {
    /// The immediate dominator of each block, if it has one.
    idom: ZoneVec<'w, Option<BlockId>>,
    /// Whether each block is reachable from an entry.
    reachable: ZoneVec<'w, bool>,
    /// When a depth first walk of the dominator tree enters and leaves each reachable block. A block dominates those
    /// it enters and leaves while it is entered.
    tree_intervals: ZoneVec<'w, (u32, u32)>,
    /// One entry per block and one for the virtual root.
    links: ZoneVec<'w, Links>,
    /// The targets of edges that go backwards in block order. For the iterative algorithm,
    /// the reachable blocks in reverse postorder, then just those with several predecessors.
    order: ZoneVec<'w, BlockId>,
    /// The rank of each block in reverse postorder, or zero until we first visit it.
    ranks: ZoneVec<'w, u32>,
    /// The blocks that a walk still has to enter or leave, and whether it is to leave them.
    pending: ZoneVec<'w, (BlockId, bool)>,
    loops: OnceCell<ZoneVec<'w, Loop<'w>>>,
}

impl<'w> Dominators<'w> {
    /// The most blocks a graph has whose dominators a compile computes. A compile whose graph has more fails (see
    /// `passes::optimize()`).
    pub const MAX_BLOCKS: usize = 1 << 24;

    /// Lists for the dominators of a graph, which take no memory before `compute()` uses them.
    pub fn new_in(work: &'w Zone) -> Self {
        Self {
            idom: ZoneVec::new_in(work),
            reachable: ZoneVec::new_in(work),
            tree_intervals: ZoneVec::new_in(work),
            links: ZoneVec::new_in(work),
            order: ZoneVec::new_in(work),
            ranks: ZoneVec::new_in(work),
            pending: ZoneVec::new_in(work),
            loops: OnceCell::new(),
        }
    }

    /// Compute the tree the first time a pass asks for it. Passes sharing
    /// the tree must call `compute()` again if they change the CFG.
    pub(super) fn ensure_tree(&mut self, graph: &Graph) {
        if self.links.is_empty() {
            self.compute_tree(graph);
        }
        debug_assert_eq!(self.links.len(), graph.blocks.len() + 1);
    }

    /// The first pass may only need the tree for a walk. Number the tree
    /// when a later pass needs to ask dominance questions.
    pub(super) fn ensure_numbered(&mut self, graph: &Graph) {
        self.ensure_tree(graph);
        if self.tree_intervals.is_empty() {
            self.compute_tree_intervals();
        }
    }

    /// The dominators of `graph` as it is now, in `work`.
    pub fn of(graph: &Graph, work: &'w Zone) -> Self {
        let mut dominators = Self::new_in(work);
        dominators.compute(graph);
        dominators
    }

    /// Rebuild the dominator tree, reusing the storage from the previous computation.
    pub fn compute(&mut self, graph: &Graph) {
        self.compute_tree(graph);
        self.compute_tree_intervals();
    }

    /// The tree for a pass that walks it in order. Skip the second walk that numbers the blocks
    /// for constant-time dominance queries.
    pub fn for_walk(graph: &Graph, work: &'w Zone) -> Self {
        let mut dominators = Self::new_in(work);
        dominators.compute_tree(graph);
        dominators
    }

    fn compute_tree(&mut self, graph: &Graph) {
        self.loops.take();
        let count = graph.blocks.len();
        self.reachable.clear();
        self.reachable.resize(count, false);
        self.idom.clear();
        self.idom.resize(count, None);
        self.links.clear();
        self.links.resize(count + 1, Links::EMPTY);
        if !self.try_compute_forward(graph) {
            self.reachable.fill(false);
            self.idom.fill(None);
            self.compute_iterative(graph);
            // The forward walk linked children as it went. Rebuild the lists from the final
            // dominators now that a backwards edge has changed the tree.
            self.links.fill(Links::EMPTY);
            for block in 0..count {
                if self.reachable[block] {
                    self.link_child(block, self.idom[block]);
                }
            }
        }
    }

    /// Compute the dominators using only forward edges. The blocks are then in topological order,
    /// so each predecessor has its final dominators by the time we visit its successors.
    fn try_compute_forward(&mut self, graph: &Graph) -> bool {
        self.order.clear();
        for entry in graph.entries() {
            self.reachable[entry.index()] = true;
        }
        let rank = |block: BlockId| block.0 + 1;
        for (index, block) in graph.blocks.iter().enumerate() {
            // The common case is a single edge from an earlier, reachable block.
            if let [predecessor] = block.predecessors.as_slice()
                && predecessor.index() < index
                && self.reachable[predecessor.index()]
            {
                self.set_dominator(index, Some(*predecessor));
                continue;
            }
            let mut has_backwards_edge = false;
            let mut predecessors = block.predecessors.iter().copied().filter(|predecessor| {
                if predecessor.index() >= index {
                    has_backwards_edge = true;
                    return false;
                }
                self.reachable[predecessor.index()]
            });
            if let Some(first) = predecessors.next() {
                let mut common = Some(first);
                for predecessor in predecessors {
                    common = intersect(&self.idom, rank, common, Some(predecessor));
                }
                self.set_dominator(index, common);
            } else if self.reachable[index] {
                self.link_child(index, None);
            }
            if has_backwards_edge {
                self.order.push(BlockId::from_index(index));
            }
        }

        // A loop's back edge doesn't change the dominators of its header. More generally, we
        // have the final tree if every edge we skipped leaves its target reachable as before
        // and passes through its target's immediate dominator.
        for &target in &self.order {
            let index = target.index();
            for &source in &graph.blocks[index].predecessors {
                if source.index() < index || !self.reachable[source.index()] {
                    continue;
                }
                let parent = self.idom[index];
                if !self.reachable[index] || intersect(&self.idom, rank, parent, Some(source)) != parent {
                    return false;
                }
            }
        }
        true
    }

    /// Cooper, Harvey and Kennedy's iterative algorithm visits blocks in reverse postorder.
    fn compute_iterative(&mut self, graph: &Graph) {
        let count = graph.blocks.len();
        self.order.clear();
        self.order.reserve(count);
        self.pending.clear();
        // NB: A block waits to be left one time, and to be entered one time for each edge into it and for each entry
        //     it is.
        let edges = graph.blocks.iter().map(|block| block.predecessors.len()).sum::<usize>();
        self.pending.reserve(count + edges + graph.entries().count());
        for entry in graph.entries() {
            self.pending.push((entry, false));
        }
        while let Some((block, leaving)) = self.pending.pop() {
            if leaving {
                self.order.push(block);
                continue;
            }
            if self.reachable[block.index()] {
                continue;
            }
            self.reachable[block.index()] = true;
            self.pending.push((block, true));
            graph.control(block).op.for_each_successor(|successor| {
                if !self.reachable[successor.index()] {
                    self.pending.push((successor, false));
                }
            });
        }
        self.order.reverse();
        // NB: Rank zero is the virtual root. Walking to an immediate
        //     dominator decreases the rank, avoiding ancestor-depth scans.
        self.ranks.clear();
        self.ranks.resize(count, 0);
        let common_dominator = |predecessors: &[BlockId], idom: &[Option<BlockId>], ranks: &[u32]| {
            let mut candidates = predecessors
                .iter()
                .filter(|predecessor| ranks[predecessor.index()] != 0);
            let mut common = Some(*candidates.next()?);
            for predecessor in candidates {
                common = intersect(idom, |block| ranks[block.index()], common, Some(*predecessor));
            }
            common
        };
        // In reverse postorder every reachable non-entry block already has a ranked predecessor
        // on the first pass. A block with just that predecessor has its final immediate dominator.
        let mut rank = 0;
        self.order.retain(|block| {
            let index = block.index();
            let predecessors = &graph.blocks[index].predecessors;
            self.idom[index] = common_dominator(predecessors, &self.idom, &self.ranks);
            rank += 1;
            self.ranks[index] = rank;
            predecessors.len() > 1
        });

        loop {
            let mut changed = false;
            for block in self.order.iter().map(|block| block.index()) {
                let new_idom = common_dominator(&graph.blocks[block].predecessors, &self.idom, &self.ranks);
                if self.idom[block] != new_idom {
                    self.idom[block] = new_idom;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
    }

    fn set_dominator(&mut self, block: usize, parent: Option<BlockId>) {
        self.reachable[block] = true;
        self.idom[block] = parent;
        self.link_child(block, parent);
    }

    /// Reachable blocks without an immediate dominator are children of the virtual root.
    fn link_child(&mut self, block: usize, parent: Option<BlockId>) {
        let parent = parent.map_or(self.idom.len(), BlockId::index);
        self.links[block].previous_sibling =
            core::mem::replace(&mut self.links[parent].last_child, BlockId::from_index(block));
    }

    fn compute_tree_intervals(&mut self) {
        let count = self.idom.len();
        self.tree_intervals.clear();
        self.tree_intervals.resize(count, (0, 0));
        let mut time = 0;
        let mut next = self.links[count].last_child;
        while next != NO_BLOCK {
            let block = next;
            time += 1;
            self.tree_intervals[block.index()].0 = time;
            next = self.links[block.index()].last_child;
            // Leave each completed subtree until we reach the next sibling.
            let mut current = block;
            while next == NO_BLOCK {
                time += 1;
                self.tree_intervals[current.index()].1 = time;
                next = self.links[current.index()].previous_sibling;
                let Some(parent) = self.idom[current.index()] else {
                    break;
                };
                current = parent;
            }
        }
    }

    pub fn idom(&self, block: BlockId) -> Option<BlockId> {
        self.idom[block.index()]
    }

    pub fn is_reachable(&self, block: BlockId) -> bool {
        self.reachable[block.index()]
    }

    /// Discover the loops once for both loop invariant code motion
    /// and interrupt check elimination. The blocks and edges stay the
    /// same as long as we can keep the dominator tree.
    pub(super) fn loops(&self, graph: &Graph) -> &[Loop<'w>] {
        self.loops.get_or_init(|| {
            let work = self.idom.zone();
            let mut loops = ZoneVec::new_in(work);
            for index in 0..graph.blocks.len() {
                let header = BlockId::from_index(index);
                let back_edge_sources = self.back_edge_sources(graph, header, work);
                if back_edge_sources.is_empty() {
                    continue;
                }
                let blocks = self.loop_blocks(graph, header, &back_edge_sources, work);
                loops.push(Loop {
                    header,
                    blocks,
                    back_edge_sources,
                });
            }
            loops
        })
    }

    /// The predecessors of `header` that it dominates: the sources of the
    /// back edges of the loop it heads, if it heads one.
    pub fn back_edge_sources<'v>(&self, graph: &Graph, header: BlockId, work: &'v Zone) -> ZoneVec<'v, BlockId> {
        ZoneVec::from_iter_in(
            graph
                .block(header)
                .predecessors
                .iter()
                .copied()
                .filter(|predecessor| self.dominates(header, *predecessor)),
            work,
        )
    }

    /// The blocks of the loop that `header` heads, with back edges from
    /// `back_edge_sources`: the header and every reachable block that reaches
    /// one of them without going through it.
    pub fn loop_blocks<'v>(
        &self,
        graph: &Graph,
        header: BlockId,
        back_edge_sources: &[BlockId],
        work: &'v Zone,
    ) -> ZoneBitSet<'v> {
        let mut blocks = ZoneBitSet::new_in(graph.blocks.len(), work);
        blocks.insert(header.index());
        let mut pending = ZoneVec::from_slice_in(back_edge_sources, work);
        while let Some(block) = pending.pop() {
            if blocks.contains(block.index()) || !self.is_reachable(block) {
                continue;
            }
            blocks.insert(block.index());
            pending.extend(graph.block(block).predecessors.iter().copied());
        }
        blocks
    }

    /// Whether every iteration of a loop with back edges from
    /// `back_edge_sources` that goes around runs `block`.
    pub fn runs_every_iteration(&self, block: BlockId, back_edge_sources: &[BlockId]) -> bool {
        back_edge_sources.iter().all(|source| self.dominates(block, *source))
    }

    /// Whether every path from an entry to `block` goes through `dominator`.
    /// A block dominates itself.
    pub fn dominates(&self, dominator: BlockId, block: BlockId) -> bool {
        // OPTIMIZATION: Walking up from the block would take time proportional to the depth of the dominator tree,
        //               which is large in long straight-line code with many branches, like inlined assertions.
        if !self.tree_intervals.is_empty() {
            // The walk enters a descendant while its ancestor's interval
            // is open. Unreachable blocks have the empty interval (0, 0)
            // and only dominate themselves.
            let (enter, leave) = self.tree_intervals[dominator.index()];
            let (block_enter, _) = self.tree_intervals[block.index()];
            return dominator == block || (enter..leave).contains(&block_enter);
        }
        let mut current = Some(block);
        while let Some(candidate) = current {
            if candidate == dominator {
                return true;
            }
            current = self.idom[candidate.index()];
        }
        false
    }

    /// The roots of the dominator forest, in reverse linear order.
    pub fn roots_in_reverse(&self) -> impl Iterator<Item = BlockId> + '_ {
        Links::children(&self.links, self.idom.len())
    }

    /// The children of `block` in the dominator tree, in reverse linear order.
    pub fn children_in_reverse(&self, block: BlockId) -> impl Iterator<Item = BlockId> + '_ {
        Links::children(&self.links, block.index())
    }
}

/// The nearest common dominator of two blocks, `None` standing for the
/// virtual root above every entry.
fn intersect(
    idom: &[Option<BlockId>],
    block_rank: impl Fn(BlockId) -> u32,
    mut a: Option<BlockId>,
    mut b: Option<BlockId>,
) -> Option<BlockId> {
    let rank = |block: Option<BlockId>| block.map_or(0, &block_rank);
    while a != b {
        if rank(a) > rank(b) {
            a = a.and_then(|block| idom[block.index()]);
        } else {
            b = b.and_then(|block| idom[block.index()]);
        }
    }
    a
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::{Block, BranchCondition, Op};

    #[test]
    fn loop_with_an_entry_inside_or_outside_it() {
        let work = crate::test_work();
        let mut dominators = Dominators::new_in(&work);
        // The normal entry jumps to 2, which enters the loop 3 -> 4 -> 3.
        // If the second entry jumps to 4, the edge from 4 to 3 means that 2 no longer dominates 3.
        for (target, parent) in [(2, Some(BlockId(2))), (4, None)] {
            let mut graph = Graph::default();
            for _ in 0..5 {
                graph.add_block(Block::default());
            }
            graph.osr_entries.push((0, BlockId(1)));
            for (index, target) in [2, target, 3, 4, 3].into_iter().enumerate() {
                let target = BlockId(target);
                let jump = graph.add(Op::Jump { target }, &[], None);
                graph.blocks[index].control = Some(jump);
                graph.blocks[target.index()]
                    .predecessors
                    .push(BlockId::from_index(index));
            }
            dominators.compute(&graph);
            assert_eq!(dominators.idom(BlockId(3)), parent);
            // Only the first graph has a single entry to the loop.
            // Recomputing the dominators also discards its loop list.
            let loops = dominators.loops(&graph);
            if target == 2 {
                assert_eq!(loops.len(), 1);
                assert_eq!(loops[0].header, BlockId(3));
                assert_eq!(loops[0].back_edge_sources, [BlockId(4)]);
                assert!(loops[0].blocks.iter().eq([3, 4]));
            } else {
                assert!(loops.is_empty());
            }
        }
    }

    #[test]
    fn graphs_with_multiple_entries_match_dominator_sets() {
        let work = crate::test_work();
        let mut dominators = Dominators::new_in(&work);
        for (seed, forward) in (1..33u64).flat_map(|seed| [(seed, false), (seed, true)]) {
            let mut random = seed;
            let mut graph = Graph::default();
            let count = 24;
            for _ in 0..count {
                graph.add_block(Block::default());
            }
            graph.osr_entries.push((0, BlockId(1)));
            for block in 0..count {
                let first = if forward { (block + 1).max(2) } else { 2 };
                if first == count {
                    let control = graph.add(Op::Return, &[], None);
                    graph.blocks[block].control = Some(control);
                    break;
                }
                let mut target = || {
                    random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
                    BlockId::from_index(first + (random >> 32) as usize % (count - first))
                };
                let (a, b) = (target(), target());
                let control = graph.add(
                    Op::Branch {
                        condition: BranchCondition::Bool,
                        if_true: a,
                        if_false: b,
                    },
                    &[],
                    None,
                );
                graph.blocks[block].control = Some(control);
                for successor in [a, b] {
                    graph.blocks[successor.index()]
                        .predecessors
                        .push(BlockId::from_index(block));
                }
            }
            // NB: The tables of one graph serve the next one.
            dominators.compute(&graph);
            let mut tree = Dominators::for_walk(&graph, &work);
            let mut reachable = vec![false; count];
            let mut pending = graph.entries().collect::<Vec<_>>();
            while let Some(block) = pending.pop() {
                if !reachable[block.index()] {
                    reachable[block.index()] = true;
                    graph
                        .control(block)
                        .op
                        .for_each_successor(|successor| pending.push(successor));
                }
            }
            assert_eq!(&*dominators.reachable, &reachable[..]);
            assert_eq!(&*tree.reachable, &reachable[..]);
            assert_eq!(&*tree.idom, &*dominators.idom);
            // NB: Independently solve the defining set equations: each
            //     block dominates itself and inherits the intersection of
            //     its predecessors' dominators.
            let mut sets = vec![vec![true; count]; count];
            for entry in graph.entries() {
                sets[entry.index()].fill(false);
                sets[entry.index()][entry.index()] = true;
            }
            loop {
                let mut changed = false;
                for block in 2..count {
                    if !dominators.is_reachable(BlockId::from_index(block)) {
                        continue;
                    }
                    let mut next = vec![true; count];
                    for predecessor in &graph.blocks[block].predecessors {
                        if dominators.is_reachable(*predecessor) {
                            for (value, inherited) in next.iter_mut().zip(&sets[predecessor.index()]) {
                                *value &= inherited;
                            }
                        }
                    }
                    next[block] = true;
                    if sets[block] != next {
                        sets[block] = next;
                        changed = true;
                    }
                }
                if !changed {
                    break;
                }
            }
            for (block, expected) in sets.iter_mut().enumerate() {
                let block = BlockId::from_index(block);
                if !dominators.is_reachable(block) {
                    expected.fill(false);
                    expected[block.index()] = true;
                }
                for (candidate, expected) in expected.iter().enumerate() {
                    assert_eq!(tree.dominates(BlockId::from_index(candidate), block), *expected);
                    assert_eq!(
                        dominators.dominates(BlockId::from_index(candidate), block),
                        *expected,
                        "seed {seed}, block {block:?}, candidate {candidate}"
                    );
                }
            }
            tree.ensure_numbered(&graph);
            assert_eq!(&*tree.tree_intervals, &*dominators.tree_intervals);
            let reachable = (0..count)
                .rev()
                .map(BlockId::from_index)
                .filter(|&block| dominators.is_reachable(block));
            let roots = reachable.clone().filter(|&block| dominators.idom(block).is_none());
            assert!(dominators.roots_in_reverse().eq(roots.clone()));
            assert!(tree.roots_in_reverse().eq(roots));
            for parent in (0..count).map(BlockId::from_index) {
                let children = reachable
                    .clone()
                    .filter(|&block| dominators.idom(block) == Some(parent));
                assert!(dominators.children_in_reverse(parent).eq(children.clone()));
                assert!(tree.children_in_reverse(parent).eq(children));
            }
        }
    }
}
