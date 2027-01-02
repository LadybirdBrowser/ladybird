/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::dominators::Dominators;
use super::verify::verify_with;
use crate::code::Repr;
use crate::ir::Block;
use crate::ir::BlockId;
use crate::ir::BranchCondition;
use crate::ir::Graph;
use crate::ir::Node;
use crate::ir::NodeId;
use crate::ir::Op;

/// The violated invariants of `graph`, one on each line (see `verify_with()`).
fn verify(graph: &Graph) -> Result<(), String> {
    verify_with(graph, &crate::test_work()).map_err(|errors| errors.to_string())
}

fn run_with_dominators(pass: super::DominatorPass, graph: &mut Graph) {
    let work = crate::test_zone();
    pass(graph, work, &mut Dominators::new_in(work));
}

fn node<'z>(graph: &mut Graph<'z>, op: Op<'z>, inputs: Vec<NodeId>, repr: Option<Repr>) -> NodeId {
    graph.add_node(Node {
        op,
        inputs: graph.list(&inputs),
        repr,
        frame_state: None,
    })
}

/// A diamond: b0 branches to b1 and b2, which join in b3 with a phi of the
/// values they load.
fn diamond() -> (Graph<'static>, NodeId) {
    let mut graph = Graph::default();
    for predecessors in [vec![], vec![BlockId(0)], vec![BlockId(0)], vec![BlockId(1), BlockId(2)]] {
        graph.add_block(Block {
            predecessors: graph.list(&predecessors),
            ..Block::default()
        });
    }
    let condition = node(&mut graph, Op::LoadSlot { slot: 0 }, vec![], Some(Repr::Tagged));
    let branch = node(
        &mut graph,
        Op::Branch {
            condition: BranchCondition::Undefined,
            if_true: BlockId(1),
            if_false: BlockId(2),
        },
        vec![condition],
        None,
    );
    graph.blocks[0].body.push(condition);
    graph.blocks[0].control = Some(branch);
    let mut loads = Vec::new();
    for block in 1..3 {
        let load = node(&mut graph, Op::LoadSlot { slot: block }, vec![], Some(Repr::Tagged));
        let jump = node(&mut graph, Op::Jump { target: BlockId(3) }, vec![], None);
        graph.blocks[block as usize].body.push(load);
        graph.blocks[block as usize].control = Some(jump);
        loads.push(load);
    }
    let phi = node(&mut graph, Op::Phi, loads, Some(Repr::Tagged));
    let ret = node(&mut graph, Op::Return, vec![phi], None);
    graph.blocks[3].phis.push(phi);
    graph.blocks[3].control = Some(ret);
    (graph, condition)
}

#[test]
fn dominators_of_a_diamond() {
    let (graph, _) = diamond();
    let dominators = Dominators::of(&graph, crate::test_zone());
    assert_eq!(dominators.idom(BlockId(0)), None);
    assert_eq!(dominators.idom(BlockId(1)), Some(BlockId(0)));
    assert_eq!(dominators.idom(BlockId(3)), Some(BlockId(0)));
    assert!(dominators.dominates(BlockId(0), BlockId(3)));
    assert!(!dominators.dominates(BlockId(1), BlockId(3)));
    assert!(dominators.dominates(BlockId(3), BlockId(3)));
}

#[test]
fn object_checks_reach_single_predecessor_blocks_but_not_joins() {
    let (mut graph, _) = diamond();
    let object = graph.add(Op::LoadSlot { slot: 3 }, &[], Some(Repr::Tagged));
    let other = graph.add(Op::LoadSlot { slot: 4 }, &[], Some(Repr::Tagged));
    graph.blocks[0].body.extend([object, other]);
    let mut check = |block: usize, input| {
        let id = graph.add(Op::CheckObject, &[input], Some(Repr::Tagged));
        graph.blocks[block].body.push(id);
        id
    };
    let checked = check(0, object);
    let inherited = check(1, object);
    check(1, other);
    let join = check(3, other);
    let sibling = graph.add(Op::EmptyToUndefined, &[other], Some(Repr::Tagged));
    graph.blocks[2].body.push(sibling);

    // A direct use of the first check tells us about object again,
    // even after we have checked another value.
    let direct = graph.add(Op::EmptyToUndefined, &[checked], Some(Repr::Tagged));
    let again = graph.add(Op::CheckObject, &[object], Some(Repr::Tagged));
    graph.blocks[1].body.extend([direct, again]);

    super::edit::remove_refinements(&mut graph, crate::test_zone());
    assert_eq!(graph.known_input_tag(inherited, 0), Some(crate::ir::value::OBJECT_TAG));
    assert_eq!(graph.known_input_tag(again, 0), Some(crate::ir::value::OBJECT_TAG));
    assert_eq!(graph.known_input_tag(sibling, 0), None);
    assert_eq!(graph.known_input_tag(join, 0), None);
}

#[test]
fn verifier_accepts_a_valid_graph() {
    let (graph, _) = diamond();
    verify(&graph).unwrap();
}

#[test]
fn verifier_rejects_uses_of_values_from_blocks_that_do_not_dominate() {
    let (mut graph, _) = diamond();
    // The return uses b1's load, which b2 does not see.
    let load = graph.blocks[1].body[0];
    let ret = graph.blocks[3].control.unwrap();
    graph.nodes[ret.index()].inputs.assign(&[load]);
    let errors = verify(&graph).unwrap_err();
    assert!(errors.contains("not defined before it"), "{errors}");
}

#[test]
fn verifier_rejects_refinements_away_from_the_edge_they_refine() {
    let (mut graph, _) = diamond();
    // The join has two predecessors, so no one edge refines anything there.
    let load = graph.blocks[0].body[0];
    let repr = graph.nodes[load.index()].repr;
    let refinement = node(
        &mut graph,
        Op::Refine {
            condition: BranchCondition::Object,
            holds: true,
        },
        vec![load],
        repr,
    );
    graph.blocks[3].body.insert(0, refinement);
    let errors = verify(&graph).unwrap_err();
    assert!(errors.contains("is not at the head of"), "{errors}");
}

#[test]
fn verifier_rejects_inconsistent_edges_and_phis() {
    let (mut graph, _) = diamond();
    graph.blocks[3].predecessors.pop();
    let errors = verify(&graph).unwrap_err();
    assert!(errors.contains("phi"), "{errors}");
}

#[test]
fn verifier_rejects_edges_missing_from_predecessor_lists() {
    let (mut graph, _) = diamond();
    let jump = graph.blocks[2].control.unwrap();
    graph.nodes[jump.index()].op = Op::Jump { target: BlockId(1) };
    let errors = verify(&graph).unwrap_err();
    assert!(errors.contains("edges to b1"), "{errors}");
}

#[test]
fn verifier_rejects_inputs_of_the_wrong_representation() {
    let (mut graph, _) = diamond();
    let branch = graph.blocks[0].control.unwrap();
    if let Op::Branch { condition, .. } = &mut graph.nodes[branch.index()].op {
        *condition = BranchCondition::Bool;
    }
    let errors = verify(&graph).unwrap_err();
    assert!(errors.contains("takes"), "{errors}");
}

#[test]
fn verifier_rejects_blocks_no_entry_reaches() {
    let (mut graph, _) = diamond();
    // b4 is a loop of its own that nothing enters.
    let block = graph.add_block(Block {
        predecessors: ak::ZoneVec::from_slice_in(&[BlockId(4)], crate::test_zone()),
        is_loop_header: true,
        ..Block::default()
    });
    let jump = node(&mut graph, Op::Jump { target: block }, vec![], None);
    graph.blocks[block.index()].control = Some(jump);
    let errors = verify(&graph).unwrap_err();
    assert!(errors.contains("b4 is reachable from no entry"), "{errors}");
}

#[test]
fn verifier_rejects_slow_path_outputs_away_from_their_call() {
    let (mut graph, condition) = diamond();
    let call = node(
        &mut graph,
        Op::CallSlowPath {
            call: None,
            opcode: crate::bytecode::OpCode::GetIterator,
            executable: 0,
            pc: 0,
            saves_registers: false,
        },
        vec![condition],
        Some(Repr::Tagged),
    );
    let frame_state = graph.add_frame_state(crate::ir::FrameState {
        executable: 0,
        pc: 0,
        mode: crate::code::ResumeMode::ResumeAt,
        values: ak::ZoneVec::new_in(crate::test_zone()),
        in_frame: ak::ZoneVec::new_in(crate::test_zone()),
        parent: None,
        passed_argument_count: None,
        legacy_arguments: 0..0,
    });
    graph.nodes[call.index()].frame_state = Some(frame_state);
    let output = node(
        &mut graph,
        Op::SlowPathOutput { index: 1 },
        vec![call],
        Some(Repr::Tagged),
    );
    graph.blocks[0].body.extend([call, output]);
    verify(&graph).unwrap();
    // Anything between the call and the output may reuse the record.
    let load = node(&mut graph, Op::LoadSlot { slot: 5 }, vec![], Some(Repr::Tagged));
    graph.blocks[0].body.insert(2, load);
    let errors = verify(&graph).unwrap_err();
    assert!(errors.contains("does not follow its slow path call"), "{errors}");
}

#[test]
fn simplification_removes_number_checks_of_numeric_constants() {
    use crate::ir::value;
    for (bits, expected) in [
        (0.5_f64.to_bits(), Some(0.5_f64)),
        (value::int32(-3), Some(-3.0)),
        (value::UNDEFINED, None),
    ] {
        let mut graph = Graph::default();
        graph.add_block(Block::default());
        let constant = node(&mut graph, Op::Constant(bits), vec![], Some(Repr::Tagged));
        let check = node(&mut graph, Op::CheckNumber, vec![constant], Some(Repr::Float64));
        graph.nodes[check.index()].frame_state = Some(graph.add_frame_state(crate::ir::FrameState {
            executable: 0,
            pc: 0,
            mode: crate::code::ResumeMode::ResumeAt,
            values: ak::ZoneVec::new_in(crate::test_zone()),
            in_frame: ak::ZoneVec::new_in(crate::test_zone()),
            parent: None,
            passed_argument_count: None,
            legacy_arguments: 0..0,
        }));
        let boxed = node(&mut graph, Op::BoxFloat64, vec![check], Some(Repr::Tagged));
        let ret = node(&mut graph, Op::Return, vec![boxed], None);
        graph.blocks[0].body.assign(&[check, boxed]);
        graph.blocks[0].control = Some(ret);
        verify(&graph).unwrap();

        super::simplify::run(&mut graph, crate::test_zone());
        verify(&graph).unwrap();
        assert_eq!(!graph.blocks[0].body.contains(&check), expected.is_some());
        let input = graph.node(boxed).inputs[0];
        assert_eq!(
            graph.constant_value(input).map(f64::from_bits),
            expected,
            "{}",
            value::describe(bits)
        );
    }
}

