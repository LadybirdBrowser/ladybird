/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Bounds check elimination: bounds checks of indices whose ranges are
//! known to be within the count go away. Checks of both ends of a group
//! whose size is a power of two, like the four components of a pixel that
//! starts at `i * 4`, become one check of its start against the count
//! rounded down to whole groups.
//!
//! The ranges come from loop induction variables and from int32 arithmetic
//! on them. An induction variable is a loop header phi that starts at a
//! value of known range and grows by a constant step on every iteration,
//! where the back edge is only taken while the grown value compares below a
//! constant bound, like the counters of loops that test at their bottom
//! (`do { ... } while (++i != 1024)`). Its values then lie between its
//! start and the bound. Even without a known bound, a checked increment
//! preserves the lower bound of the start, and a checked decrement the
//! upper bound. Arithmetic on values of known ranges has a known
//! range where it cannot overflow. The results of checked arithmetic
//! also exclude overflowing values, since they exit.
//!
//! The pass runs after loop invariant code motion, which gives every loop
//! one entry: a header phi's first input comes from outside the loop, and
//! its others over back edges. Merges of values from outside the loop, like
//! the starts of a counter that the function entry and an on-stack
//! replacement entry bring, are in the range of all their inputs.
//!
//! The counter an on-stack replacement entry finds in the frame could be
//! anything. Where the entry checks it to be an int32, it is checked to be
//! below the loop's bound there too, once, unless such a check exited there
//! before: the loop keeps it below the bound anyway. Those checks are only
//! added where a bounds check, a rewritten shift or an operation that stops
//! checking for overflow relies on them, including through the counts of
//! the bounds checks that bound its operands.
//!
//! With the same ranges, `((x << k) + c) >> k` becomes `x + (c >> k)` where
//! nothing overflows and `c` is a multiple of 2^k, like the index arithmetic
//! of asm.js heap accesses.
//!
//! Additions, subtractions and multiplications whose operands' ranges keep
//! the result an int32 (and, for multiplications, from being -0) stop
//! checking for that, like `(a & 0x3fff) * (b >> 14)` and the `i + 1` after
//! an access at `i`. Besides the ranges above, the ranges of operands come
//! from masks and shifts of any int32, from the elements of small integer
//! typed arrays, and from the bounds checks of
//! accesses (and the branches on an index being in bounds) that dominate
//! the operation: an index is below the elements' count there. The same
//! fact can settle a later branch comparing the index and the count.

use ak::Zone;
use ak::ZoneVec;

use super::dominators::Dominators;
use super::edit::Replacements;
use crate::code::ExitKind;
use crate::code::Repr;
use crate::ir::BinaryOp;
use crate::ir::BlockId;
use crate::ir::BranchCondition;
use crate::ir::Comparison;
use crate::ir::ElementsKind;
use crate::ir::Graph;
use crate::ir::Node;
use crate::ir::NodeId;
use crate::ir::Op;
use crate::ir::TypedArrayElement;
use ak::ZoneBitSet;
use ak::ZoneMap;

/// The inclusive range of an int32 value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Range {
    min: i64,
    max: i64,
}

impl Range {
    /// Every int32.
    const INT32: Self = Self {
        min: i32::MIN as i64,
        max: i32::MAX as i64,
    };

    fn new(min: i64, max: i64) -> Option<Self> {
        (i64::from(i32::MIN) <= min && min <= max && max <= i64::from(i32::MAX)).then_some(Self { min, max })
    }

    fn intersection(self, other: Self) -> Option<Self> {
        Self::new(self.min.max(other.min), self.max.min(other.max))
    }

    fn contains(self, value: i64) -> bool {
        self.min <= value && value <= self.max
    }

    /// Mathematical bounds before checking for overflow. Even a product
    /// of two int32s fits in i64.
    fn arithmetic(self, op: BinaryOp, rhs: Self) -> (i64, i64) {
        match op {
            BinaryOp::Add => (self.min + rhs.min, self.max + rhs.max),
            BinaryOp::Sub => (self.min - rhs.max, self.max - rhs.min),
            BinaryOp::Mul => {
                let products = [
                    self.min * rhs.min,
                    self.min * rhs.max,
                    self.max * rhs.min,
                    self.max * rhs.max,
                ];
                (*products.iter().min().unwrap(), *products.iter().max().unwrap())
            }
            _ => unreachable!("only additions, subtractions and multiplications have arithmetic bounds"),
        }
    }
}

/// Ranges that follow from the operation alone. The filter for arithmetic
/// worth analyzing must recognize the same inputs as the range analysis.
fn fixed_range(op: &Op) -> Option<Range> {
    match op {
        Op::LoadElementAt {
            kind: ElementsKind::TypedArray(element),
        }
        | Op::LoadDataViewValue { element } => match element {
            TypedArrayElement::Uint8 | TypedArrayElement::Uint8Clamped => Range::new(0, 0xff),
            TypedArrayElement::Int8 => Range::new(-0x80, 0x7f),
            TypedArrayElement::Uint16 => Range::new(0, 0xffff),
            TypedArrayElement::Int16 => Range::new(-0x8000, 0x7fff),
            _ => None,
        },
        Op::LoadElementsCapacity => Range::new(0, Range::INT32.max),
        Op::BoolToInt32 => Range::new(0, 1),
        Op::Int32CountLeadingZeros => Range::new(0, 32),
        Op::Float64ToUint8Clamped => Range::new(0, 0xff),
        _ => None,
    }
}

