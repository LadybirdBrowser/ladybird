/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Escape analysis and scalar replacement of allocations.
//!
//! An object an `AllocateObject` makes, or a closure an `AllocateFunction`
//! makes, escapes when anything could see it
//! besides accesses of its named properties: when it is stored into the
//! frame or into an object that escapes, passed to anything but property
//! accesses and checks (an operand of a slow path or a call included),
//! passed to an inlined call whose legacy `arguments` code it runs can read
//! where no `AssumeLegacyArgumentsUnread` follows, or where code read them
//! before (`ExitKind::LegacyArgumentsRead`), or merged in a phi. An object
//! that does not escape is never allocated: its properties become SSA
//! values, initialized to `undefined`. Stores update them, loads become the
//! value stored last, checks of the object (whose shape is known) go away,
//! and where paths merge, phis merge the values.
//!
//! Frame states only reach the frame when compiled code leaves: at exits,
//! and when slow paths and calls do not continue in compiled code (see
//! `SiteKind::Leave`). Frame states that need the object refer to an
//! `Op::VirtualObject` with the values its properties have there, and the
//! runtime creates it then. So does code that reads it through legacy
//! `arguments`, after which compiled code leaves at the next
//! `AssumeLegacyArgumentsUnread` (see that).
//!
//! Values stored into an object that does not escape do not escape by being
//! stored there, so nested objects (an options bag holding a location
//! object, say) go away together. But where paths merge the property that
//! holds one in a phi, the object escapes and the pass starts over: a phi
//! of objects that are never allocated cannot be the value of a property
//! of a virtual object.
//!
//! An array literal (an `AllocateArray` with at most `MAX_ARRAY_ELEMENTS`
//! elements) is replaced like an object, with its elements as its properties,
//! if code only reads its length and its elements at constant indices.
//!
//! A closure escapes when anything but a frame state refers to it: the frame
//! of an inlined call of it, which has its environments as the inputs of the
//! `AllocateFunction` (see `GraphBuilder::frame_field()`), needs no more. It
//! escapes where frame states that refer to it are published with their
//! headers too (see `codegen::lowering_info::LoweringInfo::publishes_frames`),
//! since only the runtime could write them, every time. Calls without the
//! frames of inlined calls (see `Op::CallDirect`) leave those frames to stack
//! walks, which would show a closure created for them as the legacy caller
//! of the callee, so closures that would be one escape at those too.

use super::edit;
use super::edit::Replacements;
use crate::code::ExitKind;
use crate::code::Repr;
use crate::codegen::lowering_info::lowering_info;
use crate::ir::Block;
use crate::ir::BlockId;
use crate::ir::FrameState;
use crate::ir::FrameStateId;
use crate::ir::Graph;
use crate::ir::NodeId;
use crate::ir::Op;
use crate::ir::VirtualObjectKind;
use crate::ir::value;
use crate::snapshot::CellId;
use crate::snapshot::SampleSlot;
use ak::Zone;
use ak::ZoneBitSet;
use ak::ZoneMap;
use ak::ZoneSet;
use ak::ZoneVec;

/// The most elements of an array that may be replaced. Every frame state that needs the array lists all of them.
const MAX_ARRAY_ELEMENTS: u32 = 16;

/// The shape and property count each object has at some point, which
/// `AddNamed` nodes change.
/// The shape of a candidate: that of an object, or for a closure, the slot of the sample it is a copy of. Arrays have
/// their elements as properties, and keep their length.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ObjectShape {
    Object(CellId),
    Closure(SampleSlot),
    Array,
}

type Shapes<'w> = ZoneMap<'w, NodeId, (ObjectShape, u32)>;

/// The analysis of one graph.
struct Analysis<'w> {
    /// The allocations that may be replaced.
    candidates: ZoneSet<'w, NodeId>,
    /// The candidates that are closures.
    closures: ZoneSet<'w, NodeId>,
    /// For every value that is a candidate or stands for one (a candidate
    /// with empty values made undefined, or its cell address): the candidate.
    roots: &'w [Option<NodeId>],
    escaped: ZoneBitSet<'w>,
    /// Whether an object that does not escape is stored into another one.
    has_nested_objects: bool,
}