#[test]
fn simplification_removes_int32_checks_that_number_checks_convert() {
    let mut graph = Graph::default();
    for predecessors in [vec![], vec![BlockId(0)], vec![BlockId(0)]] {
        graph.add_block(Block {
            predecessors: graph.list(&predecessors),
            ..Block::default()
        });
    }
    let frame_state = graph.add_frame_state(crate::ir::FrameState {
        executable: 0,
        pc: 0,
        mode: crate::code::ResumeMode::ResumeAt,
        values: ak::ZoneVec::new_in(crate::test_zone()),
        in_frame: ak::ZoneVec::new_in(crate::test_zone()),
        parent: None,
        passed_argument_count: None,
        legacy_arguments: 0..0,
    });
    let double = node(&mut graph, Op::Constant(2.0_f64.to_bits()), vec![], Some(Repr::Float64));
    let boxed_double = node(&mut graph, Op::BoxFloat64, vec![double], Some(Repr::Tagged));
    let check = node(&mut graph, Op::CheckInt32, vec![boxed_double], Some(Repr::Int32));
    graph.nodes[check.index()].frame_state = Some(frame_state);
    let boxed = node(&mut graph, Op::BoxInt32, vec![check], Some(Repr::Tagged));
    let branch = node(
        &mut graph,
        Op::Branch {
            condition: BranchCondition::Int32Value,
            if_true: BlockId(1),
            if_false: BlockId(2),
        },
        vec![boxed],
        None,
    );
    graph.blocks[0].body.assign(&[boxed_double, check, boxed]);
    graph.blocks[0].control = Some(branch);
    // The number check sees the boxing through a refinement, which
    // simplification does not replace.
    let refined = node(
        &mut graph,
        Op::Refine {
            condition: BranchCondition::Int32Value,
            holds: true,
        },
        vec![boxed],
        Some(Repr::Tagged),
    );
    let number = node(&mut graph, Op::CheckNumber, vec![refined], Some(Repr::Float64));
    graph.nodes[number.index()].frame_state = Some(frame_state);
    let result = node(&mut graph, Op::BoxFloat64, vec![number], Some(Repr::Tagged));
    let ret = node(&mut graph, Op::Return, vec![result], None);
    graph.blocks[1].body.assign(&[refined, number, result]);
    graph.blocks[1].control = Some(ret);
    let other_ret = node(&mut graph, Op::Return, vec![boxed], None);
    graph.blocks[2].control = Some(other_ret);
    verify(&graph).unwrap();

    super::simplify::run(&mut graph, crate::test_zone());
    verify(&graph).unwrap();
    assert!(!graph.blocks[0].body.contains(&check));
    assert_eq!(graph.node(result).inputs, vec![double]);
}

/// A loop that stores elements in their bounds, and loads how many elements
/// an object it does not change has: the stores change no element count, so
/// the load moves out of the loop.
#[test]
fn element_counts_move_out_of_loops_that_only_store_elements() {
    use crate::ir::Comparison;
    use crate::ir::ElementsKind;
    let mut graph = Graph::default();
    for predecessors in [vec![], vec![BlockId(0), BlockId(1)], vec![BlockId(1)]] {
        graph.add_block(Block {
            predecessors: graph.list(&predecessors),
            ..Block::default()
        });
    }
    let object = node(&mut graph, Op::LoadSlot { slot: 0 }, vec![], Some(Repr::Tagged));
    let address = node(&mut graph, Op::CellAddress, vec![object], Some(Repr::Pointer));
    let zero = node(&mut graph, Op::Constant(0), vec![], Some(Repr::Int32));
    let enter = node(&mut graph, Op::Jump { target: BlockId(1) }, vec![], None);
    graph.blocks[0].body.extend([object, address]);
    graph.blocks[0].control = Some(enter);
    let length = node(&mut graph, Op::LoadElementsLength, vec![address], Some(Repr::Int32));
    let store = node(
        &mut graph,
        Op::StoreElementAt {
            kind: ElementsKind::Packed,
        },
        vec![address, zero, object],
        None,
    );
    let more = node(
        &mut graph,
        Op::Branch {
            condition: BranchCondition::Int32(Comparison::LessThan),
            if_true: BlockId(1),
            if_false: BlockId(2),
        },
        vec![zero, length],
        None,
    );
    graph.blocks[1].is_loop_header = true;
    graph.blocks[1].body.extend([length, store]);
    graph.blocks[1].control = Some(more);
    let ret = node(&mut graph, Op::Return, vec![object], None);
    graph.blocks[2].control = Some(ret);
    verify(&graph).unwrap();

    run_with_dominators(super::licm::run, &mut graph);
    assert!(graph.blocks[0].body.contains(&length), "{:?}", graph.blocks);
    assert_eq!(graph.blocks[1].body, vec![store]);
}

/// A loop that calls, and loads a slot that nothing writes and one that something may: only the first load moves out
/// of the loop, since code the call runs may write any frame memory but that of slots nothing writes.
#[test]
fn loads_of_slots_that_nothing_writes_move_out_of_loops_that_call() {
    let mut graph = Graph::default();
    for predecessors in [vec![], vec![BlockId(0), BlockId(1)], vec![BlockId(1)]] {
        graph.add_block(Block {
            predecessors: graph.list(&predecessors),
            ..Block::default()
        });
    }
    graph.unwritten_slots = ak::ZoneBitSet::new_in(8, graph.zone);
    graph.unwritten_slots.insert(7);
    let enter = node(&mut graph, Op::Jump { target: BlockId(1) }, vec![], None);
    graph.blocks[0].control = Some(enter);
    let unwritten = node(&mut graph, Op::LoadSlot { slot: 7 }, vec![], Some(Repr::Tagged));
    let written = node(&mut graph, Op::LoadSlot { slot: 6 }, vec![], Some(Repr::Tagged));
    let call = node(
        &mut graph,
        Op::Generic {
            call: None,
            opcode: crate::bytecode::OpCode::Call,
            executable: 0,
            pc: 0,
        },
        vec![],
        None,
    );
    graph.nodes[call.index()].frame_state = Some(graph.add_frame_state(crate::ir::FrameState {
        executable: 0,
        pc: 0,
        mode: crate::code::ResumeMode::ResumeAt,
        values: ak::ZoneVec::new_in(crate::test_zone()),
        in_frame: ak::ZoneVec::new_in(crate::test_zone()),
        parent: None,
        passed_argument_count: None,
        legacy_arguments: 0..0,
    }));
    let more = node(
        &mut graph,
        Op::Branch {
            condition: BranchCondition::Nullish,
            if_true: BlockId(1),
            if_false: BlockId(2),
        },
        vec![written],
        None,
    );
    graph.blocks[1].is_loop_header = true;
    graph.blocks[1].body.extend([unwritten, written, call]);
    graph.blocks[1].control = Some(more);
    let ret = node(&mut graph, Op::Return, vec![unwritten], None);
    graph.blocks[2].control = Some(ret);
    verify(&graph).unwrap();

    run_with_dominators(super::licm::run, &mut graph);
    assert_eq!(graph.blocks[0].body, vec![unwritten], "{:?}", graph.blocks);
    assert_eq!(graph.blocks[1].body, vec![written, call]);
    verify(&graph).unwrap();
}

fn direct_getter(field: crate::snapshot::DirectGetterField) -> &'static crate::snapshot::DirectGetter {
    crate::test_zone().alloc(crate::snapshot::DirectGetter {
        class: crate::snapshot::DirectGetterClass {
            host: 0x1234,
            ..Default::default()
        },
        wrapper_implementation: 8,
        wrappers: Default::default(),
        receiver_wrapper: None,
        field,
    })
}

#[test]
fn direct_getter_loads_are_reused_until_a_call_may_change_the_field() {
    let mut graph = Graph::default();
    graph.add_block(Block::default());
    let object = node(&mut graph, Op::LoadSlot { slot: 0 }, vec![], Some(Repr::Tagged));
    let address = node(&mut graph, Op::CellAddress, vec![object], Some(Repr::Pointer));
    let state = graph.add_frame_state(crate::ir::FrameState {
        executable: 0,
        pc: 0,
        mode: crate::code::ResumeMode::ResumeAt,
        values: ak::ZoneVec::new_in(crate::test_zone()),
        in_frame: ak::ZoneVec::new_in(crate::test_zone()),
        parent: None,
        passed_argument_count: None,
        legacy_arguments: 0..0,
    });
    let load = |graph: &mut Graph, getter, immutable| {
        let op = Op::LoadDirectGetter {
            getter: crate::snapshot::CellId::from_address(getter),
            descriptor: direct_getter(if immutable {
                crate::snapshot::DirectGetterField::immutable(16, crate::snapshot::FieldKind::Uint16)
            } else {
                crate::snapshot::DirectGetterField::new(16, crate::snapshot::FieldKind::Uint16)
            }),
        };
        node(graph, op, vec![address], Some(Repr::Int32))
    };
    let first = load(&mut graph, 8, false);
    let other = load(&mut graph, 16, false);
    let constant = load(&mut graph, 24, true);
    let second = load(&mut graph, 8, false);
    let call = node(
        &mut graph,
        Op::Generic {
            call: None,
            opcode: crate::bytecode::OpCode::Call,
            executable: 0,
            pc: 0,
        },
        vec![],
        None,
    );
    let third = load(&mut graph, 8, false);
    let still_constant = load(&mut graph, 24, true);
    graph.blocks[0].body.extend([object, address]);
    for id in [first, other, constant, second, call, third, still_constant] {
        graph.nodes[id.index()].frame_state = Some(state);
        graph.blocks[0].body.push(id);
    }
    let ret = node(&mut graph, Op::Return, vec![object], None);
    graph.blocks[0].control = Some(ret);
    verify(&graph).unwrap();
    super::check_elimination::run(&mut graph, crate::test_zone(), &mut crate::test_steps());
    assert_eq!(
        graph.blocks[0].body.as_slice(),
        &[object, address, first, other, constant, call, third]
    );
    verify(&graph).unwrap();
}