/// How many values deep a range is computed. Operands further away have no
/// known range, so that long chains of arithmetic don't overflow the stack.
const MAX_RANGE_DEPTH: usize = 128;

struct Counter {
    step: i64,
    exits_on_overflow: bool,
    /// The comparison with a constant on the back edge of an increasing counter.
    bound: Option<(Comparison, i64)>,
}

struct Ranges<'a, 'd> {
    graph: &'a Graph<'a>,
    dominators: &'a Dominators<'d>,
    /// The block of each phi.
    phi_blocks: &'a ZoneMap<'a, NodeId, BlockId>,
    /// The ranges of entering counters that checks added where they enter
    /// would give them.
    assumed: &'a ZoneMap<'a, NodeId, Range>,
    known: ZoneMap<'a, NodeId, Option<Range>>,
    /// How many ranges are being computed.
    depth: usize,
}

impl Ranges<'_, '_> {
    fn of(&mut self, value: NodeId) -> Option<Range> {
        // A constant needs no entry in the range cache.
        if self.graph.node(value).repr != Some(Repr::Int32) {
            return None;
        }
        if let Some(constant) = self.constant(value) {
            return Range::new(constant, constant);
        }
        if let Some(range) = self.assumed.get(&value) {
            return Some(*range);
        }
        if let Some(range) = self.known.get(&value) {
            return *range;
        }
        if self.depth == MAX_RANGE_DEPTH {
            return None;
        }
        // NB: Cycles through phis that are no induction variables have no
        //     range; a phi in progress has none until it is done.
        self.known.insert(value, None);
        self.depth += 1;
        let range = self.compute(value);
        self.depth -= 1;
        self.known.insert(value, range);
        range
    }

    fn constant(&self, value: NodeId) -> Option<i64> {
        self.graph.int32_constant(value).map(i64::from)
    }

    fn compute(&mut self, value: NodeId) -> Option<Range> {
        let node = self.graph.node(value);
        // NB: A value past its bounds check is below the count, and other
        //     refinements keep the range of what they refine.
        if bounds_index(&node.op) {
            let index = self.of(node.inputs[0]);
            return self.below_count(index, node.inputs[1]);
        }
        if let Some(refined) = node.op.refined_input() {
            return self.of(node.inputs[refined]);
        }
        match node.op {
            Op::Phi if self.is_merge(value) => {
                let mut range: Option<Range> = None;
                for input in node.inputs.iter().copied() {
                    let input = self.of(input)?;
                    range = Some(match range {
                        None => input,
                        Some(range) => Range::new(range.min.min(input.min), range.max.max(input.max))?,
                    });
                }
                range
            }
            Op::Phi => self.induction_variable(value),
            Op::Int32Binary { op } | Op::Int32WrappingBinary { op } => {
                let (lhs, rhs) = (node.inputs[0], node.inputs[1]);
                match op {
                    BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul => {
                        let lhs = self.of(lhs).unwrap_or(Range::INT32);
                        let rhs = self.of(rhs).unwrap_or(Range::INT32);
                        let (min, max) = lhs.arithmetic(op, rhs);
                        // Checked operations exit on overflow. For example, x - 4
                        // can produce at most INT32_MAX - 4, even for an unknown x.
                        if matches!(node.op, Op::Int32Binary { .. }) {
                            Range::new(min.max(Range::INT32.min), max.min(Range::INT32.max))
                        } else {
                            Range::new(min, max)
                        }
                    }
                    BinaryOp::LeftShift => {
                        let (lhs, shift) = (self.of(lhs)?, self.constant(rhs)? & 31);
                        Range::new(lhs.min << shift, lhs.max << shift)
                    }
                    BinaryOp::RightShift => {
                        let shift = self.constant(rhs)? & 31;
                        let lhs = self.of(lhs).unwrap_or(Range::INT32);
                        Range::new(lhs.min >> shift, lhs.max >> shift)
                    }
                    // NB: Shifting any int32 right as an unsigned number by
                    //     at least one leaves a non-negative int32.
                    BinaryOp::UnsignedRightShift => {
                        let shift = self.constant(rhs)? & 31;
                        match self.of(lhs) {
                            Some(lhs) if lhs.min >= 0 => Range::new(lhs.min >> shift, lhs.max >> shift),
                            _ if shift > 0 => Range::new(0, i64::from(u32::MAX) >> shift),
                            _ => None,
                        }
                    }
                    BinaryOp::BitwiseAnd => {
                        let mask = self.constant(rhs).filter(|mask| *mask >= 0)?;
                        match self.of(lhs) {
                            Some(lhs) if lhs.min >= 0 => Range::new(0, lhs.max.min(mask)),
                            _ => Range::new(0, mask),
                        }
                    }
                    _ => None,
                }
            }
            // NB: The smaller of two values as unsigned numbers is at most
            //     the one that is not negative.
            Op::Uint32Min => {
                let (lhs, rhs) = (self.of(node.inputs[0]), self.of(node.inputs[1]));
                [lhs, rhs]
                    .into_iter()
                    .flatten()
                    .filter(|range| range.min >= 0)
                    .map(|range| range.max)
                    .min()
                    .and_then(|max| Range::new(0, max))
            }
            _ => fixed_range(&node.op),
        }
    }