impl Analysis<'_> {
    fn root(&self, value: NodeId) -> Option<NodeId> {
        // Replacement can introduce nodes after the analysis.
        self.roots.get(value.index()).copied().flatten()
    }
}

/// Whether `op` allocates something this pass may replace.
fn is_candidate(op: &Op) -> bool {
    match op {
        Op::AllocateObject { .. } | Op::AllocateFunction { .. } => true,
        Op::AllocateArray { count, shared } => shared.is_none() && *count <= MAX_ARRAY_ELEMENTS,
        _ => false,
    }
}

/// The element at the constant index in input 1 of `node`, an access of the elements of an array with `count` elements,
/// if it has that element.
fn constant_element(graph: &Graph, node: NodeId, count: u32) -> Option<u32> {
    let index = u32::try_from(graph.int32_constant(graph.node(node).inputs[1])?).ok()?;
    (index < count).then_some(index)
}

fn placed_nodes<'w>(graph: &Graph, work: &'w Zone) -> ZoneVec<'w, NodeId> {
    ZoneVec::from_iter_in(graph.blocks.iter().flat_map(Block::nodes), work)
}

fn analyze<'w>(graph: &Graph, work: &'w Zone, placed: &[NodeId], escaping: &[NodeId]) -> Analysis<'w> {
    let mut candidates = ZoneSet::new_in(work);
    let mut closures = ZoneSet::new_in(work);
    let roots = work.alloc_slice_fill(graph.nodes.len(), None);
    for node in placed {
        let op = &graph.node(*node).op;
        if !is_candidate(op) {
            continue;
        }
        if matches!(op, Op::AllocateFunction { .. }) {
            closures.insert(*node);
        }
        candidates.insert(*node);
        roots[node.index()] = Some(*node);
    }
    let mut escaped = ZoneBitSet::new_in(graph.nodes.len(), work);
    for object in escaping {
        escaped.insert(object.index());
    }
    if candidates.is_empty() {
        return Analysis {
            candidates,
            closures,
            roots,
            escaped,
            has_nested_objects: false,
        };
    }

    // Values that stand for a candidate. They are defined after it, so one
    // walk in block order finds them.
    let mut changed = true;
    while changed {
        changed = false;
        for node in placed {
            let data = graph.node(*node);
            let stands_for_input = matches!(data.op, Op::EmptyToUndefined | Op::CellAddress)
                || data.op.refined_input() == Some(0) && data.repr.is_some();
            if !stands_for_input || roots[node.index()].is_some() {
                continue;
            }
            if let Some(root) = roots[data.inputs[0].index()] {
                roots[node.index()] = Some(root);
                changed = true;
            }
        }
    }

    // Only an inlined call to a non-strict function can expose these
    // arguments. Avoid looking up which nodes can run code otherwise.
    let has_legacy_arguments = graph
        .frame_states
        .iter()
        .any(|frame| !frame.legacy_arguments.is_empty());
    let guarded = ZoneSet::from_iter_in(
        graph
            .legacy_arguments_guards
            .iter()
            .flat_map(|(_, nodes)| nodes.iter().copied()),
        work,
    );
    let read_before = ZoneSet::from_iter_in(
        graph
            .exit_sites
            .iter()
            .filter(|(_, _, kind)| *kind == ExitKind::LegacyArgumentsRead)
            .map(|(executable, pc, _)| (*executable, *pc)),
        work,
    );

    // NB: Only closures escape from frame states.
    for node in placed.iter().filter(|_| !closures.is_empty()) {
        let data = graph.node(*node);
        let Some(frame_state) = data.frame_state else {
            continue;
        };
        let is_published = graph.frame_state(frame_state).parent.is_some() && lowering_info(data).publishes_frames;
        let is_call_without_frames = matches!(
            data.op,
            Op::CallDirect { inlined_frame_bytes, .. }
                | Op::CallNative { inlined_frame_bytes, .. }
                | Op::CallNativeAccessor { inlined_frame_bytes, .. }
                if inlined_frame_bytes != 0
        );
        if !is_published && !is_call_without_frames {
            continue;
        }
        for value in frame_state_values(graph, frame_state) {
            let Some(root) = roots[value.index()].filter(|root| closures.contains(root)) else {
                continue;
            };
            let legacy_caller = matches!(
                graph.node(root).op,
                Op::AllocateFunction {
                    legacy_caller: true,
                    ..
                }
            );
            if is_published || legacy_caller {
                escaped.insert(root.index());
            }
        }
    }

    // Values stored into candidates: (value's candidate, the candidate it is stored into).
    let mut stored_into = ZoneVec::new_in(work);
    // Loads of properties of candidates, as (candidate, offset).
    let mut loaded = ZoneVec::new_in(work);

    visit_with_shapes(graph, work, roots, &mut escaped, |node, shapes, escaped| {
        let data = graph.node(node);
        if let Op::LoadNamed { offset, .. } = data.op
            && let Some(root) = roots[data.inputs[0].index()]
        {
            loaded.push((root, offset));
        }
        for (index, input) in data.inputs.iter().enumerate() {
            let Some(root) = roots[input.index()] else {
                continue;
            };
            // NB: Every use of a candidate is where it has a known shape.
            let Some((shape, count)) = shapes.get(&root).copied() else {
                escaped.insert(root.index());
                continue;
            };
            // NB: Closures have no properties that this pass knows.
            if closures.contains(&root) {
                if !matches!(data.op, Op::EmptyToUndefined | Op::CellAddress | Op::CheckObject) {
                    escaped.insert(root.index());
                }
                continue;
            }
            if shape == ObjectShape::Array {
                let accesses_array = match data.op {
                    Op::EmptyToUndefined
                    | Op::CellAddress
                    | Op::CheckObject
                    | Op::CheckArray
                    | Op::LoadElementsLength
                    | Op::LoadElementsCapacity => true,
                    Op::InitializeElement { index: element } if index == 0 => element < count,
                    Op::LoadElementAt { .. } => match constant_element(graph, node, count) {
                        Some(element) => {
                            loaded.push((root, element));
                            true
                        }
                        None => false,
                    },
                    _ => false,
                };
                if accesses_array {
                    continue;
                }
            }
            let accesses_object = match &data.op {
                Op::EmptyToUndefined | Op::CellAddress | Op::CheckObject => true,
                Op::LoadNamed { offset, .. } => *offset < count,
                Op::CheckShape { shapes } => shapes
                    .iter()
                    .any(|check| ObjectShape::Object(check.shape) == shape && check.dictionary_generation.is_none()),
                Op::InitializeNamed { offset } | Op::StoreNamed { offset, .. } if index != 1 => *offset < count,
                Op::AddNamed { offset, .. } if index != 1 => *offset == count,
                Op::InitializeNamed { offset } | Op::StoreNamed { offset, .. } | Op::AddNamed { offset, .. } => {
                    stored_into.push((root, roots[data.inputs[0].index()], *offset));
                    true
                }
                Op::InitializeElement { index: element } if index == 1 => {
                    stored_into.push((root, roots[data.inputs[0].index()], *element));
                    true
                }
                _ => false,
            };
            if !accesses_object {
                escaped.insert(root.index());
            }
        }
        if let Some(frame_state) = data.frame_state {
            // A call can read a virtual object through legacy `arguments`.
            // The runtime materializes it on demand where we guard against
            // that (see `Op::AssumeLegacyArgumentsUnread`). Keep it allocated
            // where there is no guard or an earlier read already took place.
            if has_legacy_arguments {
                let allocated_in = |frame_state: &FrameState| {
                    !guarded.contains(&node) || read_before.contains(&(frame_state.executable, frame_state.pc))
                };
                for value in graph.legacy_argument_values_read_by(node, allocated_in) {
                    if let Some(root) = roots[value.index()] {
                        escaped.insert(root.index());
                    }
                }
            }

            // An exit describes the object with the shape it has here. It
            // escapes where that shape is unknown, for example at a loop
            // header reached only by a back edge.
            for value in frame_state_values(graph, frame_state) {
                if let Some(root) = roots[value.index()]
                    && !shapes.contains_key(&root)
                {
                    escaped.insert(root.index());
                }
            }
        }
    });

    // An object stored into one that escapes escapes too. So does one stored
    // into a property that is loaded, which makes its value another value
    // standing for the object.
    // FIXME: Track the objects loaded properties may hold, for objects
    //        nested in others that are read.
    let mut changed = true;
    while changed {
        changed = false;
        for (value, target, offset) in &stored_into {
            let target_escapes =
                target.is_none_or(|target| escaped.contains(target.index()) || loaded.contains(&(target, *offset)));
            if target_escapes && !escaped.contains(value.index()) {
                escaped.insert(value.index());
                changed = true;
            }
        }
    }
    let has_nested_objects = stored_into
        .iter()
        .any(|(value, target, _)| target.is_some() && !escaped.contains(value.index()));
    Analysis {
        candidates,
        closures,
        roots,
        escaped,
        has_nested_objects,
    }
}