#[test]
fn typed_array_storage_offsets_are_reused_across_stores_but_not_calls() {
    use crate::ir::{ElementsKind, TypedArrayElement};
    let mut graph = Graph::default();
    graph.add_block(Block::default());
    let object = node(&mut graph, Op::LoadSlot { slot: 0 }, vec![], Some(Repr::Tagged));
    let address = node(&mut graph, Op::CellAddress, vec![object], Some(Repr::Pointer));
    let first = node(
        &mut graph,
        Op::LoadTypedArrayDataOffset,
        vec![address],
        Some(Repr::Pointer),
    );
    let first_data = node(&mut graph, Op::TypedArrayDataAddress, vec![first], Some(Repr::Pointer));
    let zero = node(&mut graph, Op::Constant(0), vec![], Some(Repr::Int32));
    let store = node(
        &mut graph,
        Op::StoreElementAt {
            kind: ElementsKind::TypedArray(TypedArrayElement::Int32),
        },
        vec![first_data, zero, zero, address],
        None,
    );
    let second = node(
        &mut graph,
        Op::LoadTypedArrayDataOffset,
        vec![address],
        Some(Repr::Pointer),
    );
    let second_data = node(&mut graph, Op::TypedArrayDataAddress, vec![second], Some(Repr::Pointer));
    let load = node(
        &mut graph,
        Op::LoadElementAt {
            kind: ElementsKind::TypedArray(TypedArrayElement::Int32),
        },
        vec![second_data, zero, address],
        Some(Repr::Int32),
    );
    let call = node(
        &mut graph,
        Op::Generic {
            call: None,
            opcode: crate::bytecode::OpCode::Call,
            executable: 0,
            pc: 0,
        },
        vec![],
        None,
    );
    let third = node(
        &mut graph,
        Op::LoadTypedArrayDataOffset,
        vec![address],
        Some(Repr::Pointer),
    );
    graph.nodes[call.index()].frame_state = Some(graph.add_frame_state(crate::ir::FrameState {
        executable: 0,
        pc: 0,
        mode: crate::code::ResumeMode::ResumeAt,
        values: ak::ZoneVec::new_in(crate::test_zone()),
        in_frame: ak::ZoneVec::new_in(crate::test_zone()),
        parent: None,
        passed_argument_count: None,
        legacy_arguments: 0..0,
    }));
    graph.blocks[0].body.extend([
        object,
        address,
        first,
        first_data,
        store,
        second,
        second_data,
        load,
        call,
        third,
    ]);
    let ret = node(&mut graph, Op::Return, vec![object], None);
    graph.blocks[0].control = Some(ret);
    verify(&graph).unwrap();
    super::check_elimination::run(&mut graph, crate::test_zone(), &mut crate::test_steps());
    assert!(!graph.blocks[0].body.contains(&second));
    assert_eq!(graph.node(second_data).inputs[0], first);
    assert!(graph.blocks[0].body.contains(&third));
    verify(&graph).unwrap();
}

#[test]
fn typed_array_storage_metadata_moves_out_of_loops_that_also_grow_an_array() {
    use crate::ir::{Comparison, ElementsKind, TypedArrayElement};
    let mut graph = Graph::default();
    for predecessors in [vec![], vec![BlockId(0), BlockId(1)], vec![BlockId(1)]] {
        graph.add_block(Block {
            predecessors: graph.list(&predecessors),
            ..Block::default()
        });
    }
    let object = node(&mut graph, Op::LoadSlot { slot: 0 }, vec![], Some(Repr::Tagged));
    let address = node(&mut graph, Op::CellAddress, vec![object], Some(Repr::Pointer));
    let zero = node(&mut graph, Op::Constant(0), vec![], Some(Repr::Int32));
    let enter = node(&mut graph, Op::Jump { target: BlockId(1) }, vec![], None);
    let array = node(&mut graph, Op::LoadSlot { slot: 1 }, vec![], Some(Repr::Tagged));
    graph.blocks[0].body.extend([object, address, array]);
    graph.blocks[0].control = Some(enter);
    let length = node(&mut graph, Op::LoadTypedArrayLength, vec![address], Some(Repr::Int32));
    let offset = node(
        &mut graph,
        Op::LoadTypedArrayDataOffset,
        vec![address],
        Some(Repr::Pointer),
    );
    let data = node(&mut graph, Op::TypedArrayDataAddress, vec![offset], Some(Repr::Pointer));
    let store = node(
        &mut graph,
        Op::StoreElementAt {
            kind: ElementsKind::TypedArray(TypedArrayElement::Int32),
        },
        vec![data, zero, zero, address],
        None,
    );
    let push = node(&mut graph, Op::CallArrayPush, vec![array, array], Some(Repr::Tagged));
    let more = node(
        &mut graph,
        Op::Branch {
            condition: BranchCondition::Int32(Comparison::LessThan),
            if_true: BlockId(1),
            if_false: BlockId(2),
        },
        vec![zero, length],
        None,
    );
    graph.blocks[1].is_loop_header = true;
    graph.blocks[1].body.extend([length, offset, data, store, push]);
    graph.blocks[1].control = Some(more);
    let ret = node(&mut graph, Op::Return, vec![object], None);
    graph.blocks[2].control = Some(ret);
    verify(&graph).unwrap();
    run_with_dominators(super::licm::run, &mut graph);
    for metadata in [length, offset, data] {
        assert!(graph.blocks[0].body.contains(&metadata));
    }
    assert_eq!(graph.blocks[1].body, vec![store, push]);
    // NB: The data address is all that is left of the typed array in the loop, and the garbage collector knows no
    //     such address: the store itself keeps the typed array alive.
    assert_eq!(graph.node(store).inputs.last(), Some(&address));
    verify(&graph).unwrap();
}

/// Stores to a typed array change no element of an ordinary array, so its known elements stay known.
#[test]
fn elements_of_arrays_stay_known_across_stores_to_typed_arrays() {
    use crate::ir::{ElementsKind, TypedArrayElement};
    let typed = ElementsKind::TypedArray(TypedArrayElement::Float32);
    for (stored, is_known) in [(typed, true), (ElementsKind::Packed, false)] {
        let mut graph = Graph::default();
        graph.add_block(Block::default());
        let array = node(&mut graph, Op::LoadSlot { slot: 0 }, vec![], Some(Repr::Tagged));
        let address = node(&mut graph, Op::CellAddress, vec![array], Some(Repr::Pointer));
        let other = node(&mut graph, Op::LoadSlot { slot: 1 }, vec![], Some(Repr::Tagged));
        let other_address = node(&mut graph, Op::CellAddress, vec![other], Some(Repr::Pointer));
        let zero = node(&mut graph, Op::Constant(0), vec![], Some(Repr::Int32));
        let load_op = Op::LoadElementAt {
            kind: ElementsKind::Packed,
        };
        let first = node(&mut graph, load_op.clone(), vec![address, zero], Some(Repr::Tagged));
        graph.blocks[0]
            .body
            .extend([array, address, other, other_address, first]);
        let store_op = Op::StoreElementAt { kind: stored };
        let store = if stored == typed {
            let offset = node(
                &mut graph,
                Op::LoadTypedArrayDataOffset,
                vec![other_address],
                Some(Repr::Pointer),
            );
            let data = node(&mut graph, Op::TypedArrayDataAddress, vec![offset], Some(Repr::Pointer));
            let number = node(&mut graph, Op::Constant(0), vec![], Some(Repr::Float64));
            graph.blocks[0].body.extend([offset, data]);
            node(&mut graph, store_op, vec![data, zero, number, other_address], None)
        } else {
            node(&mut graph, store_op, vec![other_address, zero, other], None)
        };
        let second = node(&mut graph, load_op, vec![address, zero], Some(Repr::Tagged));
        graph.blocks[0].body.extend([store, second]);
        let ret = node(&mut graph, Op::Return, vec![second], None);
        graph.blocks[0].control = Some(ret);
        verify(&graph).unwrap();
        super::check_elimination::run(&mut graph, crate::test_zone(), &mut crate::test_steps());
        assert_eq!(!graph.blocks[0].body.contains(&second), is_known);
        assert_eq!(graph.node(ret).inputs[0], if is_known { first } else { second });
        verify(&graph).unwrap();
    }
}

/// An access of a typed array through its data address alone keeps nothing alive, so the verifier rejects it.
#[test]
fn typed_array_accesses_without_their_typed_array_do_not_verify() {
    use crate::ir::{ElementsKind, TypedArrayElement};
    let mut graph = Graph::default();
    graph.add_block(Block::default());
    let object = node(&mut graph, Op::LoadSlot { slot: 0 }, vec![], Some(Repr::Tagged));
    let address = node(&mut graph, Op::CellAddress, vec![object], Some(Repr::Pointer));
    let offset = node(
        &mut graph,
        Op::LoadTypedArrayDataOffset,
        vec![address],
        Some(Repr::Pointer),
    );
    let data = node(&mut graph, Op::TypedArrayDataAddress, vec![offset], Some(Repr::Pointer));
    let zero = node(&mut graph, Op::Constant(0), vec![], Some(Repr::Int32));
    let load = node(
        &mut graph,
        Op::LoadElementAt {
            kind: ElementsKind::TypedArray(TypedArrayElement::Int32),
        },
        vec![data, zero],
        Some(Repr::Int32),
    );
    let other = node(&mut graph, Op::LoadSlot { slot: 1 }, vec![], Some(Repr::Tagged));
    let other_address = node(&mut graph, Op::CellAddress, vec![other], Some(Repr::Pointer));
    graph.blocks[0]
        .body
        .extend([object, address, other, other_address, offset, data, load]);
    let ret = node(&mut graph, Op::Return, vec![object], None);
    graph.blocks[0].control = Some(ret);
    assert!(verify(&graph).is_err());
    graph.nodes[load.index()].inputs = graph.list(&[data, zero, data]);
    assert!(verify(&graph).is_err());
    // NB: Another typed array than the accessed one keeps the wrong one alive.
    graph.nodes[load.index()].inputs = graph.list(&[data, zero, other_address]);
    assert!(verify(&graph).is_err());
    graph.nodes[load.index()].inputs = graph.list(&[data, zero, address]);
    verify(&graph).unwrap();
}

