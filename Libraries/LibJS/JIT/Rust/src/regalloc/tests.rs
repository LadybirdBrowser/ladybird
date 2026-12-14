/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::ops::RangeInclusive;
use std::sync::atomic::{AtomicU64, Ordering};

use super::*;
use crate::artifact::Artifact;
use crate::artifact::Tail;
use crate::builder::tests::build;
use crate::builder::tests::build_with_layout;
use crate::bytecode::FrameLayout;
use crate::bytecode::Instruction;
use crate::bytecode::Operand;
use crate::bytecode::test_support::*;
use crate::code::ExitKind;
use crate::code::SiteKind;
use crate::code::ValueLocation;
use crate::codegen::sites::SiteSource;
use crate::ir::value;

/// A register allocation, in the zone of the thread of the test.
type Allocated = Allocation<'static>;

fn allocate_with(graph: &Graph, registers: &RegisterSet) -> Allocated {
    allocate(graph, registers, crate::test_zone()).unwrap()
}

#[track_caller]
fn allocate_and_verify(graph: &Graph) -> Allocated {
    let registers = RegisterSet::test_configuration();
    let allocation = allocate_with(graph, &registers);
    if let Err(errors) = verify(graph, &registers, &allocation, crate::test_zone()) {
        panic!("{errors}\n{}", dump_allocation(graph, &allocation));
    }
    allocation
}

fn find_node(graph: &Graph, predicate: impl Fn(&crate::ir::Node) -> bool) -> NodeId {
    let index = graph.nodes.iter().position(predicate).expect("no such node");
    NodeId(u32::try_from(index).unwrap())
}