    /// The range of `index` (of range `range`, if it has one) where it is
    /// below `count` as unsigned numbers, which a bounds check made it. A
    /// count of unknown range leaves the range of the index.
    fn below_count(&mut self, range: Option<Range>, count: NodeId) -> Option<Range> {
        let count = match self.constant(count) {
            Some(count) => Range::new(count, count)?,
            None => match self.of(count).filter(|count| count.min >= 0) {
                Some(count) => count,
                None => return range,
            },
        };
        let below = Range::new(0, count.max - 1)?;
        match range {
            Some(range) => range.intersection(below),
            None => Some(below),
        }
    }

    /// For `((x << k) + c) >> k` and `(x << k) >> k` where nothing can
    /// overflow and `c` is a multiple of 2^k: `x` and `c >> k`, which it is.
    fn unscaled(&mut self, shift: NodeId) -> Option<(NodeId, i64)> {
        let node = self.graph.node(shift);
        let amount = self.constant(node.inputs[1])? & 31;
        let shifted = self.graph.node(node.inputs[0]);
        let (scaled, offset) = match shifted.op {
            Op::Int32Binary { op: BinaryOp::Add } | Op::Int32WrappingBinary { op: BinaryOp::Add } => {
                (shifted.inputs[0], self.constant(shifted.inputs[1])?)
            }
            _ => (node.inputs[0], 0),
        };
        if offset % (1 << amount) != 0 {
            return None;
        }
        let scaled_node = self.graph.node(scaled);
        let is_left_shift = matches!(
            scaled_node.op,
            Op::Int32Binary {
                op: BinaryOp::LeftShift
            } | Op::Int32WrappingBinary {
                op: BinaryOp::LeftShift
            }
        );
        if !is_left_shift || self.constant(scaled_node.inputs[1])? & 31 != amount {
            return None;
        }
        // NB: The range of a checked sum says nothing about overflow, as it
        //     leaves out the sums that exit. The rewritten shift doesn't use
        //     the sum, so that nothing may be left that exits.
        let scaled_range = self.of(scaled)?;
        Range::new(scaled_range.min + offset, scaled_range.max + offset)?;
        Some((scaled_node.inputs[0], offset >> amount))
    }

    /// Whether `predecessor` reaches `block` over a back edge.
    fn is_back_edge(&self, predecessor: BlockId, block: BlockId) -> bool {
        self.dominators.dominates(block, predecessor)
    }

    /// Whether `phi` merges values that no back edge brings.
    fn is_merge(&self, phi: NodeId) -> bool {
        self.phi_blocks.get(&phi).is_some_and(|block| {
            self.graph
                .block(*block)
                .predecessors
                .iter()
                .all(|predecessor| !self.is_back_edge(*predecessor, *block))
        })
    }

    /// How the loop header phi `phi` changes from one iteration to the next.
    fn counter(&self, phi: NodeId) -> Option<Counter> {
        let block = *self.phi_blocks.get(&phi)?;
        let inputs = &self.graph.node(phi).inputs;
        let predecessors = &self.graph.block(block).predecessors;
        if inputs.len() != 2 || self.is_back_edge(predecessors[0], block) || !self.is_back_edge(predecessors[1], block)
        {
            return None;
        }
        let (step, exits_on_overflow) = self.graph.int32_step(phi, inputs[1])?;
        let bound = if step > 0 {
            self.back_edge_condition(predecessors[1], self.graph.unrefined(inputs[1]))
        } else {
            None
        };
        Some(Counter {
            step,
            exits_on_overflow,
            bound,
        })
    }

    /// The range of the loop header phi `phi`, if it is an induction variable.
    fn induction_variable(&mut self, phi: NodeId) -> Option<Range> {
        let counter = self.counter(phi)?;
        let step = counter.step;
        let start = self.of(self.graph.node(phi).inputs[0])?;
        // A checked update cannot wrap past the start of the counter.
        let Some((comparison, bound)) = counter.bound else {
            if !counter.exits_on_overflow {
                return None;
            }
            return if step > 0 {
                Range::new(start.min, Range::INT32.max)
            } else {
                Range::new(Range::INT32.min, start.max)
            };
        };
        // NB: The phi's values are its start, and grown values for which the
        //     back edge was taken.
        let last = match comparison {
            Comparison::LessThan => bound - 1,
            Comparison::LessThanEquals => bound,
            // NB: A loop until the grown value equals the bound only stops
            //     there if it steps on it.
            Comparison::StrictlyInequals | Comparison::LooselyInequals
                if start.max < bound && (step == 1 || (start.min == start.max && (bound - start.min) % step == 0)) =>
            {
                bound - step
            }
            _ => return None,
        };
        let max = start.max.max(last);
        // A wrapping increment must not overflow even on the last iteration.
        if !counter.exits_on_overflow {
            Range::new(max, max + step)?;
        }
        Range::new(start.min, max)
    }