/// A branch on the kind of a value tells its edges which kind the value is,
/// so a later branch on the same value there takes the edge it decides.
#[test]
fn branches_on_known_kinds_fold() {
    let mut graph = Graph::default();
    for predecessors in [
        vec![],
        vec![BlockId(0)],
        vec![BlockId(0)],
        vec![BlockId(1)],
        vec![BlockId(1)],
    ] {
        graph.add_block(Block {
            predecessors: graph.list(&predecessors),
            ..Block::default()
        });
    }
    let value = node(&mut graph, Op::LoadSlot { slot: 0 }, vec![], Some(Repr::Tagged));
    let branch = |graph: &mut Graph, if_true: u32, if_false: u32| {
        node(
            graph,
            Op::Branch {
                condition: BranchCondition::String,
                if_true: BlockId(if_true),
                if_false: BlockId(if_false),
            },
            vec![value],
            None,
        )
    };
    let first = branch(&mut graph, 1, 2);
    graph.blocks[0].body.push(value);
    graph.blocks[0].control = Some(first);
    let second = branch(&mut graph, 3, 4);
    graph.blocks[1].control = Some(second);
    for block in [2, 3, 4] {
        let ret = node(&mut graph, Op::Return, vec![value], None);
        graph.blocks[block].control = Some(ret);
    }
    verify(&graph).unwrap();

    super::check_elimination::run(&mut graph, crate::test_zone(), &mut crate::test_steps());
    let branches = graph
        .blocks
        .iter()
        .filter_map(|block| block.control)
        .filter(|control| matches!(graph.node(*control).op, Op::Branch { .. }))
        .count();
    assert_eq!(branches, 1, "{:?}", graph.blocks);
}

/// The zones of check elimination hold about as much as the facts in use, not every copy of a list that the visits
/// of blocks made.
#[test]
fn check_elimination_keeps_the_facts_in_use() {
    // NB: Each block of the chain knows the kind of one more value, so the lists of its facts copy all those before.
    let bytes = |count: u32| {
        let mut graph = Graph::default();
        for index in 0..count {
            let predecessors = if index == 0 {
                vec![]
            } else {
                vec![BlockId(2 * index - 2)]
            };
            graph.add_block(Block {
                predecessors: graph.list(&predecessors),
                ..Block::default()
            });
            graph.add_block(Block {
                predecessors: graph.list(&[BlockId(2 * index)]),
                ..Block::default()
            });
        }
        graph.add_block(Block {
            predecessors: graph.list(&[BlockId(2 * count - 2)]),
            ..Block::default()
        });
        let mut value = NodeId(0);
        for index in 0..count {
            value = node(&mut graph, Op::LoadSlot { slot: index }, vec![], Some(Repr::Tagged));
            let branch = node(
                &mut graph,
                Op::Branch {
                    condition: BranchCondition::String,
                    if_true: BlockId(2 * index + 2),
                    if_false: BlockId(2 * index + 1),
                },
                vec![value],
                None,
            );
            graph.blocks[2 * index as usize].body.push(value);
            graph.blocks[2 * index as usize].control = Some(branch);
            let ret = node(&mut graph, Op::Return, vec![value], None);
            graph.blocks[2 * index as usize + 1].control = Some(ret);
        }
        let ret = node(&mut graph, Op::Return, vec![value], None);
        graph.blocks[2 * count as usize].control = Some(ret);
        verify(&graph).unwrap();
        let work = crate::test_work();
        let mut steps = crate::test_steps();
        super::check_elimination::run(&mut graph, &work, &mut steps);
        work.used() + steps[0].used() + steps[1].used()
    };
    let (small, large) = (bytes(1000), bytes(4000));
    assert!(
        large < 8 * small,
        "{small} bytes for 1000 blocks, {large} bytes for 4000 blocks"
    );
}

/// A value that passed an int32 check is no empty value, so a branch on
/// whether it is one (like the initialization check of a binding store)
/// takes the edge where it is not.
#[test]
fn branches_on_whether_values_of_known_kinds_are_empty_fold() {
    let mut graph = Graph::default();
    for predecessors in [vec![], vec![BlockId(0)], vec![BlockId(0)]] {
        graph.add_block(Block {
            predecessors: graph.list(&predecessors),
            ..Block::default()
        });
    }
    let frame_state = graph.add_frame_state(crate::ir::FrameState {
        executable: 0,
        pc: 0,
        mode: crate::code::ResumeMode::ResumeAt,
        values: ak::ZoneVec::new_in(crate::test_zone()),
        in_frame: ak::ZoneVec::new_in(crate::test_zone()),
        parent: None,
        passed_argument_count: None,
        legacy_arguments: 0..0,
    });
    let value = node(&mut graph, Op::LoadSlot { slot: 0 }, vec![], Some(Repr::Tagged));
    let check = node(&mut graph, Op::CheckInt32, vec![value], Some(Repr::Int32));
    graph.nodes[check.index()].frame_state = Some(frame_state);
    let empty = node(
        &mut graph,
        Op::Constant(crate::ir::value::EMPTY),
        vec![],
        Some(Repr::Tagged),
    );
    let branch = node(
        &mut graph,
        Op::Branch {
            condition: BranchCondition::TaggedEquals { equal: false },
            if_true: BlockId(1),
            if_false: BlockId(2),
        },
        vec![value, empty],
        None,
    );
    graph.blocks[0].body.assign(&[value, check]);
    graph.blocks[0].control = Some(branch);
    for block in [1, 2] {
        let ret = node(&mut graph, Op::Return, vec![value], None);
        graph.blocks[block].control = Some(ret);
    }
    verify(&graph).unwrap();

    super::check_elimination::run(&mut graph, crate::test_zone(), &mut crate::test_steps());
    let control = graph.blocks[0].control.unwrap();
    assert!(
        matches!(graph.node(control).op, Op::Jump { target: BlockId(1) }),
        "{:?}",
        graph.node(control)
    );
}

/// b4 is reached from the entry b0, which checks a constant, and from b2,
/// which only the on-stack replacement entry b1 reaches through b3 (a block
/// later in the order than b2). b2 is skipped until b3 has been visited, so
/// what b4 knows must not stay what b0 checked.
#[test]
fn check_elimination_keeps_checks_that_a_later_entry_reaches_blocks_before_it() {
    check_across_back_edges([Some(4), Some(3), Some(4), Some(2), None]);
}

/// The first visit of b3 sees only the check from b0. The next one
/// sees that b4 can reach b3 from the on-stack replacement entry b1
/// without the check. The edge from b3 to b2 is still there but brings
/// different facts, so it takes a third round to keep the check in b2.
#[test]
fn check_elimination_revisits_a_block_when_a_back_edge_brings_fewer_facts() {
    check_across_back_edges([Some(3), Some(4), None, Some(2), Some(3)]);
}

/// The edge from b3 to b2 changes first, but b6 also has a backward edge.
/// Its facts must still reach b4. The edges into b7 can wait until both
/// backward edges have settled.
#[test]
fn check_elimination_waits_for_the_last_backward_edge() {
    check_across_back_edges([Some(3), Some(5), Some(7), Some(2), Some(7), Some(6), Some(4), None]);
}

/// Each block jumps to the given target, except the one that returns.
/// Check an object at the normal entry and again just before returning.
fn check_across_back_edges<const N: usize>(targets: [Option<usize>; N]) {
    let mut graph = Graph::default();
    for _ in targets {
        graph.add_block(Block::default());
    }
    let exit = targets.iter().position(Option::is_none).unwrap();
    for (block, target) in targets.into_iter().enumerate() {
        let Some(target) = target else { continue };
        graph.blocks[target].predecessors.push(BlockId::from_index(block));
        graph.blocks[target].is_loop_header |= block >= target;
        let jump = node(
            &mut graph,
            Op::Jump {
                target: BlockId::from_index(target),
            },
            vec![],
            None,
        );
        graph.blocks[block].control = Some(jump);
    }
    graph.osr_entries.push((0, BlockId(1)));
    let constant = node(&mut graph, Op::Constant(0x1234), vec![], Some(Repr::Tagged));
    let frame_state = graph.add_frame_state(crate::ir::FrameState {
        executable: 0,
        pc: 0,
        mode: crate::code::ResumeMode::ResumeAt,
        values: ak::ZoneVec::new_in(crate::test_zone()),
        in_frame: ak::ZoneVec::new_in(crate::test_zone()),
        parent: None,
        passed_argument_count: None,
        legacy_arguments: 0..0,
    });
    let first = node(&mut graph, Op::CheckObject, vec![constant], Some(Repr::Tagged));
    graph.nodes[first.index()].frame_state = Some(frame_state);
    graph.blocks[0].body.push(first);
    // The duplicate before the first backward edge's target can be
    // removed. Keep that decision and the replacement on every round.
    let duplicate = node(&mut graph, Op::CheckObject, vec![constant], Some(Repr::Tagged));
    graph.nodes[duplicate.index()].frame_state = Some(frame_state);
    let address = node(&mut graph, Op::CellAddress, vec![duplicate], Some(Repr::Pointer));
    graph.blocks[0].body.extend([duplicate, address]);
    let second = node(&mut graph, Op::CheckObject, vec![constant], Some(Repr::Tagged));
    graph.nodes[second.index()].frame_state = Some(frame_state);
    let ret = node(&mut graph, Op::Return, vec![second], None);
    graph.blocks[exit].body.push(second);
    graph.blocks[exit].control = Some(ret);
    verify(&graph).unwrap();

    super::check_elimination::run(&mut graph, crate::test_zone(), &mut crate::test_steps());
    verify(&graph).unwrap();
    assert_eq!(graph.blocks[0].body, vec![first, address]);
    assert_eq!(graph.node(address).inputs[0], first);
    assert_eq!(graph.blocks[exit].body, vec![second]);
}