#[track_caller]
fn assert_text(actual: &str, expected: &str) {
    let expected = expected
        .lines()
        .map(str::trim_end)
        .skip_while(|line| line.is_empty())
        .map(|line| line.strip_prefix("        ").unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(actual.trim_end(), expected.trim_end(), "\nactual:\n{actual}");
}

#[test]
fn straight_line_code() {
    let program = assemble(|_| {
        vec![
            Instruction::Enter,
            Instruction::Mov { dst: r(5), src: c(1) },
            Instruction::Mov { dst: r(6), src: a(0) },
            Instruction::Exp {
                arith_feedback: 0,
                dst: r(7),
                lhs: r(5),
                rhs: r(6),
            },
            Instruction::Return { value: r(7) },
        ]
    });
    let graph = build(&program);
    let allocation = allocate_and_verify(&graph);
    assert_text(
        &dump_allocation(&graph, &allocation).to_string(),
        "
        b0:
          v6 LoadSlot -> r0
          v7 Jump
        b1:
          v14 InitializeFrame temps r1, r2
          v11 CallSlowPath (#10, r0) -> r0
          v12 EmptyToUndefined (r0) -> r1
          moves r1 -> r0
          v13 Return (r0)
        spill slots: 0
        ",
    );
}

#[test]
fn helpers_save_only_values_live_across_the_call() {
    let program = assemble(|_| {
        vec![
            Instruction::NewArray {
                dst: r(7),
                element_count: 1,
                elements: crate::test_zone().alloc_slice_copy(&[a(0)]),
            },
            Instruction::Return { value: r(7) },
        ]
    });
    let mut snapshot = crate::builder::tests::snapshot_for(&program, test_layout());
    snapshot.runtime.array_allocation.slow_path = 1;
    let graph = crate::builder::tests::optimized_graph(&snapshot);
    let mut allocation = allocate_and_verify(&graph);
    let argument = find_node(&graph, |node| node.op == Op::LoadSlot { slot: a(0).raw() });
    let call = find_node(&graph, |node| matches!(node.op, Op::AllocateArray { .. }));
    let Some(Location::Register(register)) = allocation.node(argument).output else {
        panic!("expected the argument in a register");
    };
    let saved = allocation.node(call).live_gprs;
    assert_eq!(saved.len(), 1);
    assert!(saved.contains(Gpr(register)));

    allocation.nodes[call.index()].live_gprs = GprSet::EMPTY;
    let registers = RegisterSet::test_configuration();
    assert!(verify(&graph, &registers, &allocation, crate::test_zone()).is_err());
}

#[test]
fn values_live_across_calls_are_spilled_at_their_definition() {
    // NB: The argument is written later, so its frame slot is no home for the value loaded from it.
    let program = assemble(|_| {
        vec![
            Instruction::Mov { dst: r(6), src: a(0) },
            Instruction::Call {
                call_feedback: 0,
                dst: r(7),
                callee: r(5),
                this_value: r(5),
                argument_count: 1,
                arguments: crate::test_zone().alloc_slice_copy(&[r(6)]),
            },
            Instruction::Mov { dst: a(0), src: r(7) },
            Instruction::Return { value: r(6) },
        ]
    });
    let graph = build(&program);
    let allocation = allocate_and_verify(&graph);
    let argument = find_node(&graph, |node| node.op == Op::LoadSlot { slot: a(0).raw() });
    assert_eq!(frame_home(&graph, argument), None);
    assert!(allocation.node(argument).spill_slot.is_some());
    assert_text(
        &dump_allocation(&graph, &allocation).to_string(),
        "
        b0:
          v6 LoadSlot -> r0
          v7 LoadSlot -> r1 spill s0
          v8 Jump
        b1:
          v9 CallSlowPath (r0, r0, r1) -> r0 exit {6=s0}
          moves s0 -> r0
          v10 Return (r0)
        spill slots: 1
        ",
    );
}

#[test]
fn values_loaded_from_unwritten_slots_are_reloaded_from_the_frame() {
    let program = assemble(|_| {
        vec![
            Instruction::Mov { dst: r(6), src: a(0) },
            Instruction::Call {
                call_feedback: 0,
                dst: r(7),
                callee: r(5),
                this_value: r(5),
                argument_count: 1,
                arguments: crate::test_zone().alloc_slice_copy(&[r(6)]),
            },
            Instruction::Return { value: r(6) },
        ]
    });
    let graph = build(&program);
    let allocation = allocate_and_verify(&graph);
    let argument = find_node(&graph, |node| node.op == Op::LoadSlot { slot: a(0).raw() });
    assert_eq!(frame_home(&graph, argument), Some(a(0).raw()));
    assert_eq!(allocation.node(argument).spill_slot, None);
    assert_text(
        &dump_allocation(&graph, &allocation).to_string(),
        "
        b0:
          v6 LoadSlot -> r0
          v7 LoadSlot -> r1
          v8 Jump
        b1:
          v9 CallSlowPath (r0, r0, r1) -> r0 exit {6=frame12}
          moves frame12 -> r0
          v10 Return (r0)
        spill slots: 0
        ",
    );
}

#[test]
fn many_simultaneously_live_values_are_spilled() {
    let layout = FrameLayout {
        number_of_registers: 16,
        registers_and_locals_count: 16,
        number_of_constants: 2,
        number_of_arguments: 1,
    };
    let registers = || (5..15).map(Operand::from_raw);
    let program = assemble(|_| {
        let mut instructions = registers()
            .map(|dst| Instruction::GetArgumentCount { dst })
            .collect::<Vec<_>>();
        instructions.extend(registers().map(|environment| Instruction::SetLexicalEnvironment { environment }));
        instructions.push(Instruction::Return {
            value: Operand::from_raw(5),
        });
        instructions
    });
    let graph = build_with_layout(&program, layout, &[]);
    let allocation = allocate_and_verify(&graph);
    // Ten values are live at once, but there are only six registers.
    assert!(allocation.spill_slot_count >= 4);
    let reloads = allocation
        .moves()
        .iter()
        .filter(|m| matches!(m.from, Location::Stack(_)))
        .count();
    assert!(reloads >= 4);
}

#[test]
fn if_else_phis_and_truthiness_fallbacks() {
    let program = assemble(|label| {
        vec![
            Instruction::Mov { dst: l(1), src: a(0) },
            Instruction::JumpIf {
                condition: r(5),
                true_target: label(2),
                false_target: label(4),
            },
            Instruction::Mov { dst: l(0), src: c(0) },
            Instruction::Jump { target: label(5) },
            Instruction::Mov { dst: l(0), src: l(1) },
            Instruction::Not { dst: r(6), src: l(0) },
            Instruction::Return { value: r(6) },
        ]
    });
    let graph = build(&program);
    allocate_and_verify(&graph);
}

#[test]
fn nested_loops_with_generic_nodes() {
    let program = assemble(|label| {
        vec![
            Instruction::Enter,
            Instruction::Mov { dst: r(5), src: c(0) },
            Instruction::Mov { dst: l(1), src: a(0) },
            Instruction::JumpLessThan {
                arith_feedback: 0,
                lhs: r(5),
                rhs: l(1),
                true_target: label(4),
                false_target: label(11),
            },
            Instruction::Mov { dst: r(6), src: c(0) },
            Instruction::JumpLessThan {
                arith_feedback: 0,
                lhs: r(6),
                rhs: l(1),
                true_target: label(6),
                false_target: label(9),
            },
            Instruction::Increment {
                arith_feedback: 0,
                dst: r(6),
            },
            Instruction::Mov { dst: l(0), src: r(6) },
            Instruction::Jump { target: label(5) },
            Instruction::Increment {
                arith_feedback: 0,
                dst: r(5),
            },
            Instruction::Jump { target: label(3) },
            Instruction::Add {
                arith_feedback: 0,
                dst: r(7),
                lhs: r(5),
                rhs: l(1),
            },
            Instruction::Return { value: r(7) },
        ]
    });
    let graph = build(&program);
    allocate_and_verify(&graph);
}

#[test]
fn swapping_loop_phis_go_through_a_temp_slot() {
    let program = assemble(|label| {
        vec![
            Instruction::Enter,
            Instruction::Mov { dst: l(0), src: c(0) },
            Instruction::Mov { dst: l(1), src: c(1) },
            Instruction::JumpIf {
                condition: l(0),
                true_target: label(4),
                false_target: label(8),
            },
            Instruction::Mov { dst: r(5), src: l(0) },
            Instruction::Mov { dst: l(0), src: l(1) },
            Instruction::Mov { dst: l(1), src: r(5) },
            Instruction::Jump { target: label(3) },
            Instruction::Return { value: l(1) },
        ]
    });
    let graph = build(&program);
    let allocation = allocate_and_verify(&graph);
    let header = graph.blocks.iter().position(|block| block.is_loop_header).unwrap();
    let back_edge = graph.blocks[header].predecessors[1];
    // NB: The back edge's block starts with the phis in their registers,
    //     like the merge it is, so the swap goes through a temp slot.
    let moves = allocation.block_end_moves(back_edge);
    assert_eq!(moves.len(), 3, "{moves:?}");
    assert!(moves.iter().any(|m| matches!(m.to, Location::Stack(_))), "{moves:?}");
    // The loop header starts with the registers of the block entering the
    // loop: the condition, a phi, stays in r0, with no reload in the loop.
    assert_text(
        &dump_allocation(&graph, &allocation).to_string(),
        "
        b0:
          v6 Jump
        b1:
          moves #0 -> r0, #10 -> r1
          v11 Jump
        b2:
          v12 Phi -> r0
          v13 Phi -> r1
          v14 BranchTruthy (r0)
        b3:
          v15 Jump
        b4:
          v16 Jump
        b5:
          moves r0 -> r1
          v17 ToBoolean (r1) -> r0
          v18 Branch (r0)
        b6:
          moves s0 -> r0, s1 -> r1
          v19 Jump
        b7:
          moves s1 -> r1
          v20 Jump
        b8:
          moves r1 -> r0
          v21 Return (r0)
        b9:
          moves r0 -> s2, r1 -> r0, s2 -> r1
          v22 Jump
        spill slots: 3
        ",
    );
}

#[test]
fn loop_phis_share_spill_slots_with_their_inputs() {
    // Values carried around a loop with calls in it need stack slots. Each
    // phi shares its slot with the value flowing into it over the back edge,
    // so that nothing moves between slots where both are in theirs.
    let program = assemble(|label| {
        vec![
            Instruction::Enter,
            Instruction::Mov { dst: l(0), src: a(0) },
            Instruction::Increment {
                arith_feedback: 0,
                dst: l(0),
            },
            Instruction::Mov { dst: l(1), src: l(0) },
            Instruction::Increment {
                arith_feedback: 0,
                dst: l(1),
            },
            Instruction::Mov { dst: r(6), src: l(1) },
            Instruction::Increment {
                arith_feedback: 0,
                dst: r(6),
            },
            Instruction::JumpIf {
                condition: l(0),
                true_target: label(8),
                false_target: label(12),
            },
            Instruction::Increment {
                arith_feedback: 0,
                dst: l(0),
            },
            Instruction::Increment {
                arith_feedback: 0,
                dst: l(1),
            },
            Instruction::Increment {
                arith_feedback: 0,
                dst: r(6),
            },
            Instruction::Jump { target: label(7) },
            Instruction::Add {
                arith_feedback: 0,
                dst: r(5),
                lhs: l(0),
                rhs: l(1),
            },
            Instruction::Add {
                arith_feedback: 0,
                dst: r(5),
                lhs: r(5),
                rhs: r(6),
            },
            Instruction::Return { value: r(5) },
        ]
    });
    let graph = build(&program);
    let allocation = allocate_and_verify(&graph);
    let header = graph.blocks.iter().position(|block| block.is_loop_header).unwrap();
    let back_edge = graph.blocks[header]
        .predecessors
        .iter()
        .position(|predecessor| predecessor.index() > header)
        .unwrap();
    let (mut shared, mut filled) = (0, 0);
    for phi in &graph.blocks[header].phis {
        let input = graph.node(*phi).inputs[back_edge];
        let (phi_slot, input_slot) = (allocation.node(*phi).spill_slot, allocation.node(input).spill_slot);
        if let (Some(phi_slot), Some(input_slot)) = (phi_slot, input_slot) {
            assert_eq!(phi_slot, input_slot, "{}", dump_allocation(&graph, &allocation));
            shared += 1;
        }
        // NB: Where all inputs fill the slot, the phi needs no store to it.
        if graph
            .node(*phi)
            .inputs
            .iter()
            .all(|input| allocation.node(*input).spill_slot == phi_slot)
        {
            assert_eq!(phi_spill_store(&graph, &allocation, *phi), None);
            filled += 1;
        }
    }
    assert_eq!(shared, 2, "{}", dump_allocation(&graph, &allocation));
    assert!(filled > 0, "{}", dump_allocation(&graph, &allocation));
}

#[test]
fn loops_leave_the_values_they_only_carry_through_in_their_stack_slots() {
    // r(5) to r(9) are live across the call, back in registers before the loop and used only after it. With them in
    // registers, the six registers would not hold the counter, the bound and `last` as well. The loop leaves them in
    // their stack slots, so that its back edge neither reloads them nor stores the counter. r(11) is live across the
    // call too, and the loop only uses it as the input of `last`'s phi: it keeps its register.
    let layout = FrameLayout {
        number_of_registers: 16,
        registers_and_locals_count: 18,
        number_of_constants: 0,
        number_of_arguments: 1,
    };
    let r = Operand::from_raw;
    let (counter, last, argument) = (Operand::from_raw(16), Operand::from_raw(17), Operand::from_raw(18));
    let xor = |arith_feedback, dst, lhs, rhs| Instruction::BitwiseXor {
        arith_feedback,
        dst,
        lhs,
        rhs,
    };
    let program = assemble(|label| {
        vec![
            Instruction::Enter,
            xor(0, r(5), argument, argument),
            xor(1, r(6), r(5), argument),
            xor(2, r(7), r(6), argument),
            xor(3, r(8), r(7), argument),
            xor(4, r(9), r(8), argument),
            xor(14, r(11), r(9), argument),
            Instruction::Call {
                call_feedback: 0,
                dst: r(14),
                callee: r(15),
                this_value: r(15),
                argument_count: 0,
                arguments: &[],
            },
            xor(5, r(10), r(5), r(6)),
            xor(6, r(12), r(7), r(11)),
            Instruction::Mov {
                dst: counter,
                src: r(10),
            },
            Instruction::Mov { dst: last, src: r(5) },
            Instruction::JumpLessThan {
                arith_feedback: 8,
                lhs: counter,
                rhs: r(12),
                true_target: label(13),
                false_target: label(16),
            },
            Instruction::Increment {
                arith_feedback: 9,
                dst: counter,
            },
            Instruction::Mov { dst: last, src: r(11) },
            Instruction::Jump { target: label(12) },
            xor(10, r(13), r(5), r(6)),
            xor(11, r(13), r(13), r(7)),
            xor(12, r(13), r(13), r(8)),
            xor(13, r(13), r(13), r(9)),
            xor(15, r(13), r(13), last),
            Instruction::Return { value: r(13) },
        ]
    });
    let mut snapshot = crate::builder::tests::snapshot_for(&program, layout);
    snapshot.executables[0].feedback.arith = snapshot.add(&[crate::snapshot::arith_feedback::INT32; 16]);
    let graph = crate::builder::tests::optimized_graph(&snapshot);
    let allocation = allocate_and_verify(&graph);
    let header = graph.blocks.iter().position(|block| block.is_loop_header).unwrap();
    assert_eq!(
        graph.blocks[header].phis.len(),
        2,
        "{}",
        dump_allocation(&graph, &allocation)
    );
    let back_edge = *graph.blocks[header]
        .predecessors
        .iter()
        .find(|predecessor| predecessor.index() > header)
        .unwrap();
    assert!(
        allocation
            .block_end_moves(back_edge)
            .iter()
            .all(|m| !matches!(m.from, Location::Stack(_)) && !matches!(m.to, Location::Stack(_))),
        "{}",
        dump_allocation(&graph, &allocation)
    );
    for phi in &graph.blocks[header].phis {
        assert!(
            matches!(allocation.node(*phi).output, Some(Location::Register(_))),
            "{}",
            dump_allocation(&graph, &allocation)
        );
    }
}

#[test]
fn int32_operations_write_over_their_first_input_where_it_dies() {
    // The first XOR's value dies at the second, whose output then takes its
    // register: two-address instructions need no copy of it.
    let program = assemble(|_| {
        vec![
            Instruction::Enter,
            Instruction::BitwiseXor {
                arith_feedback: 0,
                dst: r(5),
                lhs: a(0),
                rhs: a(0),
            },
            Instruction::BitwiseXor {
                arith_feedback: 1,
                dst: r(6),
                lhs: r(5),
                rhs: a(0),
            },
            Instruction::Return { value: r(6) },
        ]
    });
    let mut snapshot = crate::builder::tests::snapshot_for(&program, crate::bytecode::test_support::test_layout());
    snapshot.executables[0].feedback.arith = snapshot.add(&[crate::snapshot::arith_feedback::INT32; 2]);
    let graph = crate::builder::tests::optimized_graph(&snapshot);
    let allocation = allocate_and_verify(&graph);
    let xors = graph
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, node)| {
            node.op
                == Op::Int32Binary {
                    op: crate::ir::BinaryOp::BitwiseXor,
                }
        })
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    assert_eq!(xors.len(), 2, "{}", dump_allocation(&graph, &allocation));
    let second = allocation.node(NodeId::from_index(xors[1]));
    assert_eq!(
        second.output,
        Some(second.inputs[0]),
        "{}",
        dump_allocation(&graph, &allocation)
    );
}