    /// The comparison and constant bound of the grown value `next` under
    /// which the back edge from `source` is taken: `source` only jumps to
    /// the header, after a branch on comparing `next` with a constant.
    fn back_edge_condition(&self, source: BlockId, next: NodeId) -> Option<(Comparison, i64)> {
        if !matches!(self.graph.control(source).op, Op::Jump { .. }) {
            return None;
        }
        let [branch_block] = self.graph.block(source).predecessors[..] else {
            return None;
        };
        let branch = self.graph.int32_branch(branch_block)?;
        if branch.lhs != next {
            return None;
        }
        let bound = self.constant(branch.rhs)?;
        let comparison = if branch.if_true == source {
            branch.comparison
        } else if branch.if_false == source {
            match branch.comparison {
                Comparison::GreaterThanEquals => Comparison::LessThan,
                Comparison::GreaterThan => Comparison::LessThanEquals,
                Comparison::StrictlyEquals => Comparison::StrictlyInequals,
                Comparison::LooselyEquals => Comparison::LooselyInequals,
                _ => return None,
            }
        } else {
            return None;
        };
        Some((comparison, bound))
    }

    /// The entering counters of `assumed` that the range of `value` relies
    /// on, added to `used`. `pending` is for its own use.
    fn assumptions_of(
        &self,
        value: NodeId,
        used: &mut ZoneBitSet,
        visited: &mut ZoneBitSet,
        pending: &mut ZoneVec<NodeId>,
    ) {
        pending.clear();
        pending.push(value);
        while let Some(value) = pending.pop() {
            if visited.contains(value.index()) {
                continue;
            }
            visited.insert(value.index());
            if self.assumed.contains_key(&value) {
                used.insert(value.index());
                continue;
            }
            pending.extend(self.graph.node(value).inputs.iter().copied());
        }
    }
}

/// The value that `index` is computed from with constant additions and right
/// shifts, and the range that it is in exactly where `index` is in `range`.
///
/// This holds even for a wrapping addition if the whole interval fits in an
/// int32: subtracting the constant from the index then cannot wrap.
fn range_of_base(graph: &Graph, index: NodeId, range: Range) -> (NodeId, Range) {
    // NB: This covers ((x + a) >> s) + b, which is what heap accesses of
    //     compiled C++ look like. A limit keeps long chains cheap.
    const MAX_STEPS: usize = 3;

    let (mut base, mut range) = (index, range);
    for _ in 0..MAX_STEPS {
        let node = graph.node(base);
        let (Op::Int32Binary { op } | Op::Int32WrappingBinary { op }) = node.op else {
            break;
        };
        let Some(constant) = graph.int32_constant(node.inputs[1]) else {
            break;
        };
        let offset = i64::from(constant);
        let shift = constant & 31;
        let of_input = match op {
            BinaryOp::Add => Range::new(range.min - offset, range.max - offset),
            BinaryOp::Sub => Range::new(range.min + offset, range.max + offset),
            // NB: Shifting as an unsigned number never leaves a negative
            //     value, so negative ones have no range of the input.
            BinaryOp::UnsignedRightShift if range.min < 0 => None,
            BinaryOp::RightShift | BinaryOp::UnsignedRightShift => {
                Range::new(range.min << shift, ((range.max + 1) << shift) - 1)
            }
            _ => None,
        };
        let Some(of_input) = of_input else {
            break;
        };
        (base, range) = (graph.unrefined(node.inputs[0]), of_input);
    }
    (base, range)
}

/// Keep the most recent base. Dominating checks of i and i+3 cover
/// the i+1 and i+2 often accessed after them.
fn already_checked(
    graph: &Graph,
    dominators: &mut Dominators,
    previous: &mut Option<(BlockId, NodeId, Range)>,
    block: BlockId,
    index: NodeId,
    count: i32,
) -> bool {
    let Some(in_bounds) = Range::new(0, i64::from(count) - 1) else {
        return false;
    };
    let (base, mut range) = range_of_base(graph, index, in_bounds);
    if let Some((last, last_base, known)) = *previous
        && last_base == base
        && let Some(narrower) = known.intersection(range)
    {
        dominators.ensure_numbered(graph);
        if last == block || dominators.dominates(last, block) {
            if narrower == known {
                return true;
            }
            range = narrower;
        }
    }
    *previous = Some((block, base, range));
    false
}