#[test]
fn simplification_removes_integer_double_round_trips() {
    for conversion in [Op::Int32ToFloat64, Op::Uint32ToFloat64] {
        let mut graph = Graph::default();
        graph.add_block(Block::default());
        let bits = node(&mut graph, Op::Constant(0xffff_ffff), vec![], Some(Repr::Int32));
        let double = node(&mut graph, conversion, vec![bits], Some(Repr::Float64));
        let integer = node(&mut graph, Op::Float64ToInt32, vec![double], Some(Repr::Int32));
        let boxed = node(&mut graph, Op::BoxInt32, vec![integer], Some(Repr::Tagged));
        let ret = node(&mut graph, Op::Return, vec![boxed], None);
        graph.blocks[0].body.assign(&[double, integer, boxed]);
        graph.blocks[0].control = Some(ret);
        verify(&graph).unwrap();

        super::simplify::run(&mut graph, crate::test_zone());
        verify(&graph).unwrap();
        assert!(!graph.blocks[0].body.contains(&integer));
        assert_eq!(
            graph.constant_value(graph.node(ret).inputs[0]),
            Some(crate::ir::value::int32(-1))
        );
    }
}

#[test]
fn truthiness_of_a_wrapper_link_checks_the_osr_input_once() {
    use crate::code::Dependency;

    // A link and an interpreter value enter b2, which branches on their phi.
    let mut graph = Graph::default();
    for predecessors in [
        vec![],
        vec![],
        vec![BlockId(0), BlockId(1)],
        vec![BlockId(2)],
        vec![BlockId(2)],
    ] {
        graph.add_block(Block {
            predecessors: graph.list(&predecessors),
            ..Block::default()
        });
    }
    let state = graph.add_frame_state(crate::ir::FrameState {
        executable: 0,
        pc: 0,
        mode: crate::code::ResumeMode::ResumeAt,
        values: ak::ZoneVec::new_in(crate::test_zone()),
        in_frame: ak::ZoneVec::new_in(crate::test_zone()),
        parent: None,
        passed_argument_count: None,
        legacy_arguments: 0..0,
    });
    let object = node(&mut graph, Op::LoadSlot { slot: 0 }, vec![], Some(Repr::Tagged));
    let address = node(&mut graph, Op::CellAddress, vec![object], Some(Repr::Pointer));
    let link = node(
        &mut graph,
        Op::LoadDirectGetter {
            getter: crate::snapshot::CellId::from_address(8),
            descriptor: direct_getter(crate::snapshot::DirectGetterField::new(
                16,
                crate::snapshot::FieldKind::CompressedPointer,
            )),
        },
        vec![address],
        Some(Repr::Tagged),
    );
    graph.nodes[link.index()].frame_state = Some(state);
    graph.blocks[0].body.extend([object, address, link]);
    let slot = node(&mut graph, Op::LoadSlot { slot: 1 }, vec![], Some(Repr::Tagged));
    graph.blocks[1].body.push(slot);
    graph.osr_entries.push((0, BlockId(1)));
    for block in 0..2 {
        let jump = node(&mut graph, Op::Jump { target: BlockId(2) }, vec![], None);
        graph.blocks[block].control = Some(jump);
    }
    let phi = node(&mut graph, Op::Phi, vec![link, slot], Some(Repr::Tagged));
    let branch = node(
        &mut graph,
        Op::Branch {
            condition: BranchCondition::Truthy,
            if_true: BlockId(3),
            if_false: BlockId(4),
        },
        vec![phi],
        None,
    );
    graph.blocks[2].start_frame_state = Some(state);
    graph.blocks[2].phis.push(phi);
    graph.blocks[2].control = Some(branch);
    for block in 3..5 {
        let ret = node(&mut graph, Op::Return, vec![phi], None);
        graph.blocks[block].control = Some(ret);
    }
    verify(&graph).unwrap();
    super::simplify::run(&mut graph, crate::test_zone());
    assert!(matches!(
        graph.node(branch).op,
        Op::Branch {
            condition: BranchCondition::Truthy,
            ..
        }
    ));
    graph.dependencies.push(Dependency::NoHtmlDdaObjects);
    graph.exit_sites.push((0, 0, crate::code::ExitKind::BadType));
    super::simplify::run(&mut graph, crate::test_zone());
    assert!(matches!(
        graph.node(branch).op,
        Op::Branch {
            condition: BranchCondition::Truthy,
            ..
        }
    ));
    assert_eq!(graph.node(phi).inputs[1], slot);
    graph.exit_sites.clear();
    super::simplify::run(&mut graph, crate::test_zone());
    verify(&graph).unwrap();
    assert!(matches!(
        graph.node(branch).op,
        Op::Branch {
            condition: BranchCondition::Object,
            ..
        }
    ));
    let check = graph.node(phi).inputs[1];
    assert_eq!(graph.node(check).op, Op::CheckObjectOrNull);
    assert_eq!(graph.node(check).inputs[0], slot);
    assert!(graph.blocks[1].body.contains(&check));
}

#[test]
fn uses_in_the_body_and_control_share_a_box_of_an_unboxed_phi() {
    let (mut graph, condition) = diamond();
    let phi = graph.blocks[3].phis[0];
    let one = graph.constant(crate::ir::value::int32(1));
    let two = graph.constant(crate::ir::value::int32(2));
    graph.nodes[phi.index()].inputs.assign(&[one, two]);
    let check = graph.add(Op::CheckInt32, &[phi], Some(Repr::Int32));
    let same = graph.add(Op::SameValue, &[condition, phi], Some(Repr::Bool));
    graph.blocks[3].body.assign(&[check, same]);
    let ret = graph.blocks[3].control.unwrap();

    super::representation::run(&mut graph, crate::test_zone());

    assert_eq!(graph.node(phi).repr, Some(Repr::Int32));
    let boxed = graph.blocks[3].body[0];
    assert_eq!(graph.blocks[3].body, [boxed, same]);
    assert_eq!(graph.node(boxed).op, Op::BoxInt32);
    assert_eq!(graph.node(boxed).inputs, [phi]);
    assert_eq!(graph.node(same).inputs, [condition, boxed]);
    assert_eq!(graph.node(ret).inputs, [boxed]);
    verify(&graph).unwrap();
}

#[test]
fn simplification_tests_the_truthiness_of_boxed_int32_values_unboxed() {
    // b0 branches on the truthiness of a boxed int32 to b1 and b2.
    let mut graph = Graph::default();
    graph.add_block(Block::default());
    for _ in 1..3 {
        graph.add_block(Block {
            predecessors: ak::ZoneVec::from_slice_in(&[BlockId(0)], crate::test_zone()),
            ..Block::default()
        });
    }
    let array = node(&mut graph, Op::LoadSlot { slot: 0 }, vec![], Some(Repr::Tagged));
    let address = node(&mut graph, Op::CellAddress, vec![array], Some(Repr::Pointer));
    let unboxed = node(&mut graph, Op::LoadElementsLength, vec![address], Some(Repr::Int32));
    let boxed = node(&mut graph, Op::BoxInt32, vec![unboxed], Some(Repr::Tagged));
    let branch = node(
        &mut graph,
        Op::Branch {
            condition: BranchCondition::Truthy,
            if_true: BlockId(1),
            if_false: BlockId(2),
        },
        vec![boxed],
        None,
    );
    graph.blocks[0].body.assign(&[array, address, unboxed, boxed]);
    graph.blocks[0].control = Some(branch);
    for block in 1..3 {
        let ret = node(&mut graph, Op::Return, vec![array], None);
        graph.blocks[block].control = Some(ret);
    }
    verify(&graph).unwrap();

    super::simplify::run(&mut graph, crate::test_zone());
    verify(&graph).unwrap();
    let branch = graph.blocks[0].control.unwrap();
    assert_eq!(
        graph.node(branch).op,
        Op::Branch {
            condition: BranchCondition::Int32(crate::ir::Comparison::StrictlyInequals),
            if_true: BlockId(1),
            if_false: BlockId(2),
        }
    );
    assert_eq!(graph.node(branch).inputs[0], unboxed);
    assert_eq!(graph.constant_value(graph.node(branch).inputs[1]), Some(0));
}

#[test]
fn simplification_keeps_double_integer_round_trips() {
    let mut graph = Graph::default();
    graph.add_block(Block::default());
    let load = node(&mut graph, Op::LoadSlot { slot: 5 }, vec![], Some(Repr::Tagged));
    let double = node(&mut graph, Op::UnboxDouble, vec![load], Some(Repr::Float64));
    let integer = node(&mut graph, Op::Float64ToInt32, vec![double], Some(Repr::Int32));
    let converted = node(&mut graph, Op::Int32ToFloat64, vec![integer], Some(Repr::Float64));
    let boxed = node(&mut graph, Op::BoxFloat64, vec![converted], Some(Repr::Tagged));
    let ret = node(&mut graph, Op::Return, vec![boxed], None);
    graph.blocks[0].body.assign(&[load, double, integer, converted, boxed]);
    graph.blocks[0].control = Some(ret);
    verify(&graph).unwrap();

    super::simplify::run(&mut graph, crate::test_zone());
    verify(&graph).unwrap();
    assert_eq!(graph.node(converted).inputs, vec![integer]);
    assert!(graph.blocks[0].body.contains(&integer));
}

#[test]
fn simplification_converts_constant_doubles_to_integers() {
    for (op, number, expected) in [
        (Op::Float64ToInt32, 1.5, 1),
        (Op::Float64ToInt32, -1.5, -1),
        (Op::Float64ToInt32, -0.0, 0),
        (Op::Float64ToInt32, f64::NAN, 0),
        (Op::Float64ToInt32, f64::INFINITY, 0),
        (Op::Float64ToInt32, 4_294_967_301.0, 5),
        (Op::Float64ToInt32, 2_147_483_648.0, i32::MIN),
        (Op::Float64ToInt32, -2_147_483_649.0, i32::MAX),
        (Op::Float64ToUint8Clamped, 2.5, 2),
        (Op::Float64ToUint8Clamped, 3.5, 4),
        (Op::Float64ToUint8Clamped, 254.9, 255),
        (Op::Float64ToUint8Clamped, 300.0, 255),
        (Op::Float64ToUint8Clamped, -1.0, 0),
        (Op::Float64ToUint8Clamped, f64::NAN, 0),
    ] {
        let mut graph = Graph::default();
        graph.add_block(Block::default());
        let double = node(&mut graph, Op::Constant(number.to_bits()), vec![], Some(Repr::Float64));
        let integer = node(&mut graph, op.clone(), vec![double], Some(Repr::Int32));
        let boxed = node(&mut graph, Op::BoxInt32, vec![integer], Some(Repr::Tagged));
        let ret = node(&mut graph, Op::Return, vec![boxed], None);
        graph.blocks[0].body.assign(&[integer, boxed]);
        graph.blocks[0].control = Some(ret);
        verify(&graph).unwrap();

        super::simplify::run(&mut graph, crate::test_zone());
        verify(&graph).unwrap();
        assert_eq!(
            graph.constant_value(graph.node(ret).inputs[0]),
            Some(crate::ir::value::int32(expected)),
            "{op:?} of {number}"
        );
    }
}