/// Merges the shapes objects have at the ends of a block's predecessors:
/// objects whose shapes differ between paths escape, and objects missing on
/// a path are not defined after the merge.
fn merge_shapes<'a, 'w: 'a>(
    mut exits: impl Iterator<Item = &'a Shapes<'w>> + Clone,
    escaped: &mut ZoneBitSet,
    work: &'w Zone,
) -> Shapes<'w> {
    let Some(first) = exits.next() else {
        return Shapes::new_in(work);
    };
    let mut merged = Shapes::with_capacity_in(first.len(), work);
    for (object, shape) in first.iter() {
        let mut kept = true;
        for exit in exits.clone() {
            match exit.get(object) {
                Some(other) if other == shape => {}
                Some(_) => {
                    escaped.insert(object.index());
                    kept = false;
                    break;
                }
                None => {
                    kept = false;
                    break;
                }
            }
        }
        if kept {
            merged.insert(*object, *shape);
        }
    }
    merged
}

/// Visit each node with the shapes known just before it. This lets us
/// check all uses, including those in frame states, as we compute the shapes.
/// Objects with different shapes on paths that join, or around a loop, escape.
fn visit_with_shapes(
    graph: &Graph,
    work: &Zone,
    roots: &[Option<NodeId>],
    escaped: &mut ZoneBitSet,
    mut visit: impl FnMut(NodeId, &Shapes, &mut ZoneBitSet),
) {
    let mut exits: ZoneVec<Shapes> = ZoneVec::with_capacity_in(graph.blocks.len(), work);
    let mut entries = ZoneVec::new_in(work);
    for (index, block) in graph.blocks.iter().enumerate() {
        let forward = block
            .predecessors
            .iter()
            .filter(|predecessor| predecessor.index() < index)
            .map(|predecessor| &exits[predecessor.index()]);
        let mut shapes = merge_shapes(forward, escaped, work);
        // Save the shapes on entry only where we still have to check
        // them against the shapes on a back edge.
        if !shapes.is_empty()
            && block
                .predecessors
                .iter()
                .any(|predecessor| predecessor.index() >= index)
        {
            entries.push((index, shapes.clone()));
        }
        for node in block.nodes() {
            let data = graph.node(node);
            visit(node, &shapes, escaped);
            match data.op {
                Op::AllocateObject {
                    shape, property_count, ..
                } => {
                    shapes.insert(node, (ObjectShape::Object(shape), property_count));
                }
                // NB: A closure has one shape, and no properties that this pass knows.
                Op::AllocateFunction { sample_slot, .. } => {
                    shapes.insert(node, (ObjectShape::Closure(sample_slot), 0));
                }
                Op::AllocateArray { count, .. } => {
                    shapes.insert(node, (ObjectShape::Array, count));
                }
                Op::AddNamed {
                    shape, property_count, ..
                } => {
                    if let Some(root) = roots[data.inputs[0].index()] {
                        shapes.insert(root, (ObjectShape::Object(shape), property_count));
                    }
                }
                _ => {}
            }
        }
        exits.push(shapes);
    }
    for (index, entry) in entries {
        for predecessor in graph.blocks[index]
            .predecessors
            .iter()
            .filter(|predecessor| predecessor.index() >= index)
        {
            let exit = &exits[predecessor.index()];
            for (object, shape) in entry.iter() {
                if exit.get(object).is_some_and(|other| other != shape) {
                    escaped.insert(object.index());
                }
            }
        }
    }
}