/// The constant in `location` as a value of another representation, if it is a constant.
fn with_other_repr(location: Location) -> Option<Location> {
    match location {
        Location::Constant(bits, Repr::Pointer) => Some(Location::Constant(bits, Repr::Tagged)),
        Location::Constant(bits, _) => Some(Location::Constant(bits, Repr::Pointer)),
        _ => None,
    }
}

/// Checks that the verifier rejects the allocation of `graph` with the representation of any one constant changed, and
/// returns how many constants were inputs, move sources and exit values.
fn check_that_constant_reprs_are_verified(graph: &Graph) -> [usize; 3] {
    let registers = RegisterSet::test_configuration();
    let allocation = allocate_with(graph, &registers);
    verify(graph, &registers, &allocation, crate::test_zone()).unwrap();
    let rejects = |change: &dyn Fn(&mut Allocated)| {
        let mut broken = allocate_with(graph, &registers);
        change(&mut broken);
        verify(graph, &registers, &broken, crate::test_zone()).is_err()
    };
    let mut counts = [0; 3];
    for index in 0..allocation.node_count() {
        let node = NodeId::from_index(index);
        for (input, location) in allocation.node(node).inputs.iter().enumerate() {
            if let Some(other) = with_other_repr(*location) {
                assert!(
                    rejects(&|broken| broken.set_input(node, input, other)),
                    "input {input} of v{index}"
                );
                counts[0] += 1;
            }
        }
        for (exit_value, (_, location)) in allocation.node(node).exit_values.iter().enumerate() {
            if let Some(other) = with_other_repr(*location) {
                assert!(
                    rejects(&|broken| broken.set_exit_value(node, exit_value, other)),
                    "exit value {exit_value} of v{index}"
                );
                counts[2] += 1;
            }
        }
    }
    for (index, m) in allocation.moves().iter().enumerate() {
        if let Some(from) = with_other_repr(m.from) {
            assert!(rejects(&|broken| broken.set_move(index, Move { from, ..*m })), "{m:?}");
            counts[1] += 1;
        }
    }
    counts
}