#[test]
fn constant_bounds_checks_only_fold_when_the_unsigned_index_is_in_bounds() {
    for (index, count, folds) in [
        (0, 1, true),
        (7, 8, true),
        (8, 8, false),
        (-1, 8, false),
        (0, 0, false),
        (i32::MAX, i32::MIN, true),
    ] {
        let mut graph = Graph::default();
        graph.add_block(Block::default());
        let index = node(
            &mut graph,
            Op::Constant(u64::from(index as u32)),
            vec![],
            Some(Repr::Int32),
        );
        let count = node(
            &mut graph,
            Op::Constant(u64::from(count as u32)),
            vec![],
            Some(Repr::Int32),
        );
        let check = node(&mut graph, Op::CheckBounds, vec![index, count], Some(Repr::Int32));
        graph.nodes[check.index()].frame_state = Some(graph.add_frame_state(crate::ir::FrameState {
            executable: 0,
            pc: 0,
            mode: crate::code::ResumeMode::ResumeAt,
            values: ak::ZoneVec::new_in(crate::test_zone()),
            in_frame: ak::ZoneVec::new_in(crate::test_zone()),
            parent: None,
            passed_argument_count: None,
            legacy_arguments: 0..0,
        }));
        let boxed = node(&mut graph, Op::BoxInt32, vec![check], Some(Repr::Tagged));
        let ret = node(&mut graph, Op::Return, vec![boxed], None);
        graph.blocks[0].body.extend([check, boxed]);
        graph.blocks[0].control = Some(ret);
        verify(&graph).unwrap();
        super::simplify::run(&mut graph, crate::test_zone());
        assert_eq!(graph.blocks[0].body.contains(&check), !folds);
        verify(&graph).unwrap();
    }
}

#[test]
fn an_unsigned_bounds_check_does_not_order_signed_values_with_a_large_count() {
    use crate::ir::Comparison;
    for (comparison, folds) in [(Comparison::LessThan, false), (Comparison::Below, true)] {
        let (mut graph, _) = diamond();
        let load_if_true = graph.blocks[1].body[0];
        let index = node(&mut graph, Op::Constant(0), vec![], Some(Repr::Int32));
        let count = node(&mut graph, Op::Constant(1 << 31), vec![], Some(Repr::Int32));
        let check = node(&mut graph, Op::CheckBounds, vec![index, count], Some(Repr::Int32));
        graph.nodes[check.index()].frame_state = Some(graph.add_frame_state(empty_frame_state()));
        graph.blocks[0].body.push(check);
        let branch = graph.control_id(BlockId(0));
        graph.nodes[branch.index()].op = Op::Branch {
            condition: BranchCondition::Int32(comparison),
            if_true: BlockId(1),
            if_false: BlockId(2),
        };
        graph.nodes[branch.index()].inputs = graph.list(&[index, count]);
        verify(&graph).unwrap();
        run_with_dominators(super::bounds_check_elimination::run, &mut graph);
        assert_eq!(graph.node(branch).op == Op::Jump { target: BlockId(1) }, folds);
        // NB: Either arm would be block 1 if the other one went away.
        assert!(graph.blocks[1].body.contains(&load_if_true));
        verify(&graph).unwrap();
    }
}

/// A register-saving slow path initializes the frame if it runs, so a frame
/// write after it initializes the frame only if it still is not, instead of
/// emptying the frame the slow path may have initialized and written.
#[test]
fn frame_writes_after_slow_paths_that_may_initialize_the_frame_check_first() {
    use crate::bytecode::FrameLayout;
    use crate::bytecode::RESERVED_REGISTER_COUNT;
    let layout = FrameLayout {
        number_of_registers: RESERVED_REGISTER_COUNT + 1,
        registers_and_locals_count: RESERVED_REGISTER_COUNT + 1,
        number_of_constants: 0,
        number_of_arguments: 0,
    };
    let mut graph = Graph::default();
    graph.add_block(Block::default());
    let initialize = node(&mut graph, Op::InitializeFrame, vec![], None);
    let call = node(
        &mut graph,
        Op::CallSlowPath {
            call: None,
            opcode: crate::bytecode::OpCode::GetIterator,
            executable: 0,
            pc: 0,
            saves_registers: true,
        },
        vec![],
        Some(Repr::Tagged),
    );
    let store = node(
        &mut graph,
        Op::StoreSlot {
            slot: RESERVED_REGISTER_COUNT,
        },
        vec![call],
        None,
    );
    let ret = node(&mut graph, Op::Return, vec![call], None);
    graph.blocks[0].body.assign(&[initialize, call, store]);
    graph.blocks[0].control = Some(ret);

    super::frame_initialization::run(&mut graph, &layout, crate::test_zone());
    assert_eq!(graph.slow_paths_initializing_frame, vec![call]);
    let ops: Vec<&Op> = graph.blocks[0].body.iter().map(|node| &graph.node(*node).op).collect();
    assert!(matches!(
        ops.as_slice(),
        [
            Op::CallSlowPath { .. },
            Op::EnsureFrameInitialized,
            Op::StoreSlot { .. }
        ]
    ));
}

#[test]
fn hoisted_checks_gate_exits_by_the_loop_headers_executable() {
    use crate::code::{ExitKind, ResumeMode};
    use crate::ir::FrameState;
    for failed_executable in [0, 1] {
        let mut graph = Graph::default();
        for predecessors in [vec![], vec![BlockId(0), BlockId(1)], vec![BlockId(1)]] {
            graph.add_block(Block {
                predecessors: graph.list(&predecessors),
                ..Block::default()
            });
        }
        let object = node(&mut graph, Op::LoadSlot { slot: 0 }, vec![], Some(Repr::Tagged));
        let condition = node(&mut graph, Op::Constant(1), vec![], Some(Repr::Bool));
        let enter = node(&mut graph, Op::Jump { target: BlockId(1) }, vec![], None);
        graph.blocks[0].body.push(object);
        graph.blocks[0].control = Some(enter);
        let parent = graph.add_frame_state(FrameState {
            executable: 0,
            pc: 10,
            mode: ResumeMode::ResumeAfter { dst: 5 },
            values: ak::ZoneVec::from_slice_in(&[(0, object)], crate::test_zone()),
            in_frame: ak::ZoneVec::new_in(crate::test_zone()),
            parent: None,
            passed_argument_count: None,
            legacy_arguments: 0..0,
        });
        let state = graph.add_frame_state(FrameState {
            executable: 1,
            pc: 77,
            mode: ResumeMode::ResumeAt,
            values: ak::ZoneVec::from_slice_in(&[(0, object)], crate::test_zone()),
            in_frame: ak::ZoneVec::new_in(crate::test_zone()),
            parent: Some(parent),
            passed_argument_count: None,
            legacy_arguments: 0..0,
        });
        let check = node(&mut graph, Op::CheckObject, vec![object], Some(Repr::Tagged));
        graph.nodes[check.index()].frame_state = Some(state);
        graph.blocks[1].bytecode_start = Some(77);
        graph.blocks[1].start_frame_state = Some(state);
        graph.blocks[1].is_loop_header = true;
        graph.blocks[1].body.push(check);
        let more = node(
            &mut graph,
            Op::Branch {
                condition: BranchCondition::Bool,
                if_true: BlockId(1),
                if_false: BlockId(2),
            },
            vec![condition],
            None,
        );
        graph.blocks[1].control = Some(more);
        let ret = node(&mut graph, Op::Return, vec![object], None);
        graph.blocks[2].control = Some(ret);
        graph.exit_sites.push((failed_executable, 77, ExitKind::NotObject));
        verify(&graph).unwrap();
        run_with_dominators(super::licm::run, &mut graph);
        verify(&graph).unwrap();
        assert_eq!(graph.blocks[0].body.contains(&check), failed_executable == 0);
        let recovery = graph.frame_state(graph.node(check).frame_state.unwrap());
        assert_eq!(recovery.executable, 1);
        assert_eq!(recovery.parent, Some(parent));
    }
}

#[test]
fn control_flow_cleanup_preserves_duplicate_edges_and_phi_input_order() {
    let mut graph = Graph::default();
    graph.add_block(Block::default());
    graph.add_block(Block {
        predecessors: ak::ZoneVec::from_elem_in(BlockId(0), 3, crate::test_zone()),
        ..Block::default()
    });
    let values = (0..3)
        .map(|bits| node(&mut graph, Op::Constant(bits), vec![], Some(Repr::Bool)))
        .collect::<Vec<_>>();
    let branch = node(
        &mut graph,
        Op::Branch {
            condition: BranchCondition::Bool,
            if_true: BlockId(1),
            if_false: BlockId(1),
        },
        vec![values[0]],
        None,
    );
    graph.blocks[0].control = Some(branch);
    let phi = node(&mut graph, Op::Phi, values.clone(), Some(Repr::Bool));
    graph.blocks[1].phis.push(phi);
    let returned = node(&mut graph, Op::Return, vec![phi], None);
    graph.blocks[1].control = Some(returned);
    super::edit::clean_up_control_flow(&mut graph, crate::test_zone());
    assert_eq!(graph.blocks[1].predecessors, [BlockId(0), BlockId(0)]);
    assert_eq!(graph.node(phi).inputs, values[..2]);
}

#[test]
fn remove_unreachable_blocks_drops_a_loop_with_no_way_in() {
    // Every block after the entry has a predecessor, but b2 and b3 only reach each other.
    let mut graph = Graph::default();
    for (predecessors, target) in [
        (vec![], 1),
        (vec![BlockId(0), BlockId(1)], 1),
        (vec![BlockId(3)], 3),
        (vec![BlockId(2)], 2),
    ] {
        let control = node(
            &mut graph,
            Op::Jump {
                target: BlockId(target),
            },
            vec![],
            None,
        );
        graph.add_block(Block {
            predecessors: graph.list(&predecessors),
            control: Some(control),
            ..Block::default()
        });
    }
    super::edit::remove_unreachable_blocks(&mut graph, crate::test_zone());
    assert_eq!(graph.blocks.len(), 2);
    assert_eq!(graph.blocks[1].predecessors, [BlockId(0), BlockId(1)]);
}