/// The values the frame states in the chain `frame_state` starts refer to.
fn frame_state_values<'g>(graph: &'g Graph, frame_state: FrameStateId) -> impl Iterator<Item = NodeId> + 'g {
    graph
        .frame_state_chain(frame_state)
        .flat_map(|id| graph.frame_state(id).values.iter().map(|(_, value)| *value))
}

/// The value of each property of each replaced object at one point.
type Properties<'w> = ZoneMap<'w, (NodeId, u32), NodeId>;

/// Whether we replaced any objects or resolved any legacy arguments guards.
pub fn run(graph: &mut Graph, work: &Zone, steps: &mut [Zone; 2]) -> bool {
    let mut changed = !graph.legacy_arguments_guards.is_empty();
    let has_allocations = graph
        .blocks
        .iter()
        .any(|block| block.body.iter().any(|node| is_candidate(&graph.node(*node).op)));
    if has_allocations {
        let [step, _] = steps;
        let placed = placed_nodes(graph, work);
        let mut escaping = ZoneVec::new_in(work);
        loop {
            // NB: Each trial makes an analysis and a copy of the graph, which go when it ends.
            let done = step.scope(|step| {
                let analysis = analyze(graph, step, &placed, &escaping);
                if analysis
                    .candidates
                    .iter()
                    .all(|candidate| analysis.escaped.contains(candidate.index()))
                {
                    return true;
                }
                // NB: Only objects stored into others can be values of phis of
                //     properties.
                if !analysis.has_nested_objects {
                    replace_objects(graph, &analysis, step)
                        .expect("objects not stored into others merge in no phi of properties");
                    changed = true;
                    return true;
                }
                // NB: A trial leaves the graph half edited where it fails, so it edits a copy, and the graph gets the
                //     same edits where it works.
                let mut copy = graph.clone_in(step);
                match replace_objects(&mut copy, &analysis, step) {
                    Ok(()) => {
                        replace_objects(graph, &analysis, step).expect("the edits of a copy of the graph worked");
                        changed = true;
                        true
                    }
                    Err(objects) => {
                        escaping.extend_from_slice(objects);
                        false
                    }
                }
            });
            if done {
                break;
            }
        }
    }
    resolve_legacy_arguments_guards(graph, work);
    changed
}