#[test]
fn the_verifier_checks_the_representation_of_constants() {
    let direct_input = assemble(|_| {
        vec![
            Instruction::Enter,
            Instruction::RightShiftRhsInt32 {
                arith_feedback: 0,
                dst: r(5),
                lhs: a(0),
                rhs: 3,
            },
            Instruction::Return { value: r(5) },
        ]
    });
    let mut snapshot = crate::builder::tests::snapshot_for(&direct_input, crate::bytecode::test_support::test_layout());
    snapshot.executables[0].feedback.arith = snapshot.add(&[crate::snapshot::arith_feedback::INT32]);
    let [inputs, _, _] = check_that_constant_reprs_are_verified(&crate::builder::tests::optimized_graph(&snapshot));
    assert!(inputs > 0);

    let move_source = assemble(|label| {
        vec![
            Instruction::Mov { dst: l(1), src: a(0) },
            Instruction::JumpIf {
                condition: r(5),
                true_target: label(2),
                false_target: label(4),
            },
            Instruction::Mov { dst: l(0), src: c(0) },
            Instruction::Jump { target: label(5) },
            Instruction::Mov { dst: l(0), src: l(1) },
            Instruction::Return { value: l(0) },
        ]
    });
    let [_, moves, _] = check_that_constant_reprs_are_verified(&build(&move_source));
    assert!(moves > 0);

    let exit_value = assemble(|_| {
        vec![
            Instruction::Mov { dst: r(5), src: c(1) },
            Instruction::Mov { dst: r(6), src: a(0) },
            Instruction::Add {
                arith_feedback: 0,
                dst: r(7),
                lhs: r(5),
                rhs: r(6),
            },
            Instruction::Return { value: r(7) },
        ]
    });
    let [_, _, exit_values] =
        check_that_constant_reprs_are_verified(&build_with_layout(&exit_value, test_layout(), &[2]));
    assert!(exit_values > 0);
}

#[test]
fn shift_amounts_are_in_the_targets_shift_register_or_immediates() {
    let program = assemble(|_| {
        vec![
            Instruction::Enter,
            Instruction::BitwiseXorRhsInt32 {
                arith_feedback: 2,
                dst: r(4),
                lhs: a(0),
                rhs: 5,
            },
            Instruction::LeftShift {
                arith_feedback: 0,
                dst: r(5),
                lhs: a(0),
                rhs: r(4),
            },
            Instruction::RightShiftRhsInt32 {
                arith_feedback: 1,
                dst: r(6),
                lhs: r(5),
                rhs: 3,
            },
            Instruction::Return { value: r(6) },
        ]
    });
    let mut snapshot = crate::builder::tests::snapshot_for(&program, crate::bytecode::test_support::test_layout());
    snapshot.executables[0].feedback.arith = snapshot.add(&[crate::snapshot::arith_feedback::INT32; 3]);
    let graph = crate::builder::tests::optimized_graph(&snapshot);
    let shift = |op| find_node(&graph, |node| node.op == Op::Int32Binary { op });
    let (variable, constant) = (
        shift(crate::ir::BinaryOp::LeftShift),
        shift(crate::ir::BinaryOp::RightShift),
    );
    for shift_amount_gpr in [None, Some(3), Some(4)] {
        let registers = RegisterSet {
            shift_amount_gpr,
            ..RegisterSet::test_configuration()
        };
        let allocation = allocate_with(&graph, &registers);
        if let Err(errors) = verify(&graph, &registers, &allocation, crate::test_zone()) {
            panic!("{errors}\n{}", dump_allocation(&graph, &allocation));
        }
        let dump = dump_allocation(&graph, &allocation);
        let amount = allocation.node(variable).inputs[1];
        match shift_amount_gpr {
            Some(register) => assert_eq!(amount, Location::Register(register), "{dump}"),
            None => assert!(matches!(amount, Location::Register(_)), "{dump}"),
        }
        assert!(
            matches!(allocation.node(constant).inputs[1], Location::Constant(bits, _) if bits as u32 == 3),
            "{dump}"
        );
    }
}