#[test]
fn control_flow_cleanup_counts_edges_from_all_entries() {
    // The branch at b0 used to have two edges to b2. Only one remains.
    // The OSR entry at b1 still reaches b2. Nothing reaches b3 even
    // though its back edge to itself gives it a predecessor.
    let mut graph = Graph::default();
    for predecessors in [
        vec![],
        vec![],
        vec![BlockId(0), BlockId(1), BlockId(0)],
        vec![BlockId(3)],
    ] {
        graph.add_block(Block {
            predecessors: graph.list(&predecessors),
            ..Block::default()
        });
    }
    graph.osr_entries.push((7, BlockId(1)));
    for (block, target) in [(0, 2), (1, 2), (3, 3)] {
        let jump = node(
            &mut graph,
            Op::Jump {
                target: BlockId(target),
            },
            vec![],
            None,
        );
        graph.blocks[block].control = Some(jump);
    }
    let values = (0..3)
        .map(|bits| node(&mut graph, Op::Constant(bits), vec![], Some(Repr::Int32)))
        .collect::<Vec<_>>();
    let phi = node(&mut graph, Op::Phi, values.clone(), Some(Repr::Int32));
    graph.blocks[2].phis.push(phi);
    let returned = node(&mut graph, Op::Return, vec![phi], None);
    graph.blocks[2].control = Some(returned);
    super::edit::clean_up_control_flow(&mut graph, crate::test_zone());
    assert_eq!(graph.blocks.len(), 3);
    assert_eq!(graph.blocks[2].predecessors, [BlockId(0), BlockId(1)]);
    assert_eq!(graph.node(phi).inputs, values[..2]);
}

/// An addition whose operand a bounds check keeps below a count, where the
/// count is a loop counter that an on-stack replacement entry brings, relies
/// on the counter being below the loop's bound where it enters: it stops
/// checking for overflow only together with the check of the counter there.
#[test]
fn overflow_checks_removed_by_bounds_checks_check_the_counters_of_their_counts() {
    use crate::code::ExitKind;
    use crate::code::ResumeMode;
    use crate::ir::BinaryOp;
    use crate::ir::Comparison;
    use crate::ir::FrameState;
    // b0 and the on-stack replacement entry b1 start the counter in b2, the
    // loop's preheader. The loop b3 (with the back edge from b4) adds one to
    // an index that a bounds check against the counter checks (not to the
    // value the check refines), and to the counter until it is 100.
    for failed_before in [false, true] {
        let mut graph = Graph::default();
        for predecessors in [
            vec![],
            vec![],
            vec![BlockId(0), BlockId(1)],
            vec![BlockId(2), BlockId(4)],
            vec![BlockId(3)],
            vec![BlockId(3)],
        ] {
            graph.add_block(Block {
                predecessors: graph.list(&predecessors),
                ..Block::default()
            });
        }
        graph.blocks[3].is_loop_header = true;
        graph.osr_entries.push((7, BlockId(1)));
        let state = graph.add_frame_state(FrameState {
            executable: 0,
            pc: 7,
            mode: ResumeMode::ResumeAt,
            values: ak::ZoneVec::new_in(crate::test_zone()),
            in_frame: ak::ZoneVec::new_in(crate::test_zone()),
            parent: None,
            passed_argument_count: None,
            legacy_arguments: 0..0,
        });
        if failed_before {
            graph.exit_sites.push((0, 7, ExitKind::OutOfBounds));
        }
        let int32 = |graph: &mut Graph, value: i32| {
            node(graph, Op::Constant(u64::from(value as u32)), vec![], Some(Repr::Int32))
        };
        let checked = |graph: &mut Graph<'static>, op: Op<'static>, inputs: Vec<NodeId>| {
            let id = node(graph, op, inputs, Some(Repr::Int32));
            graph.nodes[id.index()].frame_state = Some(state);
            id
        };
        let jump = |graph: &mut Graph, block: usize, target: u32| {
            let jump = node(
                graph,
                Op::Jump {
                    target: BlockId(target),
                },
                vec![],
                None,
            );
            graph.blocks[block].control = Some(jump);
        };

        let zero = int32(&mut graph, 0);
        jump(&mut graph, 0, 2);

        let slot = node(&mut graph, Op::LoadSlot { slot: 0 }, vec![], Some(Repr::Tagged));
        let counter = checked(&mut graph, Op::CheckInt32, vec![slot]);
        graph.blocks[1].body.extend([slot, counter]);
        jump(&mut graph, 1, 2);

        let start = node(&mut graph, Op::Phi, vec![zero, counter], Some(Repr::Int32));
        graph.blocks[2].phis.push(start);
        let index_slot = node(&mut graph, Op::LoadSlot { slot: 1 }, vec![], Some(Repr::Tagged));
        let index = checked(&mut graph, Op::CheckInt32, vec![index_slot]);
        graph.blocks[2].body.extend([index_slot, index]);
        jump(&mut graph, 2, 3);

        let one = int32(&mut graph, 1);
        let bound = int32(&mut graph, 100);
        let phi = node(&mut graph, Op::Phi, vec![start], Some(Repr::Int32));
        graph.blocks[3].phis.push(phi);
        let check = checked(&mut graph, Op::CheckBounds, vec![index, phi]);
        let sum = checked(&mut graph, Op::Int32Binary { op: BinaryOp::Add }, vec![index, one]);
        let next = node(
            &mut graph,
            Op::Int32WrappingBinary { op: BinaryOp::Add },
            vec![phi, one],
            Some(Repr::Int32),
        );
        graph.nodes[phi.index()].inputs.push(next);
        let compare = node(
            &mut graph,
            Op::Int32Compare {
                comparison: Comparison::LessThan,
            },
            vec![next, bound],
            Some(Repr::Bool),
        );
        let branch = node(
            &mut graph,
            Op::Branch {
                condition: BranchCondition::Bool,
                if_true: BlockId(4),
                if_false: BlockId(5),
            },
            vec![compare],
            None,
        );
        graph.blocks[3].body.extend([check, sum, next, compare]);
        graph.blocks[3].control = Some(branch);
        jump(&mut graph, 4, 3);

        let boxed = node(&mut graph, Op::BoxInt32, vec![sum], Some(Repr::Tagged));
        let ret = node(&mut graph, Op::Return, vec![boxed], None);
        graph.blocks[5].body.push(boxed);
        graph.blocks[5].control = Some(ret);

        verify(&graph).unwrap();
        run_with_dominators(super::bounds_check_elimination::run, &mut graph);
        verify(&graph).unwrap();

        let guarded = graph.blocks[1].body.iter().any(|node| {
            let node = graph.node(*node);
            node.op == Op::CheckBounds && node.inputs[0] == counter && graph.int32_constant(node.inputs[1]) == Some(100)
        });
        let wrapping = matches!(graph.node(sum).op, Op::Int32WrappingBinary { .. });
        assert_eq!(guarded, !failed_before);
        assert_eq!(wrapping, !failed_before);
    }
}

#[test]
fn another_dead_code_sweep_depends_on_changes_to_the_graph() {
    use super::{Run, run_pass};
    let mut work = crate::test_work();
    let mut steps = crate::test_steps();
    let mut sweep = |graph: &mut Graph, pass, mut needed| {
        run_pass(pass, graph, &mut work, &mut steps, &mut needed).unwrap();
        needed
    };
    let (mut graph, condition) = diamond();
    let needed = sweep(&mut graph, Run::DeadCodeElimination, true);
    assert!(!needed);
    assert!(!sweep(&mut graph, Run::EscapeAnalysis, needed));

    let allocation = graph.add(
        Op::AllocateObject {
            shape: crate::snapshot::CellId::from_address(1),
            property_count: 0,
            reserve: 0,
        },
        &[],
        Some(Repr::Tagged),
    );
    graph.blocks[0].body.push(allocation);
    assert!(sweep(&mut graph, Run::EscapeAnalysis, false));
    assert!(!graph.blocks[0].body.contains(&allocation));

    let guard = graph.add(Op::AssumeLegacyArgumentsUnread, &[], None);
    graph.blocks[0].body.push(guard);
    graph.legacy_arguments_guards.push((guard, graph.list(&[condition])));
    assert!(sweep(&mut graph, Run::EscapeAnalysis, false));
    assert!(!graph.blocks[0].body.contains(&guard));

    // Returning the condition makes both arms of the diamond redundant.
    graph.blocks[3].control = Some(graph.add(Op::Return, &[condition], None));
    let needed = sweep(&mut graph, Run::DeadCodeElimination, true);
    assert!(needed);
    assert!(sweep(&mut graph, Run::EscapeAnalysis, needed));
    assert!(!sweep(&mut graph, Run::DeadCodeElimination, needed));
}