/// Makes the `AssumeLegacyArgumentsUnread` nodes after nodes whose code may
/// read objects the code never allocated through legacy `arguments` (see
/// `Graph::defers_legacy_argument_objects()`) `AssumeValid` nodes, and
/// removes the others.
fn resolve_legacy_arguments_guards(graph: &mut Graph, work: &Zone) {
    if graph.legacy_arguments_guards.is_empty() {
        return;
    }
    let mut placed = ZoneBitSet::new_in(graph.nodes.len(), work);
    for node in placed_nodes(graph, work) {
        placed.insert(node.index());
    }
    let mut removed = ZoneBitSet::new_in(graph.nodes.len(), work);
    for (guard, nodes) in graph.legacy_arguments_guards.take() {
        let needed = nodes
            .iter()
            .any(|node| placed.contains(node.index()) && graph.defers_legacy_argument_objects(*node));
        if needed {
            graph.nodes[guard.index()].op = Op::AssumeValid;
        } else {
            removed.insert(guard.index());
        }
    }
    edit::remove_body_nodes(graph, &removed);
}

/// Lists that `virtualize_frame_state()` uses for each frame state, which it
/// empties when it is done with them.
struct Scratch<'w> {
    /// A frame state chain, innermost frame first.
    chain: ZoneVec<'w, FrameStateId>,
    /// The virtual object of each replaced object, made once for a point.
    objects: ZoneMap<'w, NodeId, NodeId>,
    /// The virtual objects whose inputs are their properties.
    filled: ZoneVec<'w, NodeId>,
    inputs: ZoneVec<'w, NodeId>,
}