#[test]
fn float64_operations_write_over_their_first_input_where_it_dies() {
    // The first product dies at the second, whose output then takes its register, also for non-commutative
    // operations; the argument stays live, so the first product does not take its register.
    let program = assemble(|_| {
        vec![
            Instruction::Enter,
            Instruction::Mul {
                arith_feedback: 0,
                dst: r(5),
                lhs: a(0),
                rhs: a(0),
            },
            Instruction::Sub {
                arith_feedback: 1,
                dst: r(6),
                lhs: r(5),
                rhs: a(0),
            },
            Instruction::Return { value: r(6) },
        ]
    });
    let mut snapshot = crate::builder::tests::snapshot_for(&program, crate::bytecode::test_support::test_layout());
    snapshot.executables[0].feedback.arith = snapshot.add(&[crate::snapshot::arith_feedback::DOUBLE; 2]);
    let graph = crate::builder::tests::optimized_graph(&snapshot);
    let allocation = allocate_and_verify(&graph);
    let binaries = graph
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, node)| matches!(node.op, Op::Float64Binary { .. }))
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    assert_eq!(binaries.len(), 2, "{}", dump_allocation(&graph, &allocation));
    let (first, second) = (
        allocation.node(NodeId::from_index(binaries[0])),
        allocation.node(NodeId::from_index(binaries[1])),
    );
    assert_ne!(
        first.output,
        Some(first.inputs[0]),
        "{}",
        dump_allocation(&graph, &allocation)
    );
    assert_eq!(
        second.output,
        Some(second.inputs[0]),
        "{}",
        dump_allocation(&graph, &allocation)
    );
    assert!(
        matches!(second.output, Some(Location::Register(register)) if register >= FPR_BASE),
        "{}",
        dump_allocation(&graph, &allocation)
    );
}

fn exit_artifact(graph: &Graph, allocation: &Allocation, exit: NodeId) -> crate::artifact::ArtifactWriter<'static> {
    let work = crate::test_zone();
    let mut sites = crate::codegen::sites::SiteScratch::new_in(graph, work).unwrap();
    let mut artifact = crate::artifact::ArtifactWriter::new_in(work);
    SiteSource {
        graph,
        allocation,
        node: exit,
        kind: SiteKind::Exit(ExitKind::NoFeedback),
        stack_slot_offset: &|slot| -8 * (i32::try_from(slot).unwrap() + 1),
        saves: &[],
        work,
        embedded: &crate::relocation::EmbeddedCells::new_in(
            &[],
            crate::codegen::cell_encoding(&crate::snapshot::RuntimeInfo::default()),
            work,
        ),
    }
    .write(&mut sites, &mut artifact)
    .unwrap();
    artifact
}

#[test]
fn exits_find_constants_registers_and_spilled_values() {
    let program = assemble(|_| {
        vec![
            Instruction::Mov { dst: r(5), src: c(1) },
            Instruction::Mov { dst: r(6), src: a(0) },
            Instruction::Add {
                arith_feedback: 0,
                dst: r(7),
                lhs: r(5),
                rhs: r(6),
            },
            Instruction::Return { value: r(7) },
        ]
    });
    let graph = build_with_layout(&program, test_layout(), &[2]);
    let allocation = allocate_and_verify(&graph);
    let exit = find_node(&graph, |node| matches!(node.op, Op::Exit { .. }));
    let mut artifact = exit_artifact(&graph, &allocation, exit);
    let mut words = ak::Column::new(crate::artifact::MAX_WORDS, c"test");
    let layout = artifact.finish(&Tail::default(), &mut words).unwrap();
    let artifact = Artifact::new(&words, &layout);
    let argument = find_node(&graph, |node| node.op == Op::LoadSlot { slot: a(0).raw() });
    let Some(Location::Register(argument_register)) = allocation.node(argument).output else {
        panic!("the argument is in a register");
    };
    assert_eq!(artifact.site_count(), 1);
    let site = artifact.site(0);
    assert_eq!(site.kind(), SiteKind::Exit(ExitKind::NoFeedback));
    assert_eq!(site.frame_count(), 1);
    assert_eq!(site.object_count(), 0);
    assert_eq!(site.inlined_frame_bytes(), 0);
    let frame = site.frame(0);
    assert_eq!(frame.executable(), 0);
    assert_eq!(frame.pc(), program.offsets[2]);
    assert_eq!(frame.mode(), crate::code::ResumeMode::ResumeAt);
    assert_eq!(
        frame.values().collect::<Vec<_>>(),
        [
            (r(5).raw(), ValueLocation::Constant(value::int32(10))),
            (r(6).raw(), ValueLocation::Register(argument_register, Repr::Tagged)),
        ]
    );
    assert!(frame.in_frame().is_empty());
    assert_eq!(frame.passed_argument_count(), None);
    assert_eq!(frame.legacy_arguments(), 0..0);
}

#[test]
fn exit_locations_are_sorted_separately_for_each_frame() {
    use crate::code::{CALLEE_SLOT, ResumeMode};
    use crate::ir::{Block, FrameState};

    let mut graph = Graph::default();
    graph.add_block(Block::default());
    let mut constant = |n| graph.add(Op::Constant(value::int32(n)), &[], Some(Repr::Tagged), 0);
    let first = constant(1);
    let second = constant(2);
    let callee = constant(3);
    let caller = graph.add_frame_state(FrameState {
        executable: 0,
        pc: 0,
        mode: ResumeMode::ResumeAt,
        values: graph.list(&[(0, first), (1, second)]),
        in_frame: graph.list(&[]),
        parent: None,
        passed_argument_count: None,
        legacy_arguments: 0..0,
    });
    let inner = graph.add_frame_state(FrameState {
        executable: 1,
        pc: 0,
        mode: ResumeMode::ResumeAt,
        values: graph.list(&[(1, first), (CALLEE_SLOT, callee), (0, second)]),
        in_frame: graph.list(&[]),
        parent: Some(caller),
        passed_argument_count: Some(1),
        legacy_arguments: 0..1,
    });
    let exit = graph.add(
        Op::Exit {
            kind: ExitKind::NoFeedback,
        },
        &[],
        None,
        0,
    );
    graph.nodes[exit.index()].frame_state = Some(inner);
    graph.blocks[0].control = Some(exit);
    let allocation = allocate_and_verify(&graph);
    let mut artifact = exit_artifact(&graph, &allocation, exit);
    let mut words = ak::Column::new(crate::artifact::MAX_WORDS, c"test");
    let layout = artifact.finish(&Tail::default(), &mut words).unwrap();
    let site = Artifact::new(&words, &layout).site(0);
    let location = |n| ValueLocation::Constant(value::int32(n));
    assert_eq!(
        site.frame(0).values().collect::<Vec<_>>(),
        [(0, location(2)), (1, location(1)), (CALLEE_SLOT, location(3))]
    );
    assert_eq!(site.frame(0).callee(), Some(location(3)));
    assert_eq!(
        site.frame(1).values().collect::<Vec<_>>(),
        [(0, location(1)), (1, location(2))]
    );
}