#[test]
fn unboxing_phis_keeps_new_checks_of_still_tagged_inputs() {
    use crate::code::ResumeMode;
    use crate::ir::{FrameState, value};
    let (mut graph, _) = diamond();
    let mut constant = |bits| graph.add(Op::Constant(bits), &[], Some(Repr::Tagged));
    let half = constant(0.5f64.to_bits());
    let one = constant(value::int32(1));
    let yes = constant(value::TRUE);
    let no = constant(value::FALSE);
    let number = graph.blocks[3].phis[0];
    graph.nodes[number.index()].inputs.assign(&[half, one]);
    let boolean = graph.add(Op::Phi, &[yes, no], Some(Repr::Tagged));
    graph.blocks[3].phis.push(boolean);
    let check = graph.add(Op::CheckNumber, &[number], Some(Repr::Float64));
    graph.blocks[3].body.push(check);

    // One arm passes the still tagged number to a phi that needs an integer.
    for predecessors in [vec![BlockId(3)], vec![BlockId(3)], vec![BlockId(4), BlockId(5)]] {
        graph.add_block(Block {
            predecessors: graph.list(&predecessors),
            ..Block::default()
        });
    }
    graph.blocks[3].control = Some(graph.add(
        Op::Branch {
            condition: BranchCondition::Truthy,
            if_true: BlockId(4),
            if_false: BlockId(5),
        },
        &[boolean],
        None,
    ));
    for index in 4..=5 {
        graph.blocks[index].control = Some(graph.add(Op::Jump { target: BlockId(6) }, &[], None));
    }
    let integer = graph.add(Op::Phi, &[number, one], Some(Repr::Tagged));
    graph.blocks[6].phis.push(integer);
    let frame = graph.add_frame_state(FrameState {
        executable: 0,
        pc: 0,
        mode: ResumeMode::ResumeAt,
        values: graph.list(&[(0, integer)]),
        in_frame: graph.list(&[]),
        parent: None,
        passed_argument_count: None,
        legacy_arguments: 0..0,
    });
    graph.nodes[check.index()].frame_state = Some(graph.add_frame_state(FrameState {
        values: graph.list(&[(0, number)]),
        ..graph.frame_state(frame).clone()
    }));
    graph.blocks[6].start_frame_state = Some(frame);
    let checked = graph.add(Op::CheckInt32, &[integer], Some(Repr::Int32));
    graph.nodes[checked.index()].frame_state = Some(frame);
    graph.blocks[6].body.push(checked);
    graph.blocks[6].control = Some(graph.add(Op::Return, &[integer], None));

    verify(&graph).unwrap();
    super::representation::run(&mut graph, crate::test_zone());
    verify(&graph).unwrap();
    assert_eq!(graph.node(integer).repr, Some(Repr::Int32));
    assert_eq!(graph.node(boolean).repr, Some(Repr::Bool));
    assert_eq!(graph.node(number).repr, Some(Repr::Float64));
    let inserted = graph.node(integer).inputs[0];
    assert!(graph.blocks[4].body.contains(&inserted));
    assert_eq!(graph.node(inserted).op, Op::CheckInt32);
    let boxed = graph.node(inserted).inputs[0];
    assert_eq!(graph.node(boxed).op, Op::BoxFloat64);
    assert_eq!(graph.node(boxed).inputs[0], number);
}

/// A block that checks an object like `checks` say, each check of the value of the one it names, or of the object
/// itself, and loads a property of what the last check refined. Returns the graph with the checks and the load.
fn checks_before_a_load(checks: &[(Op<'static>, Option<usize>)]) -> (Graph<'static>, Vec<NodeId>, NodeId) {
    let mut graph = Graph::default();
    graph.add_block(Block::default());
    let object = node(&mut graph, Op::LoadSlot { slot: 0 }, vec![], Some(Repr::Tagged));
    graph.blocks[0].body.push(object);
    let mut nodes: Vec<NodeId> = Vec::new();
    for (op, checked) in checks {
        let input = checked.map_or(object, |index| nodes[index]);
        let mut inputs = vec![input];
        if matches!(op, Op::CheckShape { .. } | Op::CheckElements { .. }) {
            let address = node(&mut graph, Op::CellAddress, vec![input], Some(Repr::Pointer));
            graph.blocks[0].body.push(address);
            inputs.push(address);
        }
        let check = node(&mut graph, op.clone(), inputs, Some(Repr::Tagged));
        graph.nodes[check.index()].frame_state = Some(graph.add_frame_state(empty_frame_state()));
        graph.blocks[0].body.push(check);
        nodes.push(check);
    }
    let checked = *nodes.last().unwrap();
    let address = node(&mut graph, Op::CellAddress, vec![checked], Some(Repr::Pointer));
    let load = node(
        &mut graph,
        Op::LoadNamed {
            offset: 0,
            holds_data: true,
        },
        vec![checked, address],
        Some(Repr::Tagged),
    );
    let ret = node(&mut graph, Op::Return, vec![load], None);
    graph.blocks[0].body.extend([address, load]);
    graph.blocks[0].control = Some(ret);
    verify(&graph).unwrap();
    (graph, nodes, load)
}

fn empty_frame_state() -> crate::ir::FrameState<'static> {
    crate::ir::FrameState {
        executable: 0,
        pc: 0,
        mode: crate::code::ResumeMode::ResumeAt,
        values: ak::ZoneVec::new_in(crate::test_zone()),
        in_frame: ak::ZoneVec::new_in(crate::test_zone()),
        parent: None,
        passed_argument_count: None,
        legacy_arguments: 0..0,
    }
}

fn check_shape(shapes: &[u64]) -> Op<'static> {
    Op::CheckShape {
        shapes: crate::test_zone().alloc_slice_from_iter(shapes.iter().map(|shape| crate::ir::ShapeCheck {
            shape: crate::snapshot::CellId::from_address(*shape),
            dictionary_generation: None,
        })),
    }
}

fn eliminate_checks(graph: &mut Graph) {
    super::check_elimination::run(graph, crate::test_zone(), &mut crate::test_steps());
    verify(graph).unwrap();
}

/// What uses a check that is removed depends on the check that established what it tests, and not on whatever checked
/// the value last.
#[test]
fn uses_of_removed_checks_depend_on_what_established_them() {
    use crate::ir::ElementsKind;
    let elements = || Op::CheckElements {
        kind: ElementsKind::Packed,
    };
    // The elements check refines the value that the first shape check did, so it stands for both.
    let (mut graph, checks, load) = checks_before_a_load(&[
        (Op::CheckObject, None),
        (check_shape(&[16]), Some(0)),
        (elements(), Some(1)),
        (check_shape(&[16, 32]), Some(2)),
    ]);
    eliminate_checks(&mut graph);
    assert!(!graph.blocks[0].body.contains(&checks[3]));
    assert_eq!(graph.node(load).inputs[0], checks[2]);

    // The first shape check depends on all that the second one's input does.
    let (mut graph, checks, load) = checks_before_a_load(&[
        (Op::CheckObject, None),
        (check_shape(&[16]), Some(0)),
        (elements(), Some(0)),
        (check_shape(&[16]), Some(0)),
    ]);
    eliminate_checks(&mut graph);
    assert!(!graph.blocks[0].body.contains(&checks[3]));
    assert_eq!(graph.node(load).inputs[0], checks[1]);

    // No value depends on both checks, so the last one stays.
    let (mut graph, checks, load) = checks_before_a_load(&[
        (Op::CheckObject, None),
        (check_shape(&[16]), Some(0)),
        (elements(), Some(0)),
        (check_shape(&[16]), Some(2)),
    ]);
    eliminate_checks(&mut graph);
    assert!(graph.blocks[0].body.contains(&checks[3]));
    assert_eq!(graph.node(load).inputs[0], checks[3]);
}

/// Where paths that established a shape with different checks meet, a check of it stays, even if both paths have the
/// same check of something else.
#[test]
fn checks_known_from_different_paths_stay() {
    let (mut graph, condition) = diamond();
    let object = node(&mut graph, Op::LoadSlot { slot: 5 }, vec![], Some(Repr::Tagged));
    let check = |graph: &mut Graph<'static>, block: usize, op: Op<'static>, value: NodeId| {
        let mut inputs = vec![value];
        if matches!(op, Op::CheckShape { .. }) {
            let address = node(graph, Op::CellAddress, vec![value], Some(Repr::Pointer));
            graph.blocks[block].body.push(address);
            inputs.push(address);
        }
        let check = node(graph, op, inputs, Some(Repr::Tagged));
        graph.nodes[check.index()].frame_state = Some(graph.add_frame_state(empty_frame_state()));
        graph.blocks[block].body.push(check);
        check
    };
    graph.blocks[0].body.push(object);
    let is_object = check(&mut graph, 0, Op::CheckObject, object);
    check(&mut graph, 1, check_shape(&[16]), is_object);
    check(&mut graph, 2, check_shape(&[32]), is_object);
    let is_object_again = check(&mut graph, 3, Op::CheckObject, object);
    let shaped = check(&mut graph, 3, check_shape(&[16, 32]), is_object_again);
    let ret = node(&mut graph, Op::Return, vec![shaped], None);
    graph.blocks[3].control = Some(ret);
    verify(&graph).unwrap();
    eliminate_checks(&mut graph);
    assert!(graph.blocks[0].body.starts_with(&[condition]));
    assert!(!graph.blocks[3].body.contains(&is_object_again));
    assert!(graph.blocks[3].body.contains(&shaped));
    assert_eq!(graph.node(shaped).inputs[0], is_object);
}

/// A check that makes no value is no input of the loads that rely on it, so loads after one that stays in a loop stay
/// too, and those before it move out.
#[test]
fn loads_do_not_move_above_checks_without_a_value() {
    use crate::ir::Locations;
    let mut graph = Graph::default();
    for predecessors in [vec![], vec![BlockId(0), BlockId(1)], vec![BlockId(1)]] {
        graph.add_block(Block {
            predecessors: graph.list(&predecessors),
            ..Block::default()
        });
    }
    let object = node(&mut graph, Op::LoadSlot { slot: 0 }, vec![], Some(Repr::Tagged));
    let address = node(&mut graph, Op::CellAddress, vec![object], Some(Repr::Pointer));
    let enter = node(&mut graph, Op::Jump { target: BlockId(1) }, vec![], None);
    graph.blocks[0].body.extend([object, address]);
    graph.blocks[0].control = Some(enter);
    let mut load = |offset| {
        node(
            &mut graph,
            Op::LoadNamed {
                offset,
                holds_data: true,
            },
            vec![object, address],
            Some(Repr::Tagged),
        )
    };
    let (before, after) = (load(0), load(1));
    let assume = node(&mut graph, Op::AssumeValid, vec![], None);
    graph.nodes[assume.index()].frame_state = Some(graph.add_frame_state(empty_frame_state()));
    // NB: The code stays valid for as long as nothing the loop writes can change that.
    let store = node(&mut graph, Op::StoreSlot { slot: 1 }, vec![object], None);
    assert!(!graph.node(store).op.properties().writes.intersects(Locations::NAMED));
    let more = node(
        &mut graph,
        Op::Branch {
            condition: BranchCondition::Undefined,
            if_true: BlockId(1),
            if_false: BlockId(2),
        },
        vec![after],
        None,
    );
    graph.blocks[1].is_loop_header = true;
    graph.blocks[1].body.extend([before, assume, after, store]);
    graph.blocks[1].control = Some(more);
    let ret = node(&mut graph, Op::Return, vec![before], None);
    graph.blocks[2].control = Some(ret);
    verify(&graph).unwrap();

    run_with_dominators(super::licm::run, &mut graph);
    assert!(graph.blocks[0].body.contains(&before));
    assert_eq!(graph.blocks[1].body, vec![assume, after, store]);
}