/// The size of the group of elements that starts at `index`, if that is a
/// multiple of a power of two like `i * 4` or `i << 2`.
fn group_size(graph: &Graph, index: NodeId) -> Option<u32> {
    let node = graph.node(index);
    let (Op::Int32Binary { op } | Op::Int32WrappingBinary { op }) = node.op else {
        return None;
    };
    let constant = graph.int32_constant(node.inputs[1])?;
    let size = match op {
        BinaryOp::Mul => constant.unsigned_abs(),
        BinaryOp::LeftShift => 1 << (constant & 31),
        _ => return None,
    };
    (size > 1 && size.is_power_of_two()).then_some(size)
}

/// The constant that `index` adds to `base`, if it is such a sum.
fn offset_from(graph: &Graph, index: NodeId, base: NodeId) -> Option<u32> {
    let node = graph.node(index);
    let (Op::Int32Binary { op: BinaryOp::Add } | Op::Int32WrappingBinary { op: BinaryOp::Add }) = node.op else {
        return None;
    };
    if graph.unrefined(node.inputs[0]) != base {
        return None;
    }
    u32::try_from(graph.int32_constant(node.inputs[1])?).ok()
}

/// A group of elements whose start is checked, but whose end is not yet.
struct Group {
    first_check: NodeId,
    start: NodeId,
    count: NodeId,
    size: u32,
}

/// Whether `op` makes its input 0 below its input 1 as unsigned numbers:
/// a bounds check, or the refinement of a branch on that where it holds.
fn bounds_index(op: &Op) -> bool {
    matches!(
        op,
        Op::CheckBounds
            | Op::Refine {
                condition: BranchCondition::IndexInBounds,
                holds: true,
            }
    )
}

/// The blocks that only on-stack replacement entries reach.
fn osr_only_blocks<'w>(graph: &Graph, work: &'w Zone) -> ZoneBitSet<'w> {
    let reach = |starts: &mut dyn Iterator<Item = BlockId>| {
        let mut reached = ZoneBitSet::new_in(graph.blocks.len(), work);
        let mut pending = ZoneVec::from_iter_in(starts, work);
        while let Some(block) = pending.pop() {
            if reached.contains(block.index()) {
                continue;
            }
            reached.insert(block.index());
            pending.extend(graph.successors(block).iter().copied());
        }
        reached
    };
    let mut osr = reach(&mut graph.osr_entries.iter().map(|(_, block)| *block));
    osr.subtract(&reach(&mut core::iter::once(BlockId::from_index(0))));
    osr
}

/// The counters that on-stack replacement entries bring to induction
/// variables and check to be int32 values, with the bound each could be
/// checked against: the tightest of the loops it starts.
fn entering_counters<'w>(
    graph: &Graph,
    dominators: &Dominators,
    phi_blocks: &ZoneMap<NodeId, BlockId>,
    work: &'w Zone,
) -> ZoneMap<'w, NodeId, Range> {
    let mut entering = ZoneMap::new_in(work);
    if graph.osr_entries.is_empty() || phi_blocks.is_empty() {
        return entering;
    }
    let mut osr_only = ZoneBitSet::new_in(graph.nodes.len(), work);
    for block in osr_only_blocks(graph, work).iter() {
        for node in &graph.blocks[block].body {
            osr_only.insert(node.index());
        }
    }
    let none = ZoneMap::new_in(work);
    let ranges = Ranges {
        graph,
        dominators,
        phi_blocks,
        assumed: &none,
        known: ZoneMap::new_in(work),
        depth: 0,
    };
    let mut pending = ZoneVec::new_in(work);
    let mut seen = ZoneBitSet::new_in(graph.nodes.len(), work);
    for phi in phi_blocks.keys() {
        let Some((comparison, bound)) = ranges.counter(*phi).and_then(|counter| counter.bound) else {
            continue;
        };
        if bound <= 0
            || !matches!(
                comparison,
                Comparison::LessThan | Comparison::StrictlyInequals | Comparison::LooselyInequals
            )
        {
            continue;
        }
        // NB: Look through merges of the values the entries bring.
        pending.clear();
        pending.push(graph.node(*phi).inputs[0]);
        seen.clear();
        while let Some(value) = pending.pop() {
            let value = graph.unrefined(value);
            if seen.contains(value.index()) {
                continue;
            }
            seen.insert(value.index());
            let node = graph.node(value);
            if node.op == Op::Phi && ranges.is_merge(value) {
                pending.extend(node.inputs.iter().copied());
                continue;
            }
            let Some(frame_state) = node.frame_state else {
                continue;
            };
            let state = graph.frame_state(frame_state);
            let failed_before = graph
                .exit_sites
                .contains(&(state.executable, state.pc, ExitKind::OutOfBounds));
            if node.op == Op::CheckInt32 && !failed_before && osr_only.contains(value.index()) {
                let range = Range::new(0, bound - 1).expect("the bound is a positive int32");
                match entering.get_mut(&value) {
                    Some(assumed) => assumed.max = assumed.max.min(range.max),
                    None => {
                        entering.insert(value, range);
                    }
                }
            }
        }
    }
    entering
}