#[test]
fn the_verifier_finds_values_in_the_wrong_place() {
    let program = assemble(|_| {
        vec![
            Instruction::Mov { dst: r(6), src: a(0) },
            Instruction::Call {
                call_feedback: 0,
                dst: r(7),
                callee: r(5),
                this_value: r(5),
                argument_count: 1,
                arguments: crate::test_zone().alloc_slice_copy(&[r(6)]),
            },
            Instruction::Mov { dst: a(0), src: r(7) },
            Instruction::Return { value: r(6) },
        ]
    });
    let graph = build(&program);
    let registers = RegisterSet::test_configuration();
    let allocation = allocate_with(&graph, &registers);
    verify(&graph, &registers, &allocation, crate::test_zone()).unwrap();

    // Forgetting to spill a value that is live across a call loses it.
    let argument = find_node(&graph, |node| node.op == Op::LoadSlot { slot: a(0).raw() });
    let mut broken = allocate_with(&graph, &registers);
    broken.set_spill_slot(argument, None);
    assert!(verify(&graph, &registers, &broken, crate::test_zone()).is_err());

    // Reading an input from a register that holds something else.
    let call = find_node(&graph, |node| matches!(node.op, Op::CallSlowPath { .. }));
    let mut broken = allocation;
    let Location::Register(register) = broken.node(call).inputs[2] else {
        panic!("the argument is in a register");
    };
    broken.set_input(call, 2, Location::Register((register + 1) % 6));
    assert!(verify(&graph, &registers, &broken, crate::test_zone()).is_err());
}

#[test]
fn the_verifier_finds_values_reloaded_from_frame_slots_that_do_not_hold_them() {
    let program = assemble(|_| {
        vec![
            Instruction::Mov { dst: r(6), src: a(0) },
            Instruction::Call {
                call_feedback: 0,
                dst: r(7),
                callee: r(5),
                this_value: r(5),
                argument_count: 1,
                arguments: crate::test_zone().alloc_slice_copy(&[r(6)]),
            },
            Instruction::Return { value: r(6) },
        ]
    });
    let graph = build(&program);
    let registers = RegisterSet::test_configuration();
    let allocation = allocate_with(&graph, &registers);
    verify(&graph, &registers, &allocation, crate::test_zone()).unwrap();
    let returned = find_node(&graph, |node| matches!(node.op, Op::Return));
    assert_eq!(
        allocation.node(returned).moves_before,
        [Move {
            from: Location::Frame(a(0).raw()),
            to: Location::Register(0),
        }]
    );

    // A frame slot that the code may write is no home.
    let mut written = graph.clone_in(crate::test_zone());
    written.unwritten_slots = ak::ZoneBitSet::new_in(0, written.zone);
    assert!(verify(&written, &registers, &allocation, crate::test_zone()).is_err());

    // Another frame slot holds another value.
    let mut broken = allocate_with(&graph, &registers);
    let wrong_move = Move {
        from: Location::Frame(r(5).raw()),
        ..broken.node(returned).moves_before[0]
    };
    broken.set_move_before(returned, 0, wrong_move);
    assert!(verify(&graph, &registers, &broken, crate::test_zone()).is_err());

    // A store to the slot, which nothing may do, makes it hold another value.
    let mut stored = graph.clone_in(crate::test_zone());
    let undefined = stored.add(Op::Constant(value::UNDEFINED), &[], Some(Repr::Tagged), 0);
    let store = stored.add(Op::StoreSlot { slot: a(0).raw() }, &[undefined], None, 0);
    let block = stored
        .blocks
        .iter()
        .position(|block| block.control == Some(returned))
        .unwrap();
    stored.blocks[block].body.push(store);
    let mut allocation = allocation;
    allocation.push_node(&[], None);
    allocation.push_node(&[Location::Constant(value::UNDEFINED, Repr::Tagged)], None);
    let errors = verify(&stored, &registers, &allocation, crate::test_zone()).unwrap_err();
    assert!(errors.contains("nothing writes"), "{errors}");
}

/// A tiny deterministic random number generator (xorshift64).
pub(crate) struct Random(pub(crate) u64);

impl Random {
    pub(crate) fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    pub(crate) fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound as u64) as usize
    }

    pub(crate) fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
}

/// An instruction whose jump targets are instruction indices.
#[derive(Clone)]
enum Item {
    Plain(Instruction<'static>),
    Jump(usize),
    JumpIf(Operand, usize, usize),
    JumpTrue(Operand, usize),
    JumpFalse(Operand, usize),
    JumpNullish(Operand, usize, usize),
    JumpLessThan(Operand, Operand, usize, usize),
}

/// Generates structured random programs: nested ifs and loops around moves,
/// native and generic instructions, calls and returns.
pub(crate) struct ProgramGenerator {
    random: Random,
    layout: FrameLayout,
    items: Vec<Item>,
    /// Whether to emit GetById (with property caches 0 and 1) and PutById
    /// (with property caches 2 and 3).
    property_access: bool,
}

impl ProgramGenerator {
    fn writable(&mut self) -> Operand {
        let layout = self.layout;
        let count = layout.registers_and_locals_count - 5 + layout.number_of_arguments;
        let index = 5 + u32::try_from(self.random.below(count as usize)).unwrap();
        if index < layout.registers_and_locals_count {
            Operand::from_raw(index)
        } else {
            Operand::from_raw(layout.arguments_base() + index - layout.registers_and_locals_count)
        }
    }

    fn readable(&mut self) -> Operand {
        match self.random.below(10) {
            0 => Operand::from_raw(u32::try_from(self.random.below(5)).unwrap()),
            1 | 2 => Operand::from_raw(
                self.layout.constants_base()
                    + u32::try_from(self.random.below(self.layout.number_of_constants as usize)).unwrap(),
            ),
            _ => self.writable(),
        }
    }

    /// Usually an argument, where the property access tests pass objects.
    fn object_operand(&mut self) -> Operand {
        if self.random.chance(80) {
            let argument = u32::try_from(self.random.below(self.layout.number_of_arguments as usize)).unwrap();
            Operand::from_raw(self.layout.arguments_base() + argument)
        } else {
            self.readable()
        }
    }