/// Replaces the objects of `analysis` that do not escape. Fails with the
/// replaced objects that would be the values of phis of properties where
/// paths merge, which must escape instead, leaving `graph` half edited.
fn replace_objects<'w>(graph: &mut Graph, analysis: &Analysis, work: &'w Zone) -> Result<(), &'w [NodeId]> {
    let is_replaced = |value: NodeId| {
        analysis
            .root(value)
            .is_some_and(|root| !analysis.escaped.contains(root.index()))
    };

    let undefined = graph.constant(value::UNDEFINED);
    let mut replacements = Replacements::new(graph, work);
    let mut removed = ZoneBitSet::new_in(graph.nodes.len(), work);
    let block_count = graph.blocks.len();
    let mut exit_properties: ZoneVec<Option<Properties>> = ZoneVec::from_iter_in((0..block_count).map(|_| None), work);
    let mut exit_shapes: ZoneVec<Option<Shapes>> = ZoneVec::from_iter_in((0..block_count).map(|_| None), work);
    // Loop header phis whose inputs along back edges are filled in last:
    // (phi, block, property).
    let mut pending_phis: ZoneVec<(NodeId, BlockId, (NodeId, u32))> = ZoneVec::new_in(work);
    // Replaced objects that would be values of those phis.
    let mut conflicts: ZoneVec<NodeId> = ZoneVec::new_in(work);
    let mut predecessors = ZoneVec::new_in(work);
    let mut values = ZoneVec::new_in(work);
    let mut nodes = ZoneVec::new_in(work);
    let mut scratch = Scratch {
        chain: ZoneVec::new_in(work),
        objects: ZoneMap::new_in(work),
        filled: ZoneVec::new_in(work),
        inputs: ZoneVec::new_in(work),
    };

    for block_index in 0..block_count {
        let block = BlockId::from_index(block_index);
        predecessors.assign(&graph.block(block).predecessors);
        let mut forward = predecessors
            .iter()
            .filter(|predecessor| predecessor.index() < block_index)
            .copied();
        let first = forward.next();
        let forward_count = forward.count() + usize::from(first.is_some());
        let mut properties = Properties::new_in(work);
        // NB: Replaced objects have the same shape on every path.
        let mut shapes = first
            .and_then(|first| exit_shapes[first.index()].clone())
            .unwrap_or_else(|| Shapes::new_in(work));
        if let Some(first) = first
            && let Some(first_properties) = exit_properties[first.index()].as_ref()
        {
            let has_back_edges = forward_count < predecessors.len();
            for (key, first_value) in first_properties.iter() {
                let (key, first_value) = (*key, *first_value);
                values.clear();
                let mut defined = true;
                for predecessor in &predecessors {
                    let value = if predecessor.index() < block_index {
                        exit_properties[predecessor.index()]
                            .as_ref()
                            .and_then(|exit| exit.get(&key).copied())
                    } else {
                        Some(first_value)
                    };
                    match value {
                        Some(value) => values.push(value),
                        None => {
                            defined = false;
                            break;
                        }
                    }
                }
                // NB: An object missing on a path is not defined there, so
                //     nothing after the merge uses it.
                if !defined {
                    continue;
                }
                if !has_back_edges && values.iter().all(|value| *value == first_value) {
                    properties.insert(key, first_value);
                    continue;
                }
                conflicts.extend(
                    values
                        .iter()
                        .map(|value| replacements.resolve(*value))
                        .filter(|value| is_replaced(*value))
                        .filter_map(|value| analysis.root(value)),
                );
                let phi = graph.add(Op::Phi, &values, Some(Repr::Tagged));
                graph.blocks[block_index].phis.push(phi);
                if has_back_edges {
                    pending_phis.push((phi, block, key));
                }
                properties.insert(key, phi);
            }
        }

        nodes.clear();
        nodes.extend(
            graph
                .block(block)
                .body
                .iter()
                .chain(&graph.block(block).control)
                .copied(),
        );
        for node in &nodes {
            let node = *node;
            let data = graph.node(node);
            let (node_op, first_input, second_input, node_repr, node_frame_state) = (
                data.op.clone(),
                data.inputs.first().copied(),
                data.inputs.get(1).copied(),
                data.repr,
                data.frame_state,
            );
            let second_input = || second_input.expect("stores have a value");
            if let Some(frame_state) = node_frame_state {
                let new_frame_state = virtualize_frame_state(
                    graph,
                    analysis,
                    (&is_replaced, &replacements),
                    (&properties, &shapes),
                    frame_state,
                    &mut scratch,
                );
                graph.nodes[node.index()].frame_state = new_frame_state.or(node_frame_state);
            }
            let object = first_input.filter(|object| is_replaced(*object));
            match node_op {
                Op::AllocateObject {
                    shape, property_count, ..
                } if is_replaced(node) => {
                    for offset in 0..property_count {
                        properties.insert((node, offset), undefined);
                    }
                    shapes.insert(node, (ObjectShape::Object(shape), property_count));
                    removed.insert(node.index());
                }
                Op::AllocateFunction { sample_slot, .. } if is_replaced(node) => {
                    shapes.insert(node, (ObjectShape::Closure(sample_slot), 0));
                    removed.insert(node.index());
                }
                Op::AllocateArray { count, .. } if is_replaced(node) => {
                    for element in 0..count {
                        properties.insert((node, element), undefined);
                    }
                    shapes.insert(node, (ObjectShape::Array, count));
                    removed.insert(node.index());
                }
                Op::InitializeElement { index } if object.is_some() => {
                    let root = analysis
                        .root(object.expect("checked"))
                        .expect("replaced objects have roots");
                    properties.insert((root, index), replacements.resolve(second_input()));
                    removed.insert(node.index());
                }
                Op::LoadElementAt { .. } if object.is_some() => {
                    let root = analysis
                        .root(object.expect("checked"))
                        .expect("replaced objects have roots");
                    let (_, count) = *shapes.get(&root).expect("replaced objects have shapes");
                    let element = constant_element(graph, node, count).expect("replaced arrays have the element");
                    let value = *properties
                        .get(&(root, element))
                        .expect("replaced objects have every property");
                    replacements.replace(node, value);
                    removed.insert(node.index());
                }
                // NB: The capacity only bounds indices, and indices are below the length too.
                Op::LoadElementsLength | Op::LoadElementsCapacity if object.is_some() => {
                    let root = analysis
                        .root(object.expect("checked"))
                        .expect("replaced objects have roots");
                    let (_, count) = *shapes.get(&root).expect("replaced objects have shapes");
                    let count = graph.typed_constant(u64::from(count), Repr::Int32);
                    replacements.replace(node, count);
                    removed.insert(node.index());
                }
                // NB: No later pass folds the bounds checks of the replaced arrays.
                Op::Uint32Min => {
                    let inputs = [first_input.expect("a minimum has inputs"), second_input()];
                    let [lhs, rhs] = inputs.map(|input| replacements.resolve(input));
                    if lhs == rhs {
                        replacements.replace(node, lhs);
                        removed.insert(node.index());
                    }
                }
                Op::CheckBounds => {
                    let index = replacements.resolve(first_input.expect("a check has inputs"));
                    let bound = graph.int32_constant(replacements.resolve(second_input()));
                    if let (Some(constant), Some(bound)) = (graph.int32_constant(index), bound)
                        && (0..bound).contains(&constant)
                    {
                        replacements.replace(node, index);
                        removed.insert(node.index());
                    }
                }
                Op::AddNamed {
                    offset,
                    shape,
                    property_count,
                } if object.is_some() => {
                    let root = analysis
                        .root(object.expect("checked"))
                        .expect("replaced objects have roots");
                    properties.insert((root, offset), replacements.resolve(second_input()));
                    shapes.insert(root, (ObjectShape::Object(shape), property_count));
                    removed.insert(node.index());
                }
                Op::InitializeNamed { offset } | Op::StoreNamed { offset, .. } if object.is_some() => {
                    let root = analysis
                        .root(object.expect("checked"))
                        .expect("replaced objects have roots");
                    properties.insert((root, offset), replacements.resolve(second_input()));
                    removed.insert(node.index());
                }
                Op::LoadNamed { offset, .. } if object.is_some() => {
                    let root = analysis
                        .root(object.expect("checked"))
                        .expect("replaced objects have roots");
                    let value = properties.get(&(root, offset)).copied().unwrap_or(undefined);
                    replacements.replace(node, value);
                    removed.insert(node.index());
                }
                Op::CheckShape { .. } | Op::CheckObject | Op::CheckArray | Op::EmptyToUndefined | Op::CellAddress
                    if object.is_some() =>
                {
                    // NB: What a removed check refined is the object itself.
                    if node_op.refined_input().is_some() && node_repr.is_some() {
                        replacements.replace(node, object.expect("checked"));
                    }
                    removed.insert(node.index());
                }
                _ => {}
            }
        }
        exit_properties[block_index] = Some(properties);
        exit_shapes[block_index] = Some(shapes);
    }

    for (phi, block, key) in pending_phis.drain_all() {
        predecessors.assign(&graph.block(block).predecessors);
        for (index, predecessor) in predecessors.iter().enumerate() {
            if predecessor.index() < block.index() {
                continue;
            }
            // NB: A path that does not define the object leaves the phi's
            //     value as it is.
            let value = exit_properties[predecessor.index()]
                .as_ref()
                .and_then(|exit| exit.get(&key).copied())
                .unwrap_or(phi);
            let value = replacements.resolve(value);
            if is_replaced(value) {
                conflicts.extend(analysis.root(value));
            }
            graph.nodes[phi.index()].inputs[index] = value;
        }
    }

    if !conflicts.is_empty() {
        conflicts.sort_unstable();
        conflicts.dedup();
        return Err(conflicts.into_slice());
    }
    replacements.apply(graph);
    edit::remove_body_nodes(graph, &removed);
    edit::remove_trivial_phis(graph, work);
    Ok(())
}