/// A comparison may precede a bounds check even though the branch on its result comes after it. In particular,
/// loop invariant code motion can move the bounds check out of a loop that still branches on the index.
fn checked_branch_target(
    graph: &Graph,
    block: BlockId,
    bounded: &ZoneMap<NodeId, ZoneVec<(BlockId, usize, NodeId)>>,
    dominators: &mut Dominators,
) -> Option<BlockId> {
    let branch = graph.control(block);
    let Op::Branch {
        condition,
        if_true,
        if_false,
    } = branch.op
    else {
        return None;
    };
    // Removing one of two edges to the same block would also have to pick the right phi inputs.
    if if_true == if_false {
        return None;
    }
    let (comparison, inputs) = match condition {
        BranchCondition::Bool => {
            let comparison = graph.node(branch.inputs[0]);
            let Op::Int32Compare { comparison: test } = comparison.op else {
                return None;
            };
            (test, &comparison.inputs)
        }
        BranchCondition::Int32(test) => (test, &branch.inputs),
        _ => return None,
    };
    let mut below = |index, count| {
        // Try only the last check, so a series of comparisons and accesses with one index stays linear.
        let checks = bounded.get(&graph.unrefined(index));
        let Some(&(checked_in, _, bound)) = checks.and_then(|checks| checks.last()) else {
            return false;
        };
        let unrefined_count = graph.unrefined(count);
        let bound = graph.unrefined(bound);
        if unrefined_count != bound {
            // An ordinary array checks the index against the smaller of its length and its capacity.
            let minimum = graph.node(bound);
            if minimum.op != Op::Uint32Min
                || !minimum
                    .inputs
                    .iter()
                    .any(|input| graph.unrefined(*input) == unrefined_count)
            {
                return false;
            }
        }
        // A bounds check compares unsigned values. If the count fits in a signed int32, so does the index.
        if comparison != comparison.unsigned()
            && !matches!(graph.node(count).op, Op::CheckNonNegativeInt32 | Op::CheckUint32IsInt32)
            && !graph.is_non_negative_int32(count)
        {
            return false;
        }
        dominators.ensure_numbered(graph);
        dominators.dominates(checked_in, block)
    };
    // The ordering alone determines the result, so compare two constants in that order.
    let holds = if below(inputs[0], inputs[1]) {
        comparison.compare_int32(0, 1)
    } else if below(inputs[1], inputs[0]) {
        comparison.compare_int32(1, 0)
    } else {
        return None;
    };
    Some(if holds { if_true } else { if_false })
}