    fn plain(&mut self) -> Instruction<'static> {
        if self.property_access && self.random.chance(30) {
            let cache = u32::try_from(self.random.below(2)).unwrap();
            return if self.random.chance(60) {
                Instruction::GetById {
                    dst: self.writable(),
                    base: self.object_operand(),
                    property: crate::bytecode::PropertyKeyTableIndex(0),
                    cache,
                }
            } else {
                Instruction::PutById {
                    base: self.object_operand(),
                    property: crate::bytecode::PropertyKeyTableIndex(0),
                    src: self.readable(),
                    kind: 0,
                    cache: 2 + cache,
                }
            };
        }
        match self.random.below(13) {
            0..=2 => Instruction::Mov {
                dst: self.writable(),
                src: self.readable(),
            },
            3 | 4 => Instruction::MovSrcUndefined { dst: self.writable() },
            5 => Instruction::Add {
                arith_feedback: 0,
                dst: self.writable(),
                lhs: self.readable(),
                rhs: self.readable(),
            },
            6 => Instruction::Increment {
                arith_feedback: 0,
                dst: self.writable(),
            },
            7 => Instruction::Not {
                dst: self.writable(),
                src: self.readable(),
            },
            8 => Instruction::GetLexicalEnvironment { dst: self.writable() },
            9 => Instruction::IsCallable {
                dst: self.writable(),
                value: self.readable(),
            },
            10 => Instruction::SetLexicalEnvironment {
                environment: self.readable(),
            },
            11 => {
                let argument_count = self.random.below(3);
                Instruction::Call {
                    call_feedback: 0,
                    dst: self.writable(),
                    callee: self.readable(),
                    this_value: self.readable(),
                    argument_count: u32::try_from(argument_count).unwrap(),
                    arguments: crate::test_zone().alloc_slice_from_iter((0..argument_count).map(|_| self.readable())),
                }
            }
            _ => Instruction::ToBoolean {
                dst: self.writable(),
                value: self.readable(),
            },
        }
    }

    fn statements(&mut self, depth: usize) {
        for _ in 0..1 + self.random.below(5) {
            match self.random.below(10) {
                0 | 1 if depth < 4 => self.if_else(depth + 1),
                2 if depth < 4 => self.while_loop(depth + 1),
                3 if self.random.chance(15) => {
                    let value = self.readable();
                    self.items.push(Item::Plain(Instruction::Return { value }));
                }
                _ => {
                    let instruction = self.plain();
                    self.items.push(Item::Plain(instruction));
                }
            }
        }
    }

    fn if_else(&mut self, depth: usize) {
        let condition = self.readable();
        let branch = self.items.len();
        self.items.push(Item::Jump(0));
        let then_start = self.items.len();
        self.statements(depth);
        let jump_to_end = self.items.len();
        self.items.push(Item::Jump(0));
        let else_start = self.items.len();
        self.statements(depth);
        let end = self.items.len();
        self.items[jump_to_end] = Item::Jump(end);
        self.items[branch] = match self.random.below(5) {
            0 => Item::JumpIf(condition, then_start, else_start),
            1 => Item::JumpFalse(condition, else_start),
            2 => Item::JumpTrue(condition, else_start),
            3 => Item::JumpNullish(condition, then_start, else_start),
            _ => Item::JumpLessThan(condition, self.readable(), then_start, else_start),
        };
    }

    fn while_loop(&mut self, depth: usize) {
        let header = self.items.len();
        let condition = self.readable();
        self.items.push(Item::Jump(0));
        let body = self.items.len();
        self.statements(depth);
        self.items.push(Item::Jump(header));
        let end = self.items.len();
        self.items[header] = match self.random.below(3) {
            0 => Item::JumpFalse(condition, end),
            1 => Item::JumpIf(condition, body, end),
            _ => Item::JumpLessThan(condition, self.readable(), body, end),
        };
    }

    pub(crate) fn generate(seed: u64, layout: FrameLayout) -> Program {
        Self::generate_with(seed, layout, false)
    }

    pub(crate) fn generate_with(seed: u64, layout: FrameLayout, property_access: bool) -> Program {
        let mut generator = Self {
            random: Random(seed),
            layout,
            items: vec![Item::Plain(Instruction::Enter)],
            property_access,
        };
        generator.statements(0);
        let value = generator.readable();
        generator.items.push(Item::Plain(Instruction::Return { value }));
        let items = generator.items;
        assemble(|label| {
            items
                .iter()
                .map(|item| match item.clone() {
                    Item::Plain(instruction) => instruction,
                    Item::Jump(target) => Instruction::Jump { target: label(target) },
                    Item::JumpIf(condition, if_true, if_false) => Instruction::JumpIf {
                        condition,
                        true_target: label(if_true),
                        false_target: label(if_false),
                    },
                    Item::JumpTrue(condition, target) => Instruction::JumpTrue {
                        condition,
                        target: label(target),
                    },
                    Item::JumpFalse(condition, target) => Instruction::JumpFalse {
                        condition,
                        target: label(target),
                    },
                    Item::JumpNullish(condition, if_true, if_false) => Instruction::JumpNullish {
                        condition,
                        true_target: label(if_true),
                        false_target: label(if_false),
                    },
                    Item::JumpLessThan(lhs, rhs, if_true, if_false) => Instruction::JumpLessThan {
                        arith_feedback: 0,
                        lhs,
                        rhs,
                        true_target: label(if_true),
                        false_target: label(if_false),
                    },
                })
                .collect()
        })
    }
}

/// Marks `blocks` cold and lays the graph out like the passes do.
fn make_cold(graph: &mut Graph, blocks: &[BlockId]) {
    for block in blocks {
        graph.blocks[block.index()].is_cold = true;
    }
    crate::passes::edit::move_cold_blocks_last(graph, crate::test_zone());
    if let Err(errors) = crate::passes::verify::verify_with(graph, &crate::test_work()) {
        panic!("{errors}\n{}", crate::ir::dump(graph, &test_layout()));
    }
}