/// A copy of the frame state chain `frame_state` with the objects that were
/// replaced made virtual objects with the shapes and property values they
/// have there, or `None` if it refers to no such object.
fn virtualize_frame_state(
    graph: &mut Graph,
    analysis: &Analysis,
    (is_replaced, replacements): (&dyn Fn(NodeId) -> bool, &Replacements),
    (properties, shapes): (&Properties, &Shapes),
    frame_state: FrameStateId,
    scratch: &mut Scratch,
) -> Option<FrameStateId> {
    let refers_to_replaced = graph.frame_state_chain(frame_state).any(|id| {
        graph
            .frame_state(id)
            .values
            .iter()
            .any(|(_, value)| is_replaced(replacements.resolve(*value)))
    });
    if !refers_to_replaced {
        return None;
    }
    let Scratch {
        chain,
        objects,
        filled,
        inputs,
    } = scratch;
    chain.clear();
    chain.extend(graph.frame_state_chain(frame_state));
    objects.clear();
    filled.clear();
    // The virtual object of each replaced object, made once for this point.
    let virtual_object = |graph: &mut Graph, objects: &mut ZoneMap<NodeId, NodeId>, value: NodeId| -> NodeId {
        let value = replacements.resolve(value);
        if !is_replaced(value) {
            return value;
        }
        let root = analysis.root(value).expect("replaced objects have roots");
        if let Some(object) = objects.get(&root) {
            return *object;
        }
        let (shape, _) = *shapes.get(&root).expect("replaced objects have shapes");
        let kind = match shape {
            ObjectShape::Closure(sample_slot) => VirtualObjectKind::Closure { sample_slot },
            ObjectShape::Object(shape) => VirtualObjectKind::Object { shape },
            ObjectShape::Array => VirtualObjectKind::Array,
        };
        let object = graph.add(Op::VirtualObject { kind, allocation: root }, &[], Some(Repr::Tagged));
        objects.insert(root, object);
        object
    };
    let mut parent = None;
    for id in chain.iter().rev() {
        let mut copy = graph.frame_state(*id).clone();
        for (_, value) in &mut copy.values {
            *value = virtual_object(graph, objects, *value);
        }
        copy.parent = parent;
        parent = Some(graph.add_frame_state(copy));
    }
    // The properties of the virtual objects, which may be virtual objects
    // themselves.
    loop {
        let Some((root, object)) = objects
            .iter()
            .map(|(root, object)| (*root, *object))
            .find(|(_, object)| !filled.contains(object))
        else {
            break;
        };
        filled.push(object);
        inputs.clear();
        // NB: The environments of a closure are what its allocation had.
        if analysis.closures.contains(&root) {
            inputs.extend(graph.node(root).inputs.iter().map(|input| replacements.resolve(*input)));
            graph.nodes[object.index()].inputs.assign(inputs);
            continue;
        }
        let (_, property_count) = *shapes.get(&root).expect("replaced objects have shapes");
        for offset in 0..property_count {
            let property = properties
                .get(&(root, offset))
                .copied()
                .expect("replaced objects have every property");
            let value = virtual_object(graph, objects, property);
            inputs.push(value);
        }
        graph.nodes[object.index()].inputs.assign(inputs);
    }
    parent
}