pub fn run(graph: &mut Graph, work: &Zone, dominators: &mut Dominators) {
    let mut jumps = ZoneVec::new_in(work);
    let mut phi_blocks = ZoneMap::new_in(work);
    let mut checks = ZoneVec::new_in(work);
    let mut passing = ZoneVec::new_in(work);
    let mut shifts = ZoneVec::new_in(work);
    let mut arithmetic = ZoneVec::new_in(work);
    // NB: For every index that bounds checks and branches check, where
    //     those checks are and the counts.
    let mut bounded: ZoneMap<NodeId, ZoneVec<(BlockId, usize, NodeId)>> = ZoneMap::new_in(work);
    let mut previous = None;
    let mut group: Option<Group> = None;
    let mut group_checks = ZoneVec::new_in(work);
    // NB: The first checks of whole groups, and for every count the size
    //     of the groups that it is rounded down to.
    let mut whole_groups = ZoneVec::new_in(work);
    let mut group_sizes: ZoneMap<NodeId, u32> = ZoneMap::new_in(work);
    for (index, block) in graph.blocks.iter().enumerate() {
        let block_id = BlockId::from_index(index);
        // NB: A group goes on from the previous block only if that always
        //     comes here, since a branch could skip the end of the group.
        if group.is_some() {
            let last = BlockId::from_index(index - 1);
            if block.predecessors[..] != [last] || !matches!(graph.control(last).op, Op::Jump { .. }) {
                group = None;
            }
        }
        for phi in &block.phis {
            phi_blocks.insert(*phi, block_id);
        }
        for (position, node) in block.body.iter().enumerate() {
            let check = graph.node(*node);
            if bounds_index(&check.op) {
                let input = graph.unrefined(check.inputs[0]);
                bounded.entry(input).or_insert_with(|| ZoneVec::new_in(work)).push((
                    block_id,
                    position,
                    check.inputs[1],
                ));
                if check.op == Op::CheckBounds
                    && let Some(count) = graph.int32_constant(check.inputs[1])
                {
                    if already_checked(graph, dominators, &mut previous, block_id, input, count) {
                        passing.push(*node);
                    } else {
                        checks.push(*node);
                    }
                } else if check.op == Op::CheckBounds
                    && matches!(graph.node(check.inputs[1]).op, Op::Uint32Min | Op::LoadTypedArrayLength)
                {
                    let count = check.inputs[1];
                    if let Some(size) = group_size(graph, input) {
                        group = Some(Group {
                            first_check: *node,
                            start: input,
                            count,
                            size,
                        });
                        group_checks.clear();
                    } else if let Some(Group {
                        first_check,
                        start,
                        count: group_count,
                        size,
                    }) = group
                        && group_count == count
                        && let Some(offset) = offset_from(graph, input, start)
                        && (1..size).contains(&offset)
                    {
                        group_checks.push(*node);
                        // NB: The start is a multiple of the size, so adding an
                        //     offset below the size cannot wrap. The end of the
                        //     group is then below the count exactly where the
                        //     start is below the count rounded down. A count is
                        //     only rounded down to one size.
                        if offset == size - 1 {
                            if *group_sizes.entry(count).or_insert(size) == size {
                                whole_groups.push((first_check, count, size));
                                passing.extend(group_checks.iter().copied());
                            }
                            group = None;
                        }
                    }
                }
            }
            match check.op {
                Op::Int32Binary {
                    op: BinaryOp::RightShift,
                } => shifts.push((*node, block_id)),
                Op::Int32Binary {
                    op: BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul,
                } => arithmetic.push((*node, block_id, position)),
                // A byte store to a clamped array only needs to clamp once.
                Op::StoreElementAt {
                    kind: ElementsKind::TypedArray(TypedArrayElement::Uint8Clamped),
                } if fixed_range(&graph.node(check.inputs[2]).op)
                    .is_some_and(|range| range.min >= 0 && range.max <= 255) =>
                {
                    graph.nodes[node.index()].op = Op::StoreElementAt {
                        kind: ElementsKind::TypedArray(TypedArrayElement::Uint8),
                    };
                }
                _ => {}
            }
        }
        if !bounded.is_empty()
            && let Some(target) = checked_branch_target(graph, block_id, &bounded, dominators)
        {
            jumps.push((graph.control_id(block_id), target));
        }
    }
    // NB: Only bounds checks against constant counts need range analysis, and
    //     only operations whose operands may have ranges (see `Ranges::compute()`)
    //     can stop checking for overflow. The others need no analysis.
    let may_have_range = |value: NodeId| {
        let value = graph.unrefined(value);
        graph.int32_constant(value).is_some()
            || bounded.contains_key(&value)
            || match graph.node(value).op {
                Op::Phi | Op::Int32Binary { .. } | Op::Int32WrappingBinary { .. } | Op::Uint32Min => true,
                // NB: The counters that on-stack replacement entries check.
                Op::CheckInt32 => !graph.osr_entries.is_empty(),
                _ => fixed_range(&graph.node(value).op).is_some(),
            }
    };
    arithmetic.retain(|(node, ..)| graph.node(*node).inputs.iter().all(|input| may_have_range(*input)));
    if checks.is_empty() && passing.is_empty() && shifts.is_empty() && arithmetic.is_empty() && jumps.is_empty() {
        return;
    }
    dominators.ensure_numbered(graph);
    let entering = entering_counters(graph, dominators, &phi_blocks, work);
    let mut ranges = Ranges {
        graph,
        dominators,
        phi_blocks: &phi_blocks,
        assumed: &entering,
        known: ZoneMap::new_in(work),
        depth: 0,
    };
    let implied = passing.len();
    passing.extend(checks.iter().copied().filter(|check| {
        let node = graph.node(*check);
        match (ranges.constant(node.inputs[1]), ranges.of(node.inputs[0])) {
            (Some(count), Some(index)) => index.min >= 0 && index.max < count,
            _ => false,
        }
    }));
    let scaled = ZoneVec::from_iter_in(
        shifts.iter().copied().filter_map(|(shift, block)| {
            ranges
                .unscaled(shift)
                .map(|(value, offset)| (shift, block, value, offset))
        }),
        work,
    );

    // NB: With the counts of the bounds checks that their operands' ranges
    //     rely on: those of `exact[i]` are `exact_counts[exact[i].1..exact[i].2]`.
    let mut exact = ZoneVec::new_in(work);
    let mut exact_counts = ZoneVec::new_in(work);
    for (node, block, position) in arithmetic.iter().copied() {
        let node_data = graph.node(node);
        let Op::Int32Binary { op } = node_data.op else {
            unreachable!("only int32 arithmetic is collected");
        };
        let start = exact_counts.len();
        // NB: Every dominating bounds check narrows the range of an
        //     operand further.
        let mut operand = |input: NodeId| {
            let mut range = ranges.of(input);
            let dominating = bounded.get(&graph.unrefined(input)).into_iter().flatten().filter(
                |(check_block, check_position, _)| {
                    if *check_block == block {
                        *check_position < position
                    } else {
                        dominators.dominates(*check_block, block)
                    }
                },
            );
            for (_, _, count) in dominating {
                let narrowed = ranges.below_count(range, *count);
                if narrowed.is_some() && narrowed != range {
                    exact_counts.push(*count);
                    range = narrowed;
                }
            }
            range
        };
        let operands = operand(node_data.inputs[0]).and_then(|lhs| Some((lhs, operand(node_data.inputs[1])?)));
        let is_exact = operands.is_some_and(|(lhs, rhs)| {
            // Only zero times a negative number produces -0. This rules out squares, too.
            let can_be_negative_zero = op == BinaryOp::Mul
                && node_data.inputs[0] != node_data.inputs[1]
                && ((lhs.min < 0 && rhs.contains(0)) || (rhs.min < 0 && lhs.contains(0)));
            let (min, max) = lhs.arithmetic(op, rhs);
            !can_be_negative_zero && Range::new(min, max).is_some()
        });
        if is_exact {
            exact.push((node, start, exact_counts.len()));
        } else {
            exact_counts.truncate(start);
        }
    }
    if passing.is_empty() && scaled.is_empty() && exact.is_empty() && jumps.is_empty() {
        return;
    }
    // NB: Only the entering counters that the removed checks, the
    //     rewritten shifts and the operations that stop checking for overflow
    //     relied on get checked where they enter.
    let mut guards = ZoneVec::new_in(work);
    if !entering.is_empty() {
        let mut used = ZoneBitSet::new_in(graph.nodes.len(), work);
        let mut visited = ZoneBitSet::new_in(graph.nodes.len(), work);
        let mut pending = ZoneVec::new_in(work);
        for check in &passing[implied..] {
            ranges.assumptions_of(graph.node(*check).inputs[0], &mut used, &mut visited, &mut pending);
        }
        for (shift, ..) in &scaled {
            ranges.assumptions_of(*shift, &mut used, &mut visited, &mut pending);
        }
        for (node, start, end) in &exact {
            ranges.assumptions_of(*node, &mut used, &mut visited, &mut pending);
            for count in &exact_counts[*start..*end] {
                ranges.assumptions_of(*count, &mut used, &mut visited, &mut pending);
            }
        }
        guards.extend(
            entering
                .iter()
                .filter(|(value, _)| used.contains(value.index()))
                .map(|(value, range)| (*value, range.max + 1)),
        );
    }

    // NB: The rounded counts are next to the counts, which are often outside
    //     of the loop that the checks are in.
    let mut limits: ZoneMap<NodeId, NodeId> = ZoneMap::new_in(work);
    for (check, count, size) in whole_groups.iter().copied() {
        let limit = match limits.get(&count) {
            Some(limit) => *limit,
            None => {
                let mask = graph.typed_constant(u64::from(size.wrapping_neg()), Repr::Int32);
                let op = Op::Int32Binary {
                    op: BinaryOp::BitwiseAnd,
                };
                let limit = graph.add(op, &[count, mask], Some(Repr::Int32));
                limits.insert(count, limit);
                limit
            }
        };
        graph.nodes[check.index()].inputs[1] = limit;
    }
    if !limits.is_empty() {
        for block in &mut graph.blocks {
            for position in (0..block.body.len()).rev() {
                if let Some(limit) = limits.get(&block.body[position]) {
                    block.body.insert(position + 1, *limit);
                }
            }
        }
    }

    let mut replacements = Replacements::new(graph, work);
    let mut removed = ZoneBitSet::new_in(graph.nodes.len(), work);
    for check in passing.iter().copied() {
        replacements.replace(check, graph.node(check).inputs[0]);
        removed.insert(check.index());
    }
    let mut guard_nodes = ZoneVec::new_in(work);
    for (value, bound) in guards.iter().copied() {
        let count = graph.typed_constant(u64::from((bound as i32).cast_unsigned()), Repr::Int32);
        let frame_state = graph.node(value).frame_state;
        let guard = graph.add_node(Node {
            op: Op::CheckBounds,
            inputs: graph.list(&[value, count]),
            repr: Some(Repr::Int32),
            frame_state,
        });
        let block = graph
            .blocks
            .iter()
            .position(|block| block.body.contains(&value))
            .expect("values are in their blocks");
        let body = &mut graph.blocks[block].body;
        let position = body
            .iter()
            .position(|node| *node == value)
            .expect("the block has the value");
        body.insert(position + 1, guard);
        replacements.replace(value, guard);
        guard_nodes.push((guard, value));
    }
    for (shift, block, value, offset) in scaled.iter().copied() {
        let replacement = if offset == 0 {
            value
        } else {
            let offset = graph.typed_constant(u64::from((offset as i32).cast_unsigned()), Repr::Int32);
            let sum = graph.add(
                Op::Int32WrappingBinary { op: BinaryOp::Add },
                &[value, offset],
                Some(Repr::Int32),
            );
            let body = &mut graph.blocks[block.index()].body;
            let position = body
                .iter()
                .position(|node| *node == shift)
                .expect("nodes are in their blocks");
            body.insert(position, sum);
            sum
        };
        replacements.replace(shift, replacement);
        removed.insert(shift.index());
    }
    for (node, ..) in exact.iter().copied() {
        super::edit::make_wrapping(graph, node);
    }
    replacements.apply(graph);
    // NB: The guards check the values they replace.
    for (guard, value) in guard_nodes.iter().copied() {
        graph.nodes[guard.index()].inputs[0] = value;
    }
    super::edit::remove_body_nodes(graph, &removed);
    if !jumps.is_empty() {
        for &(control, target) in &jumps {
            super::edit::make_jump(graph, control, target);
        }
        super::edit::clean_up_control_flow(graph, work);
        dominators.compute(graph);
    }
}