#[test]
fn cold_blocks_cost_the_code_around_them_no_spills() {
    // The then branch is cold: the value in l(1), live across it, and the
    // phi of l(0) at the join stay in registers.
    let program = assemble(|label| {
        vec![
            Instruction::Mov { dst: l(1), src: a(0) },
            Instruction::JumpNullish {
                condition: r(5),
                true_target: label(2),
                false_target: label(4),
            },
            Instruction::Mov { dst: l(0), src: c(0) },
            Instruction::Jump { target: label(5) },
            Instruction::Mov { dst: l(0), src: r(5) },
            Instruction::Add {
                arith_feedback: 0,
                dst: r(6),
                lhs: l(0),
                rhs: l(1),
            },
            Instruction::Return { value: r(6) },
        ]
    });
    let mut graph = build(&program);
    let then_block = (0..graph.blocks.len())
        .map(|index| BlockId(u32::try_from(index).unwrap()))
        .find(|block| graph.block(*block).bytecode_start == Some(program.offsets[2]))
        .expect("the then branch has a block");
    make_cold(&mut graph, &[then_block]);
    let join = (0..graph.blocks.len())
        .map(|index| BlockId(u32::try_from(index).unwrap()))
        .find(|block| liveness::state_predecessor(&graph, *block).is_some())
        .expect("the join has a state predecessor");
    let allocation = allocate_and_verify(&graph);
    let kept = find_node(&graph, |node| node.op == Op::LoadSlot { slot: a(0).raw() });
    assert_eq!(allocation.node(kept).spill_slot, None);
    let phi = graph.block(join).phis[0];
    assert!(matches!(allocation.node(phi).output, Some(Location::Register(_))));
    assert_eq!(allocation.node(phi).spill_slot, None);
    assert_eq!(
        allocation.spill_slot_count, 1,
        "only the cycle temp of the cold block's moves"
    );
}

/// Run `check` for each seed in `seeds`, spread over as many threads as there are cores.
fn for_each_seed(seeds: RangeInclusive<u64>, check: impl Fn(u64) + Sync) {
    let next_seed = AtomicU64::new(*seeds.start());
    let threads = std::thread::available_parallelism().map_or(1, |count| count.get());
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                loop {
                    let seed = next_seed.fetch_add(1, Ordering::Relaxed);
                    if seed > *seeds.end() {
                        break;
                    }
                    check(seed);
                }
            });
        }
    });
}

#[test]
fn random_structured_programs_with_cold_blocks_allocate_correctly() {
    let layout = FrameLayout {
        number_of_registers: 12,
        registers_and_locals_count: 16,
        number_of_constants: 2,
        number_of_arguments: 2,
    };
    for_each_seed(1..=1000, |seed| {
        let program = ProgramGenerator::generate(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15), layout);
        let mut graph = build_with_layout(&program, layout, &[]);
        let mut random = Random(seed);
        let osr_blocks = graph.osr_entries.iter().map(|(_, block)| *block).collect::<Vec<_>>();
        let cold = (1..graph.blocks.len())
            .map(|index| BlockId(u32::try_from(index).unwrap()))
            .filter(|block| !graph.block(*block).is_loop_header && !osr_blocks.contains(block) && random.chance(25))
            .collect::<Vec<_>>();
        for block in &cold {
            graph.blocks[block.index()].is_cold = true;
        }
        crate::passes::edit::move_cold_blocks_last(&mut graph, crate::test_zone());
        if let Err(errors) = crate::passes::verify::verify_with(&graph, &crate::test_work()) {
            panic!("seed {seed}: {errors}\n{}", crate::ir::dump(&graph, &layout));
        }
        let registers = RegisterSet::test_configuration();
        let work = crate::test_work();
        let allocation = allocate(&graph, &registers, &work).unwrap();
        if let Err(errors) = verify(&graph, &registers, &allocation, &work) {
            panic!(
                "seed {seed}: {errors}\n{}\n{}",
                crate::ir::dump(&graph, &layout),
                dump_allocation(&graph, &allocation)
            );
        }
    });
}

#[test]
fn random_structured_programs_allocate_correctly() {
    let layout = FrameLayout {
        number_of_registers: 12,
        registers_and_locals_count: 16,
        number_of_constants: 2,
        number_of_arguments: 2,
    };
    for_each_seed(1..=2000, |seed| {
        let program = ProgramGenerator::generate(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15), layout);
        let mut random = Random(seed);
        let never_ran = (0..program.offsets.len())
            .filter(|_| random.chance(3))
            .collect::<Vec<_>>();
        let graph = build_with_layout(&program, layout, &never_ran);
        let registers = RegisterSet::test_configuration();
        let work = crate::test_work();
        let allocation = allocate(&graph, &registers, &work).unwrap();
        if let Err(errors) = verify(&graph, &registers, &allocation, &work) {
            panic!(
                "seed {seed}: {errors}\n{}\n{}",
                crate::ir::dump(&graph, &layout),
                dump_allocation(&graph, &allocation)
            );
        }
    });
}

#[test]
fn float64_values_get_floating_point_registers() {
    let program = assemble(|_| {
        vec![
            Instruction::Enter,
            Instruction::Call {
                call_feedback: 0,
                dst: r(5),
                callee: r(6),
                this_value: r(7),
                argument_count: 1,
                arguments: crate::test_zone().alloc_slice_copy(&[a(0)]),
            },
            Instruction::Return { value: r(5) },
        ]
    });
    let mut snapshot = crate::builder::tests::snapshot_for(&program, test_layout());
    snapshot.runtime.layout.builtin_math_sqrt = 13;
    snapshot.executables[0].feedback.call = snapshot.add(&[crate::snapshot::CallFeedbackSnapshot {
        target_builtin: Some(13),
        ..Default::default()
    }]);
    let mut graph = crate::builder::build_graph_with_feedback(&snapshot, Some(&|_| true), crate::test_zone()).unwrap();
    crate::passes::optimize(
        &mut graph,
        &snapshot.executables[0].layout,
        true,
        &mut crate::test_work(),
        &mut crate::test_steps(),
    )
    .unwrap();
    let allocation = allocate_and_verify(&graph);
    let mut floats = 0;
    for (index, node) in graph.nodes.iter().enumerate() {
        let output = allocation.node(NodeId::from_index(index)).output;
        match (node.repr, output) {
            (Some(Repr::Float64), Some(Location::Register(register))) => {
                assert!(register >= FPR_BASE, "v{index} is a float64 in r{register}");
                floats += 1;
            }
            (_, Some(Location::Register(register))) => {
                assert!(
                    register < FPR_BASE,
                    "v{index} is in the floating point register r{register}"
                );
            }
            _ => {}
        }
    }
    assert!(floats >= 2, "{}", dump_allocation(&graph, &allocation));
}
