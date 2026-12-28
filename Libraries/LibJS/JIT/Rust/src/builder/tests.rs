/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::bytecode::test_support::*;
use crate::snapshot::ExecutableSnapshot;
use crate::snapshot::List;

/// `graph` as text (see `crate::ir::dump()`).
fn dump(graph: &Graph, layout: &crate::bytecode::FrameLayout) -> String {
    crate::ir::dump(graph, layout).to_string()
}

/// The constants of `test_layout()`: c0 is 0 and c1 is 10.
pub(crate) fn test_constants() -> Vec<u64> {
    vec![value::int32(0), value::int32(10)]
}

/// Adds `program` to `snapshot` as its next executable. Its `bytecode_address` points at a copy of the bytecode that
/// stays where it is for the rest of the test run: compiled code has the address, and the pools of a snapshot move
/// when they grow.
pub(crate) fn add_program(snapshot: &mut Snapshot, program: &Program, layout: FrameLayout) {
    let code: &'static [u8] = Box::leak(program.bytes.clone().into_boxed_slice());
    let executable = ExecutableSnapshot {
        bytecode: snapshot.add(code),
        bytecode_address: code.as_ptr() as u64,
        layout,
        constants: snapshot.add(&test_constants()),
        exception_handlers: snapshot.add(&program.handlers),
        ..ExecutableSnapshot::default()
    };
    snapshot.add_executable(executable);
}

/// A snapshot of `program`.
pub(crate) fn snapshot_for(program: &Program, layout: FrameLayout) -> Snapshot {
    let mut snapshot = Snapshot::new();
    add_program(&mut snapshot, program, layout);
    // NB: The functions of the tests run in the realm of the compiled code.
    snapshot.runtime.realm = CellId::from_address(inlining::REALM);
    snapshot
}

/// Builds the graph of `program` with `test_layout()`. The instructions with
/// the indices in `never_ran` are treated as never having run.
pub(crate) fn build_with_layout(program: &Program, layout: FrameLayout, never_ran: &[usize]) -> Graph<'static> {
    let snapshot = snapshot_for(program, layout);
    let never_ran_pcs = never_ran
        .iter()
        .map(|index| program.offsets[*index])
        .collect::<Vec<_>>();
    let mut graph =
        build_graph_with_feedback(&snapshot, Some(&|pc| !never_ran_pcs.contains(&pc)), crate::test_zone()).unwrap();
    crate::passes::optimize(
        &mut graph,
        &layout,
        true,
        &mut crate::test_work(),
        &mut crate::test_steps(),
    )
    .unwrap();
    graph
}

/// Builds and optimizes the graph of `snapshot`, like compilation does.
pub(crate) fn optimized_graph(snapshot: &Snapshot) -> Graph<'static> {
    let mut graph = build_graph(snapshot, crate::test_zone()).unwrap();
    crate::passes::optimize(
        &mut graph,
        &snapshot.executables[0].layout,
        true,
        &mut crate::test_work(),
        &mut crate::test_steps(),
    )
    .unwrap();
    graph
}

pub(crate) fn build(program: &Program) -> Graph<'static> {
    build_with_layout(program, test_layout(), &[])
}

#[test]
fn executable_analyses_are_lazy_and_borrowed_by_independent_walks() {
    let program = assemble(|_| vec![Instruction::Return { value: c(0) }]);
    let snapshot = snapshot_for(&program, test_layout());
    let executable = &snapshot.executables[0];
    let cache = OnceCell::new();
    let decoded = decoded_function(&snapshot, executable, &cache, crate::test_zone()).unwrap();
    assert!(decoded.analysis.get().is_none());
    assert!(std::ptr::eq(
        decoded,
        decoded_function(&snapshot, executable, &cache, crate::test_zone()).unwrap()
    ));
    let mut first = Function::new(&snapshot, 0, decoded, false, crate::test_zone()).unwrap();
    first.start_walk();
    let mut second = Function::new(&snapshot, 0, decoded, false, crate::test_zone()).unwrap();
    second.start_walk();
    assert!(std::ptr::eq(first.cfg, second.cfg));
    assert!(std::ptr::eq(first.liveness, second.liveness));
    assert_eq!(first.instructions.as_ptr(), second.instructions.as_ptr());
    first.started[0] = true;
    assert!(!second.started[0]);
}

#[test]
fn cached_liveness_keeps_legacy_arguments_only_for_inlined_walks() {
    for first_mode in [false, true] {
        let program = assemble(|_| vec![Instruction::Return { value: c(0) }]);
        let layout = test_layout();
        let snapshot = snapshot_for(&program, layout);
        let executable = &snapshot.executables[0];
        let cache = OnceCell::new();
        let decoded = decoded_function(&snapshot, executable, &cache, crate::test_zone()).unwrap();
        let first = Function::new(&snapshot, 0, decoded, first_mode, crate::test_zone()).unwrap();
        let second = Function::new(&snapshot, 0, decoded, !first_mode, crate::test_zone()).unwrap();
        let live_in = |function: &Function<'_>, slot| {
            let mut live = ak::ZoneBitSet::new_in(0, crate::test_zone());
            function.liveness.live_in(0, &mut live);
            live.contains(slot)
        };
        assert!(std::ptr::eq(first.cfg, second.cfg));
        let argument_slot = layout
            .tracked_index(Operand::from_raw(layout.arguments_base()))
            .unwrap();
        assert_eq!(live_in(&first, argument_slot), first_mode);
        assert_eq!(live_in(&second, argument_slot), !first_mode);
        let repeated = Function::new(&snapshot, 0, decoded, first_mode, crate::test_zone()).unwrap();
        assert!(std::ptr::eq(first.liveness, repeated.liveness));
    }
}

fn dump_of(program: &Program) -> String {
    dump(&build(program), &test_layout())
}

/// Whether `line` matches `pattern`, where `[[NAME]]` stands for a value,
/// block or frame state name (`v3`, `b2`, `fs0`): the one `NAME` was bound
/// to by an earlier match, or any, which binds `NAME` to it.
fn matches_line(pattern: &str, line: &str, bindings: &mut std::collections::HashMap<String, String>) -> bool {
    let mut new_bindings = bindings.clone();
    let (mut pattern, mut line) = (pattern, line);
    while !pattern.is_empty() {
        if let Some(rest) = pattern.strip_prefix("[[")
            && rest.starts_with(|c: char| c.is_ascii_uppercase())
        {
            let (name, rest) = rest.split_once("]]").expect("names are closed");
            let letters = line.len() - line.trim_start_matches(|c: char| c.is_ascii_lowercase()).len();
            let digits = line[letters..].len() - line[letters..].trim_start_matches(|c: char| c.is_ascii_digit()).len();
            if letters == 0 || digits == 0 {
                return false;
            }
            let (token, after) = line.split_at(letters + digits);
            match new_bindings.get(name) {
                Some(bound) if bound != token => return false,
                Some(_) => {}
                None if new_bindings.values().any(|bound| bound == token) => return false,
                None => {
                    new_bindings.insert(name.to_string(), token.to_string());
                }
            }
            (pattern, line) = (rest, after);
            continue;
        }
        let mut characters = pattern.chars();
        let character = characters.next().expect("the pattern is not empty");
        let Some(after) = line.strip_prefix(character) else {
            return false;
        };
        (pattern, line) = (characters.as_str(), after);
    }
    if !line.is_empty() {
        return false;
    }
    *bindings = new_bindings;
    true
}

/// Checks that the lines of `checks` match lines of `actual` in order (see
/// `matches_line()`), ignoring indentation, so that the dumps tests expect do
/// not depend on how nodes, blocks and frame states are numbered.
#[track_caller]
fn assert_dump(actual: &str, checks: &str) {
    let lines = actual.lines().map(str::trim).collect::<Vec<_>>();
    let mut bindings = std::collections::HashMap::new();
    let mut next = 0;
    for check in checks.lines().map(str::trim).filter(|check| !check.is_empty()) {
        let Some(found) = (next..lines.len()).find(|index| matches_line(check, lines[*index], &mut bindings)) else {
            panic!("no line after line {next} matches '{check}'\nactual:\n{actual}");
        };
        next = found + 1;
    }
}

#[test]
fn dump_checks_bind_each_name_to_one_value() {
    let mut bindings = std::collections::HashMap::new();
    assert!(matches_line(
        "[[A]] = Phi ([[A]], [[B]])",
        "v1 = Phi (v1, v2)",
        &mut bindings
    ));
    assert!(!matches_line("[[B]] = Phi ([[A]])", "v3 = Phi (v1)", &mut bindings));
    assert!(!matches_line("[[C]] = Phi ([[A]])", "v2 = Phi (v1)", &mut bindings));
    assert!(matches_line(
        "Return ([[C]]) [[[F]]]",
        "Return (v3) [fs0]",
        &mut bindings
    ));
}

/// Whether the graph's only `Return` returns the `undefined` of an empty
/// value.
fn returns_undefined_for_empty(graph: &Graph) -> bool {
    let returned = graph
        .blocks
        .iter()
        .filter_map(|block| block.control)
        .filter(|control| graph.node(*control).op == Op::Return)
        .map(|control| graph.node(control).inputs[0])
        .collect::<Vec<_>>();
    assert_eq!(returned.len(), 1);
    graph.node(returned[0]).op == Op::EmptyToUndefined
}

#[test]
fn only_returns_of_values_that_may_be_empty_check_for_the_empty_value() {
    let returns = |value| assemble(|_| vec![Instruction::Enter, Instruction::Return { value }]);
    assert!(!returns_undefined_for_empty(&build(&returns(a(0)))));
    // A local that nothing assigned is known to be empty.
    assert!(!returns_undefined_for_empty(&build(&returns(l(0)))));
    let returns_exp = assemble(|_| {
        vec![
            Instruction::Exp {
                arith_feedback: 0,
                dst: r(5),
                lhs: a(0),
                rhs: c(1),
            },
            Instruction::Return { value: r(5) },
        ]
    });
    assert!(returns_undefined_for_empty(&build(&returns_exp)));
}

#[test]
fn straight_line_code_renames_moves_and_passes_values_to_slow_paths() {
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
            Instruction::Mov { dst: l(0), src: r(7) },
            Instruction::Return { value: l(0) },
        ]
    });
    assert_dump(
        &dump_of(&program),
        "
        [[B0]]:
          [[V5]] = LoadSlot a0
          Jump [[B1]]
        [[B1]] (pc 0) <- [[B0]]:
          InitializeFrame
          [[V6]] = CallSlowPath Exp @7 (#10, [[V5]]) [[[FS0]]]
          [[V7]] = EmptyToUndefined ([[V6]])
          Return ([[V7]])
        frame states:
          [[FS0]]: pc 7 after -> r7 {} frame [r7]
        ",
    );
}

#[test]
fn if_else_merges_with_phis() {
    let program = assemble(|label| {
        vec![
            Instruction::Mov { dst: l(1), src: a(0) },
            Instruction::JumpFalse {
                condition: r(5),
                target: label(4),
            },
            Instruction::Mov { dst: l(0), src: c(0) },
            Instruction::Jump { target: label(5) },
            Instruction::Mov { dst: l(0), src: c(1) },
            Instruction::Exp {
                arith_feedback: 0,
                dst: r(6),
                lhs: l(0),
                rhs: l(1),
            },
            Instruction::Return { value: r(6) },
        ]
    });
    assert_dump(
        &dump_of(&program),
        "
        [[B0]]:
          [[V2]] = LoadSlot r5
          [[V1]] = LoadSlot a0
          Jump [[B1]]
        [[B1]] (pc 0) <- [[B0]]:
          BranchTruthy ([[V2]]) -> [[B2]], [[B3]], fallback [[B4]]
        [[B2]] <- [[B1]]:
          Jump [[B7]]
        [[B3]] <- [[B1]]:
          Jump [[B8]]
        [[B4]] <- [[B1]]:
          [[V6]]:bool = ToBoolean ([[V2]])
          BranchBool ([[V6]]) -> [[B5]], [[B6]]
        [[B5]] <- [[B4]]:
          Jump [[B7]]
        [[B6]] <- [[B4]]:
          Jump [[B8]]
        [[B7]] (pc 9) <- [[B2]], [[B5]]:
          Jump [[B9]]
        [[B8]] (pc 17) <- [[B3]], [[B6]]:
          Jump [[B9]]
        [[B9]] (pc 20) <- [[B7]], [[B8]]:
          [[V14]] = Phi (#0, #10)
          [[V15]] = CallSlowPath Exp @20 ([[V14]], [[V1]]) [[[FS0]]]
          [[V16]] = EmptyToUndefined ([[V15]])
          Return ([[V16]])
        frame states:
          [[FS0]]: pc 20 after -> r6 {} frame [r6]
        ",
    );
}

#[test]
fn writes_to_constant_operands_go_to_the_frame() {
    // The interpreter writes the frame's copy of a constant; later reads see it.
    let program = assemble(|_| {
        vec![
            Instruction::Mov { dst: c(0), src: a(0) },
            Instruction::ToString { dst: c(1), value: c(0) },
            Instruction::Mov { dst: r(5), src: c(1) },
            Instruction::Return { value: r(5) },
        ]
    });
    assert_dump(
        &dump_of(&program),
        "
        [[B0]]:
          [[V1]] = LoadSlot a0
          Jump [[B1]]
        [[B1]] (pc 0) <- [[B0]]:
          StoreSlot c0 ([[V1]])
          [[V3]] = LoadSlot c0
          CallSlowPath ToString @3 ([[V3]]) [[[FS0]]]
          [[V5]] = LoadSlot c1
          [[V6]] = EmptyToUndefined ([[V5]])
          Return ([[V6]])
        frame states:
          [[FS0]]: pc 3 after -> c1 {}
        ",
    );
}

#[test]
fn loop_headers_inside_a_loop_body_add_their_phis_to_it() {
    use crate::bytecode::cfg::Cfg;
    use crate::bytecode::cfg::Loop;
    use ak::ZoneBitSet;

    let zone = crate::test_zone();
    // Loop 1's header lies in loop 0's body, but loop 1 extends outside it,
    // as `finally` dispatch can make happen. Loop 1 assigns slot 7.
    let assigned = |slots: &[usize]| {
        let mut set = ZoneBitSet::new_in(10, zone);
        slots.iter().for_each(|slot| set.insert(*slot));
        set
    };
    let cfg = Cfg {
        blocks: ZoneVec::new_in(zone),
        reverse_post_order: ZoneVec::new_in(zone),
        loops: ZoneVec::from_iter_in(
            [
                Loop {
                    header: 1,
                    back_edge_sources: ZoneVec::from_slice_in(&[3], zone),
                    blocks: ZoneVec::from_slice_in(&[1, 2, 3], zone),
                    assigned_slots: assigned(&[5]),
                },
                Loop {
                    header: 2,
                    back_edge_sources: ZoneVec::from_slice_in(&[4], zone),
                    blocks: ZoneVec::from_slice_in(&[0, 2, 4], zone),
                    assigned_slots: assigned(&[7]),
                },
            ],
            zone,
        ),
    };
    let slots = loop_phi_slots(&cfg, zone);
    assert_eq!(slots[0].iter().collect::<Vec<_>>(), [5, 7]);
    assert_eq!(slots[1].iter().collect::<Vec<_>>(), [7]);
}

#[test]
fn instructions_whose_feedback_is_empty_never_ran() {
    let program = assemble(|_| {
        vec![
            Instruction::Mov { dst: r(5), src: a(0) },
            Instruction::Add {
                arith_feedback: 1,
                dst: r(6),
                lhs: r(5),
                rhs: r(5),
            },
            Instruction::Return { value: r(6) },
        ]
    });
    let compile = |arith: Vec<u8>, exit_sites: Vec<(u32, crate::code::ExitKind)>| {
        let mut snapshot = snapshot_for(&program, test_layout());
        snapshot.executables[0].feedback.arith = snapshot.add(&arith);
        snapshot.executables[0].exit_sites = snapshot.add(&exit_sites);
        dump(&optimized_graph(&snapshot), &test_layout())
    };
    let add_pc = program.offsets[1];
    assert!(compile(vec![0, 0], Vec::new()).contains("Exit NoFeedback"));
    assert!(!compile(vec![0, 1], Vec::new()).contains("Exit"));
    // Without feedback to go by, instructions count as having run.
    assert!(!compile(Vec::new(), Vec::new()).contains("Exit"));
    // An instruction that already exited because it looked unexecuted is compiled.
    assert!(!compile(vec![0, 0], vec![(add_pc, crate::code::ExitKind::NoFeedback)]).contains("Exit"));
}

#[test]
fn no_feedback_exit_covers_the_rest_of_its_block_only() {
    let program = assemble(|label| {
        let add = |slot| Instruction::Add {
            arith_feedback: slot,
            dst: r(5),
            lhs: a(0),
            rhs: a(0),
        };
        vec![
            add(0),
            add(1),
            Instruction::JumpFalse {
                condition: r(5),
                target: label(5),
            },
            add(2),
            Instruction::Return { value: r(5) },
            Instruction::Return { value: r(5) },
        ]
    });
    let mut snapshot = snapshot_for(&program, test_layout());
    snapshot.executables[0].feedback.arith = snapshot.add(&[0, 0, 0]);
    snapshot.executables[0].exit_sites = snapshot.add(&[(program.offsets[0], crate::code::ExitKind::NoFeedback)]);
    let graph = optimized_graph(&snapshot);
    let exits = graph
        .nodes
        .iter()
        .filter_map(|node| match node.op {
            Op::Exit {
                kind: crate::code::ExitKind::NoFeedback,
            } => node.frame_state.map(|state| graph.frame_state(state).pc),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(exits, [program.offsets[3]]);
}

#[test]
fn unsupported_instructions_fail_cleanly() {
    let program = assemble(|_| {
        vec![
            Instruction::Catch {
                value_feedback: 0,
                dst: r(5),
            },
            Instruction::Return { value: r(5) },
        ]
    });
    let snapshot = snapshot_for(&program, test_layout());
    let failure = build_graph(&snapshot, crate::test_zone()).unwrap_err();
    assert!(matches!(
        failure,
        CompileFailure::UnsupportedInstruction {
            pc: 0,
            opcode: crate::bytecode::OpCode::Catch,
            ..
        }
    ));
}

#[test]
fn nested_loops_get_phis_for_slots_slow_paths_assign() {
    let program = assemble(|label| {
        vec![
            Instruction::Enter,
            Instruction::Mov { dst: r(5), src: c(0) },
            Instruction::JumpLessThan {
                arith_feedback: 0,
                lhs: r(5),
                rhs: a(0),
                true_target: label(3),
                false_target: label(9),
            },
            Instruction::Mov { dst: r(6), src: c(0) },
            Instruction::JumpLessThan {
                arith_feedback: 0,
                lhs: r(6),
                rhs: a(0),
                true_target: label(5),
                false_target: label(7),
            },
            Instruction::Exp {
                arith_feedback: 0,
                dst: r(6),
                lhs: r(6),
                rhs: c(1),
            },
            Instruction::Jump { target: label(4) },
            Instruction::Exp {
                arith_feedback: 0,
                dst: r(5),
                lhs: r(5),
                rhs: c(1),
            },
            Instruction::Jump { target: label(2) },
            Instruction::Return { value: r(5) },
        ]
    });
    assert_dump(
        &dump_of(&program),
        "
        [[B0]]:
          [[V7]] = LoadSlot a0
          Jump [[B1]]
        [[B1]] (pc 0) <- [[B0]]:
          Jump [[B2]]
        [[B2]] (pc 4) <- [[B1]], [[B10]] loop:
          [[V6]] = Phi (#0, [[V20]])
          EnsureFrameInitialized
          [[V8]]:int32 = CallSlowPath JumpLessThan @4 ([[V6]], [[V7]]) [[[FS0]]]
          BranchOnPc @17 ([[V8]]) -> [[B6]], [[B5]]
        [[B5]] (pc 55) <- [[B2]]:
          [[RESULT]] = EmptyToUndefined ([[V6]])
          Return ([[RESULT]])
        [[B6]] (pc 17) <- [[B2]]:
          Jump [[B7]]
        [[B7]] (pc 20) <- [[B6]], [[B11]] loop:
          [[V14]] = Phi (#0, [[V22]])
          [[V15]]:int32 = CallSlowPath JumpLessThan @20 ([[V14]], [[V7]]) [[[FS1]]]
          BranchOnPc @33 ([[V15]]) -> [[B11]], [[B10]]
        [[B10]] (pc 44) <- [[B7]]:
          [[V20]] = CallSlowPath Exp @44 ([[V6]], #10) [[[FS2]]]
          Jump [[B2]]
        [[B11]] (pc 33) <- [[B7]]:
          [[V22]] = CallSlowPath Exp @33 ([[V14]], #10) [[[FS3]]]
          Jump [[B7]]
        frame states:
          [[FS0]]: pc 4 after {r5=[[V6]]} frame [a0]
          [[FS1]]: pc 20 after {r5=[[V6]], r6=[[V14]]} frame [a0]
          [[FS2]]: pc 44 after -> r5 {r5=[[V6]]} frame [a0]
          [[FS3]]: pc 33 after -> r6 {r5=[[V6]], r6=[[V14]]} frame [a0]
        ",
    );
}

#[test]
fn truthiness_values_and_tag_branches() {
    let program = assemble(|label| {
        vec![
            Instruction::Not { dst: r(5), src: a(0) },
            Instruction::JumpNullish {
                condition: r(5),
                true_target: label(2),
                false_target: label(3),
            },
            Instruction::Return { value: r(5) },
            Instruction::End { value: a(0) },
        ]
    });
    assert_dump(
        &dump_of(&program),
        "
        [[B0]]:
          [[V1]] = LoadSlot a0
          Jump [[B1]]
        [[B1]] (pc 0) <- [[B0]]:
          BranchTruthy ([[V1]]) -> [[B2]], [[B3]], fallback [[B4]]
        [[B2]] <- [[B1]]:
          Jump [[B7]]
        [[B3]] <- [[B1]]:
          Jump [[B7]]
        [[B4]] <- [[B1]]:
          [[V3]]:bool = ToBoolean ([[V1]])
          BranchBool ([[V3]]) -> [[B5]], [[B6]]
        [[B5]] <- [[B4]]:
          Jump [[B7]]
        [[B6]] <- [[B4]]:
          Jump [[B7]]
        [[B7]] <- [[B2]], [[B3]], [[B5]], [[B6]]:
          [[V11]] = Phi (#false, #true, #false, #true)
          BranchNullish ([[V11]]) -> [[B11]], [[B10]]
        [[B10]] (pc 15) <- [[B7]]:
          Return ([[V1]])
        [[B11]] (pc 13) <- [[B7]]:
          Return ([[V11]])
        ",
    );
}

#[test]
fn truthiness_fallback_calls_stay_in_loops() {
    // `do { } while (a0)`, whose truthiness fallback calls the runtime.
    let program = assemble(|label| {
        vec![
            Instruction::Mov { dst: l(0), src: c(0) },
            Instruction::JumpTrueLoop {
                condition: a(0),
                target: label(1),
            },
            Instruction::Return { value: a(0) },
        ]
    });
    let text = dump(&optimized_graph(&snapshot_for(&program, test_layout())), &test_layout());
    let header = text.find(" loop:").expect("the loop has a header");
    assert!(
        text.find("ToBoolean").is_some_and(|position| position > header),
        "{text}"
    );
}

/// `let i = 0; while (i < a0) i = i + 1; return i;`, with arithmetic
/// feedback `feedback` for the comparison and the addition.
#[test]
fn checks_and_conversions_branch_to_cold_slow_paths() {
    // The second check of the same value, and the conversion of a value
    // known to be an object, fold away.
    let program = assemble(|_| {
        vec![
            Instruction::Enter,
            Instruction::ThrowIfNotObject { src: a(0) },
            Instruction::ThrowIfNotObject { src: a(0) },
            Instruction::ToObject { dst: r(5), value: a(0) },
            Instruction::ToLength { dst: r(6), value: r(5) },
            Instruction::Return { value: r(6) },
        ]
    });
    let text = dump_of(&program);
    assert_eq!(text.matches("BranchObject").count(), 1, "{text}");
    assert_eq!(text.matches("CallSlowPath ThrowIfNotObject").count(), 1, "{text}");
    assert!(!text.contains("CallSlowPath ToObject"), "{text}");
    assert!(text.contains("BranchNonNegativeInt32"), "{text}");
    assert!(text.contains("CallSlowPath ToLength"), "{text}");
    assert_eq!(text.matches(" cold:").count(), 2, "{text}");
}

fn counting_loop(feedback: u8, exit_sites: Vec<(u32, ExitKind)>) -> String {
    let program = assemble(|label| {
        vec![
            Instruction::Enter,
            Instruction::Mov { dst: l(0), src: c(0) },
            Instruction::JumpLessThan {
                arith_feedback: 0,
                lhs: l(0),
                rhs: a(0),
                true_target: label(3),
                false_target: label(5),
            },
            Instruction::AddRhsInt32 {
                arith_feedback: 1,
                dst: l(0),
                lhs: l(0),
                rhs: 1,
            },
            Instruction::Jump { target: label(2) },
            Instruction::Return { value: l(0) },
        ]
    });
    let mut snapshot = snapshot_for(&program, test_layout());
    snapshot.executables[0].feedback.arith = snapshot.add(&[feedback, feedback]);
    snapshot.executables[0].exit_sites = snapshot.add(&exit_sites);
    dump(&optimized_graph(&snapshot), &test_layout())
}

#[test]
fn int32_feedback_builds_int32_operations_on_unboxed_phis() {
    let text = counting_loop(1, Vec::new());
    assert!(text.contains(":int32 = Phi (#i32:0, "), "{text}");
    assert!(text.contains("BranchInt32LessThan ("), "{text}");
    assert!(text.contains(":int32 = Int32Add ("), "{text}");
    // The argument is checked once per iteration, the counter never.
    assert_eq!(text.matches("CheckInt32").count(), 1, "{text}");
}

#[test]
fn numeric_feedback_and_failed_speculations_use_double_arithmetic() {
    // Int32 and double operands share a numeric loop after number guards.
    let text = counting_loop(3, Vec::new());
    assert!(
        text.contains("Float64LessThan") && text.contains("Float64Add"),
        "{text}"
    );
    assert!(
        !text.contains("BranchInt32Value") && !text.contains("BranchDouble"),
        "{text}"
    );
    assert!(!text.contains("CallSlowPath"), "{text}");
    // An overflow at the addition: it adds doubles.
    let text = counting_loop(1, vec![(17, ExitKind::Overflow)]);
    assert!(text.contains("Int32LessThan"), "{text}");
    assert!(text.contains("Float64Add") && !text.contains("Int32Add"), "{text}");
}

#[test]
fn strict_equality_with_constants_compares_bits_and_feeds_branches_directly() {
    // `if (a0 === undefined || l1 === undefined) return a0; return l1;`
    let program = assemble(|label| {
        vec![
            Instruction::StrictlyEquals {
                arith_feedback: 0,
                dst: r(5),
                lhs: a(0),
                rhs: c(1),
            },
            Instruction::JumpTrue {
                condition: r(5),
                target: label(3),
            },
            Instruction::StrictlyEquals {
                arith_feedback: 0,
                dst: r(5),
                lhs: l(1),
                rhs: c(1),
            },
            Instruction::JumpFalse {
                condition: r(5),
                target: label(5),
            },
            Instruction::Return { value: a(0) },
            Instruction::Return { value: l(1) },
        ]
    });
    let mut snapshot = snapshot_for(&program, test_layout());
    let constants = snapshot.executables[0].constants;
    snapshot[constants][1] = value::UNDEFINED;
    let text = dump(&optimized_graph(&snapshot), &test_layout());
    assert_eq!(text.matches("TaggedEquals").count(), 2, "{text}");
    assert!(!text.contains("BranchTruthy"), "{text}");
}

#[test]
fn strict_equality_of_identity_comparable_values_compares_bits() {
    // `return a0 === l1`, with feedback that saw no numbers or strings.
    let program = assemble(|_| {
        vec![
            Instruction::StrictlyEquals {
                arith_feedback: 0,
                dst: r(5),
                lhs: a(0),
                rhs: l(1),
            },
            Instruction::Return { value: r(5) },
        ]
    });
    let mut snapshot = snapshot_for(&program, test_layout());
    snapshot.executables[0].feedback.arith = snapshot.add(&[1 << 5]);
    let text = dump(&optimized_graph(&snapshot), &test_layout());
    assert!(text.contains("CheckIdentityComparable"), "{text}");
    assert!(text.contains("TaggedEquals"), "{text}");
    // Numbers compare as numbers, values of those kinds by their bits, other values in the slow path.
    snapshot.executables[0].feedback.arith = snapshot.add(&[(1 << 5) | (1 << 1)]);
    let text = dump(&optimized_graph(&snapshot), &test_layout());
    assert!(text.contains("Float64StrictlyEquals"), "{text}");
    assert_eq!(text.matches("BranchIdentityComparable").count(), 1, "{text}");
    assert!(text.contains(" = StrictlyEquals"), "{text}");
    assert!(!text.contains("CheckIdentityComparable"), "{text}");
}

#[test]
fn instanceof_depends_on_the_prototype_chain_of_the_target() {
    use crate::snapshot::{CellId, GlobalValueSnapshot, OrdinaryHasInstanceSnapshot};
    let coordinate = crate::bytecode::EnvironmentCoordinate { hops: 0, index: 2 };
    // Another instruction runs code before the `a0 instanceof target`.
    let program = assemble(|_| {
        vec![
            Instruction::ToString { dst: r(7), value: a(0) },
            Instruction::GetInitializedBinding {
                value_feedback: 0,
                dst: r(5),
                cache: coordinate,
            },
            Instruction::InstanceOf {
                dst: r(6),
                lhs: a(0),
                rhs: r(5),
            },
            Instruction::Return { value: r(6) },
        ]
    });
    let function = CellId::from_address(0x1234);
    let validity = CellId::from_address(0x8000);
    let graph_for = |prototype_chain_validity: Option<CellId>| {
        let mut snapshot = snapshot_for(&program, test_layout());
        snapshot.executables[0].captured_bindings = snapshot.add(&[(
            coordinate,
            GlobalValueSnapshot {
                bits: value::tagged(value::OBJECT_TAG) | function.test_address(),
                cell: Some(function),
                is_plain_object: false,
                intrinsic: None,
                inline_executable: None,
                typed_array: None,
                has_instance: Some(OrdinaryHasInstanceSnapshot {
                    shape: CellId::from_address(0x100),
                    dictionary_generation: None,
                    prototype_chain_validity,
                    prototype_offset: 1,
                }),
            },
        )]);
        let graph = optimized_graph(&snapshot);
        let text = dump(&graph, &test_layout());
        assert!(text.contains("HasInPrototypeChain"), "{text}");
        (
            graph.dependencies.to_vec(),
            graph.embedded_cells.contains(&validity),
            text,
        )
    };

    // A target that inherits from %Function.prototype% directly.
    let (dependencies, embeds_validity, text) = graph_for(None);
    assert!(dependencies.is_empty(), "{text}");
    assert!(!embeds_validity, "{text}");
    assert!(!text.contains("AssumeValid"), "{text}");

    // A target with objects in between, like a derived class.
    let (dependencies, embeds_validity, text) = graph_for(Some(validity));
    assert_eq!(
        dependencies,
        [crate::code::Dependency::WatchpointSetValid(validity)],
        "{text}"
    );
    assert!(embeds_validity, "{text}");
    assert!(text.contains("AssumeValid"), "{text}");
}

#[test]
fn loose_equality_with_null_tests_htmldda_objects_inline() {
    // `return a0 == null`.
    let program = assemble(|_| {
        vec![
            Instruction::LooselyEquals {
                arith_feedback: 0,
                dst: r(5),
                lhs: a(0),
                rhs: c(1),
            },
            Instruction::Return { value: r(5) },
        ]
    });
    let mut snapshot = snapshot_for(&program, test_layout());
    let constants = snapshot.executables[0].constants;
    snapshot[constants][1] = value::NULL;
    snapshot.runtime.no_htmldda_objects = true;
    let graph = optimized_graph(&snapshot);
    let text = dump(&graph, &test_layout());
    assert!(!text.contains("CallSlowPath"), "{text}");
    assert_eq!(graph.dependencies, vec![crate::code::Dependency::NoHtmlDdaObjects]);
    // Objects test for the [[IsHTMLDDA]] internal slot instead.
    snapshot.runtime.no_htmldda_objects = false;
    let graph = optimized_graph(&snapshot);
    let text = dump(&graph, &test_layout());
    assert!(text.contains("BranchHtmlDdaObject"), "{text}");
    assert!(!text.contains("CallSlowPath"), "{text}");
    assert!(graph.dependencies.is_empty());
}

#[test]
fn instructions_that_never_ran_exit_with_the_live_values() {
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
    assert_dump(
        &dump(&graph, &test_layout()),
        "
        [[B0]]:
          [[V2]] = LoadSlot a0
          Jump [[B1]]
        [[B1]] (pc 0) <- [[B0]]:
          Exit NoFeedback [[[FS0]]]
        frame states:
          [[FS0]]: pc 6 at {r5=#10, r6=[[V2]]}
        ",
    );
}

#[test]
fn calls_write_back_their_arguments_and_values_survive_them() {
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
            Instruction::Mov { dst: l(0), src: r(7) },
            Instruction::Return { value: r(6) },
        ]
    });
    assert_dump(
        &dump_of(&program),
        "
        [[B0]]:
          [[V2]] = LoadSlot r5
          [[V1]] = LoadSlot a0
          Jump [[B1]]
        [[B1]] (pc 0) <- [[B0]]:
          [[V3]] = CallSlowPath Call @3 ([[V2]], [[V2]], [[V1]]) [[[FS0]]]
          Return ([[V1]])
        frame states:
          [[FS0]]: pc 3 after -> r7 {r6=[[V1]]} frame [r7]
        ",
    );
}

#[test]
fn trivial_frame_operations_are_native() {
    let program = assemble(|_| {
        vec![
            Instruction::GetLexicalEnvironment { dst: r(5) },
            Instruction::Mov { dst: r(6), src: c(0) },
            Instruction::Mov { dst: r(3), src: c(0) },
            Instruction::IsCallable { dst: r(7), value: r(5) },
            Instruction::SetLexicalEnvironment { environment: r(5) },
            Instruction::LeavePrivateEnvironment,
            Instruction::Mov { dst: l(0), src: r(7) },
            Instruction::Mov { dst: r(7), src: r(6) },
            Instruction::Mov { dst: l(1), src: r(2) },
            Instruction::Throw { src: l(0) },
        ]
    });
    let mut snapshot = snapshot_for(&program, test_layout());
    let constants = snapshot.executables[0].constants;
    snapshot[constants][0] = value::UNDEFINED;
    assert_dump(
        &dump(&optimized_graph(&snapshot), &test_layout()),
        "
        [[B0]]:
          Jump [[B1]]
        [[B1]] (pc 0) <- [[B0]]:
          [[V1]]:pointer = LoadFrameField LexicalEnvironment
          [[V2]] = BoxCell ([[V1]])
          [[V5]] = IsCallable ([[V2]])
          [[V6]]:pointer = SetLexicalEnvironment ([[V2]])
          LeavePrivateEnvironment
          CallSlowPath Throw @23 ([[V5]]) [[[FS0]]]
          Unreachable
        frame states:
          [[FS0]]: pc 23 after {r3=#undefined}
        ",
    );
}

#[test]
fn reserved_registers_hold_values_like_other_registers() {
    // A slow path gives its output as a value, also where it writes a reserved register, and frame states list the
    // value, which frame memory does not hold.
    let program = assemble(|_| {
        vec![
            Instruction::Exp {
                arith_feedback: 0,
                dst: r(4),
                lhs: a(0),
                rhs: a(0),
            },
            Instruction::Exp {
                arith_feedback: 0,
                dst: r(5),
                lhs: r(4),
                rhs: a(0),
            },
            Instruction::Return { value: r(4) },
        ]
    });
    assert_dump(
        &dump_of(&program),
        "
        [[B0]]:
          [[A]] = LoadSlot a0
          Jump [[B1]]
        [[B1]] (pc 0) <- [[B0]]:
          [[X]] = CallSlowPath Exp @0 ([[A]], [[A]]) [[[FS0]]]
          [[Y]] = CallSlowPath Exp @6 ([[X]], [[A]]) [[[FS1]]]
          [[RESULT]] = EmptyToUndefined ([[X]])
          Return ([[RESULT]])
        frame states:
          [[FS0]]: pc 0 after -> r4 {} frame [a0]
          [[FS1]]: pc 6 after -> r5 {r4=[[X]]}
        ",
    );
}

pub(crate) mod property_access {
    use super::*;
    use crate::bytecode::PropertyKeyTableIndex;
    use crate::code::ExitKind;
    use crate::snapshot::CellId;
    use crate::snapshot::PropertyCacheEntrySnapshot;
    use crate::snapshot::PropertyCacheEntryType;
    use crate::snapshot::PropertyCacheKind;
    use crate::snapshot::PropertyCacheSnapshot;

    pub(crate) fn get_by_id(dst: Operand, base: Operand, cache: u32) -> Instruction<'static> {
        Instruction::GetById {
            dst,
            base,
            property: PropertyKeyTableIndex(0),
            cache,
        }
    }

    pub(crate) fn put_by_id(base: Operand, src: Operand, cache: u32) -> Instruction<'static> {
        Instruction::PutById {
            base,
            property: PropertyKeyTableIndex(0),
            src,
            kind: 0,
            cache,
        }
    }

    pub(crate) fn own(entry_type: PropertyCacheEntryType, shape: u64, offset: u32) -> PropertyCacheEntrySnapshot {
        PropertyCacheEntrySnapshot {
            entry_type,
            property_offset: offset,
            shape_dictionary_generation: 0,
            shape_is_dictionary: false,
            shape_is_stable: false,
            writes_data_property: entry_type == PropertyCacheEntryType::ChangeOwnProperty,
            new_shape: None,
            shape: Some(CellId::from_address(shape)),
            prototype: None,
            prototype_chain_validity: None,
            prototype_chain_valid: false,
            key: None,
            key_value: 0,
            prototype_property: None,
            prototype_property_intrinsic: None,
            prototype_property_inline_executable: None,
            prototype_property_direct_call: List::empty(),
            prototype_property_watchpoint: None,
            accessor_function: None,
            property_holds_data: false,
            holds_accessor: false,
        }
    }

    /// A property cache with its entries, which a snapshot has in a list.
    #[derive(Clone)]
    pub(crate) struct PropertyCache {
        pub kind: PropertyCacheKind,
        pub entries: Vec<PropertyCacheEntrySnapshot>,
    }

    pub(crate) fn cache(entries: Vec<PropertyCacheEntrySnapshot>) -> PropertyCache {
        PropertyCache {
            kind: if entries.len() == 1 {
                PropertyCacheKind::Monomorphic
            } else {
                PropertyCacheKind::Polymorphic
            },
            entries,
        }
    }

    /// Adds `caches` and their entries to `snapshot`.
    pub(crate) fn add_caches(snapshot: &mut Snapshot, caches: &[PropertyCache]) -> List<PropertyCacheSnapshot> {
        let caches = caches
            .iter()
            .map(|cache| PropertyCacheSnapshot {
                kind: cache.kind,
                megamorphic_for_primitives: false,
                entries: snapshot.add(&cache.entries),
                primitive_method: None,
                proxy_get: List::empty(),
            })
            .collect::<Vec<_>>();
        snapshot.add(&caches)
    }

    fn dump_with_caches(program: &Program, caches: Vec<PropertyCache>, exit_sites: Vec<(u32, ExitKind)>) -> String {
        let mut snapshot = snapshot_for(program, test_layout());
        snapshot.executables[0].property_caches = add_caches(&mut snapshot, &caches);
        snapshot.executables[0].exit_sites = snapshot.add(&exit_sites);
        snapshot.runtime.heap_region_offset_mask = (1 << 48) - 1;
        dump(&optimized_graph(&snapshot), &test_layout())
    }

    use PropertyCacheEntryType::ChangeOwnProperty;
    use PropertyCacheEntryType::GetOwnProperty;

    #[test]
    fn monomorphic_loads_are_checked_once_and_reused() {
        let program = assemble(|_| {
            vec![
                get_by_id(r(5), a(0), 0),
                get_by_id(r(6), a(0), 0),
                get_by_id(r(7), a(0), 1),
                Instruction::Mov { dst: l(0), src: r(5) },
                Instruction::Mov { dst: l(1), src: r(6) },
                Instruction::Return { value: r(7) },
            ]
        });
        let caches = vec![
            cache(vec![own(GetOwnProperty, 0x100, 2)]),
            cache(vec![own(GetOwnProperty, 0x100, 3)]),
        ];
        assert_dump(
            &dump_with_caches(&program, caches, Vec::new()),
            "
            [[B0]]:
              [[V1]] = LoadSlot a0
              Jump [[B1]]
            [[B1]] (pc 0) <- [[B0]]:
              CheckObject ([[V1]]) [[[FS0]]]
              [[V3]]:pointer = CellAddress ([[V1]])
              CheckShape [0x100] ([[V1]], [[V3]]) [[[FS0]]]
              [[V6]] = LoadNamed +2 ([[V1]], [[V3]]) [[[FS0]]]
              [[V16]] = LoadNamed +3 ([[V1]], [[V3]]) [[[FS1]]]
              Return ([[V16]])
            frame states:
              [[FS0]]: pc 0 at {} frame [a0]
              [[FS1]]: pc 14 at {r5=[[V6]], r6=[[V6]]} frame [a0]
            ",
        );
    }

    #[test]
    fn polymorphic_loads_check_a_shape_set_or_switch() {
        let program = assemble(|_| {
            vec![
                get_by_id(r(5), a(0), 0),
                get_by_id(r(6), a(0), 1),
                Instruction::Mov { dst: l(0), src: r(5) },
                Instruction::Return { value: r(6) },
            ]
        });
        let caches = vec![
            cache(vec![own(GetOwnProperty, 0x100, 2), own(GetOwnProperty, 0x200, 2)]),
            cache(vec![own(GetOwnProperty, 0x100, 4), own(GetOwnProperty, 0x200, 5)]),
        ];
        assert_dump(
            &dump_with_caches(&program, caches, Vec::new()),
            "
            [[B0]]:
              [[V1]] = LoadSlot a0
              Jump [[B1]]
            [[B1]] (pc 0) <- [[B0]]:
              CheckObject ([[V1]]) [[[FS0]]]
              [[V3]]:pointer = CellAddress ([[V1]])
              CheckShape [0x100, 0x200] ([[V1]], [[V3]]) [[[FS0]]]
              [[V6]] = LoadNamed +2 ([[V1]], [[V3]]) [[[FS0]]]
              ShapeSwitch ([[V1]], [[V3]]) [0x100 -> [[B2]], 0x200 -> [[B3]]] [[[FS1]]]
            [[B2]] <- [[B1]]:
              [[V12]] = LoadNamed +4 ([[V1]], [[V3]]) [[[FS1]]]
              Jump [[B4]]
            [[B3]] <- [[B1]]:
              [[V16]] = LoadNamed +5 ([[V1]], [[V3]]) [[[FS1]]]
              Jump [[B4]]
            [[B4]] <- [[B2]], [[B3]]:
              [[V18]] = Phi ([[V12]], [[V16]])
              Return ([[V18]])
            frame states:
              [[FS0]]: pc 0 at {} frame [a0]
              [[FS1]]: pc 7 at {r5=[[V6]]} frame [a0]
            ",
        );
    }

    #[test]
    fn shape_switches_on_objects_of_known_shapes_fold() {
        let program = assemble(|_| {
            vec![
                get_by_id(r(5), a(0), 0),
                get_by_id(r(6), a(0), 1),
                Instruction::Mov { dst: l(0), src: r(5) },
                Instruction::Return { value: r(6) },
            ]
        });
        let caches = vec![
            cache(vec![own(GetOwnProperty, 0x100, 2)]),
            cache(vec![own(GetOwnProperty, 0x100, 4), own(GetOwnProperty, 0x200, 5)]),
        ];
        let text = dump_with_caches(&program, caches, Vec::new());
        assert!(!text.contains("ShapeSwitch") && !text.contains("Phi"), "{text}");
        assert!(
            text.contains("LoadNamed +4") && !text.contains("LoadNamed +5"),
            "{text}"
        );
    }

    #[test]
    fn checks_and_loads_in_loops_reuse_what_holds_on_entry() {
        let program = assemble(|label| {
            vec![
                get_by_id(r(5), a(0), 0),
                Instruction::Mov { dst: l(0), src: r(5) },
                get_by_id(r(7), a(0), 0),
                Instruction::JumpUndefined {
                    condition: r(7),
                    true_target: label(2),
                    false_target: label(4),
                },
                Instruction::Return { value: r(7) },
            ]
        });
        let caches = vec![cache(vec![own(GetOwnProperty, 0x100, 2)])];
        let text = dump_with_caches(&program, caches, Vec::new());
        assert_eq!(text.matches("CheckShape").count(), 1, "{text}");
        assert_eq!(text.matches("LoadNamed").count(), 1, "{text}");
    }

    #[test]
    fn invariant_checks_and_loads_at_loop_headers_move_before_the_loop() {
        // `do { x = a0.p } while (x !== undefined)`, with the loop header
        // loading the property.
        let program = assemble(|label| {
            vec![
                Instruction::Mov { dst: l(0), src: c(0) },
                get_by_id(r(7), a(0), 0),
                Instruction::JumpUndefined {
                    condition: r(7),
                    true_target: label(3),
                    false_target: label(1),
                },
                Instruction::Return { value: r(7) },
            ]
        });
        let caches = vec![cache(vec![own(GetOwnProperty, 0x100, 2)])];
        let text = dump_with_caches(&program, caches, Vec::new());
        let header = text.find(" loop:").expect("the loop has a header");
        for hoisted in ["CheckObject", "CheckShape", "LoadNamed"] {
            assert!(
                text.find(hoisted).is_some_and(|position| position < header),
                "{hoisted}: {text}"
            );
        }
    }

    #[test]
    fn prototype_chain_loads_check_the_chain_and_load_from_the_holder() {
        let program = assemble(|_| vec![get_by_id(r(5), a(0), 0), Instruction::Return { value: r(5) }]);
        let mut entry = own(PropertyCacheEntryType::GetPropertyInPrototypeChain, 0x100, 1);
        entry.prototype = Some(CellId::from_address(0x7000));
        entry.prototype_chain_validity = Some(CellId::from_address(0x8000));
        entry.shape_dictionary_generation = 3;
        entry.shape_is_dictionary = true;
        assert_dump(
            &dump_with_caches(&program, vec![cache(vec![entry])], Vec::new()),
            "
            [[B0]]:
              [[V1]] = LoadSlot a0
              Jump [[B1]]
            [[B1]] (pc 0) <- [[B0]]:
              CheckObject ([[V1]]) [[[FS0]]]
              [[V3]]:pointer = CellAddress ([[V1]])
              CheckShape [0x100@3] ([[V1]], [[V3]]) [[[FS0]]]
              CheckPrototypeChainValid 0x8000 [[[FS0]]]
              [[V8]] = LoadNamed +1 (#0xfff9000000007000, #pointer:0x7000) [[[FS0]]]
              Return ([[V8]])
            frame states:
              [[FS0]]: pc 0 at {} frame [a0]
            ",
        );
    }

    #[test]
    fn native_getters_inline_a_guarded_field_and_keep_a_fallback_after_an_exit() {
        use crate::snapshot::AccessorFunctionSnapshot;
        use crate::snapshot::DirectGetter;
        use crate::snapshot::NativeCallTarget;
        let program = assemble(|_| vec![get_by_id(r(5), a(0), 0), Instruction::Return { value: r(5) }]);
        let entry = |shape: u64, direct: bool| {
            let target = NativeCallTarget {
                function: CellId::from_address(0x9000),
                realm: CellId::from_address(inlining::REALM),
                entry: core::num::NonZeroU64::new(0xb000),
                direct_getter: direct.then(|| {
                    &*crate::test_zone().alloc(DirectGetter {
                        wrapper_implementation: 8,
                        class: crate::snapshot::DirectGetterClass {
                            host: 0x1234,
                            ..Default::default()
                        },
                        field: crate::snapshot::DirectGetterField::new(16, crate::snapshot::FieldKind::Pointer),
                        wrappers: crate::snapshot::WrapperOffsets {
                            main_world_wrapper: 24,
                            weak_impl_value: 32,
                        },
                        receiver_wrapper: None,
                    })
                }),
                host_member: None,
            };
            let mut entry = own(PropertyCacheEntryType::GetOwnProperty, shape, 1);
            entry.holds_accessor = true;
            entry.accessor_function = Some(AccessorFunctionSnapshot {
                function: target.function,
                intrinsic: None,
                inline_executable: None,
                native: Some(target),
                direct_call: List::empty(),
            });
            entry
        };
        let dump_entries = |direct, exits: &[(u32, ExitKind)]| {
            let mut snapshot = snapshot_for(&program, test_layout());
            let entries = vec![entry(0x100, direct), entry(0x200, direct)];
            snapshot.executables[0].property_caches = add_caches(&mut snapshot, &[cache(entries)]);
            snapshot.executables[0].exit_sites = snapshot.add(exits);
            snapshot.runtime.heap_region_offset_mask = (1 << 48) - 1;
            dump(&optimized_graph(&snapshot), &test_layout())
        };
        let text = dump_entries(true, &[]);
        assert!(text.contains("CheckAccessorFunction +1 Getter 0x9000"), "{text}");
        assert!(text.contains("LoadDirectGetter +16"), "{text}");
        assert!(!text.contains("CallNativeAccessor"), "{text}");
        let text = dump_entries(true, &[(0, ExitKind::SlowPath)]);
        assert!(text.contains("CallNativeAccessor @0 Getter 0x9000 direct"), "{text}");
        let text = dump_entries(false, &[]);
        assert!(text.contains("CallNativeAccessor @0 Getter 0x9000"), "{text}");
        assert!(!text.contains("LoadDirectGetter"), "{text}");
        assert!(!text.contains("0x9000 direct"), "{text}");

        // GetLength sites that saw arrays do not speculate on the getter of the other receivers.
        let get_length = assemble(|_| {
            vec![
                Instruction::GetLength {
                    keyed_feedback: 0,
                    dst: r(5),
                    base: a(0),
                    cache: 0,
                },
                Instruction::Return { value: r(5) },
            ]
        });
        for (feedback, reads_getter) in [
            (None, true),
            (Some(crate::snapshot::keyed_feedback_bits::MAGICAL_LENGTH), false),
        ] {
            let mut snapshot = snapshot_for(&get_length, test_layout());
            let entry = entry(0x100, true);
            snapshot.executables[0].property_caches = add_caches(&mut snapshot, &[cache(vec![entry])]);
            let keyed = feedback.map(|bits| crate::snapshot::KeyedFeedbackSnapshot { bits });
            snapshot.executables[0].feedback.keyed = snapshot.add(keyed.as_slice());
            snapshot.runtime.heap_region_offset_mask = (1 << 48) - 1;
            let text = dump(&optimized_graph(&snapshot), &test_layout());
            assert_eq!(text.contains("LoadDirectGetter"), reads_getter, "{text}");
            assert!(!text.contains("CallNativeAccessor"), "{text}");
        }
    }

    #[test]
    fn values_on_receivers_check_the_prototype_chain_and_load_from_the_receiver() {
        // An entry of the prototype chain without a prototype: the value an
        // accessor of the chain keeps on the object.
        let program = assemble(|_| vec![get_by_id(r(5), a(0), 0), Instruction::Return { value: r(5) }]);
        let mut entry = own(PropertyCacheEntryType::GetPropertyInPrototypeChain, 0x100, 2);
        entry.prototype_chain_validity = Some(CellId::from_address(0x8000));
        let mut other = own(PropertyCacheEntryType::GetOwnProperty, 0x200, 1);
        other.property_holds_data = true;
        for entries in [vec![entry], vec![entry, other]] {
            let text = dump_with_caches(&program, vec![cache(entries)], Vec::new());
            assert!(text.contains("CheckPrototypeChainValid 0x8000"), "{text}");
            assert!(text.contains("LoadNamed +2"), "{text}");
            assert!(!text.contains("CallSlowPath"), "{text}");
            assert!(!text.contains("CallNativeAccessor"), "{text}");
        }
    }

    #[test]
    fn valid_prototype_chains_are_depended_on_after_other_code_ran() {
        let program = assemble(|_| {
            vec![
                get_by_id(r(5), a(0), 0),
                Instruction::ToString { dst: r(7), value: a(0) },
                get_by_id(r(6), a(0), 0),
                Instruction::Mov { dst: l(0), src: r(5) },
                Instruction::Return { value: r(6) },
            ]
        });
        let mut entry = own(PropertyCacheEntryType::GetPropertyInPrototypeChain, 0x100, 1);
        entry.prototype = Some(CellId::from_address(0x7000));
        entry.prototype_chain_validity = Some(CellId::from_address(0x8000));
        entry.prototype_chain_valid = true;
        let mut snapshot = snapshot_for(&program, test_layout());
        snapshot.executables[0].property_caches = add_caches(&mut snapshot, &[cache(vec![entry])]);
        let graph = optimized_graph(&snapshot);
        let text = dump(&graph, &test_layout());
        // The code is valid where it starts, so the first load needs nothing,
        // but the second one relies on the chain after other code ran.
        assert!(!text.contains("CheckPrototypeChainValid"), "{text}");
        let generic = text
            .find("CallSlowPath ToString")
            .expect("ToString is a slow path call");
        let assumed = text.find("AssumeValid").expect("the code assumes it is valid");
        assert!(generic < assumed, "{text}");
        assert_eq!(text.matches("AssumeValid").count(), 1, "{text}");
        assert_eq!(
            graph.dependencies,
            vec![crate::code::Dependency::WatchpointSetValid(CellId::from_address(
                0x8000
            ))]
        );
    }

    #[test]
    fn truthiness_and_typeof_depend_on_no_htmldda_objects_existing() {
        let program = assemble(|label| {
            vec![
                Instruction::Typeof { dst: r(5), src: a(0) },
                Instruction::ToString { dst: r(7), value: a(0) },
                Instruction::JumpFalse {
                    condition: a(0),
                    target: label(4),
                },
                Instruction::Return { value: r(5) },
                Instruction::Return { value: r(7) },
            ]
        });
        let mut snapshot = snapshot_for(&program, test_layout());
        snapshot.runtime.layout.typeof_strings = crate::snapshot::TypeofStrings {
            number: 1,
            undefined: 2,
            object: 3,
            string: 4,
            symbol: 5,
            boolean: 6,
            bigint: 7,
            function: 8,
        };
        snapshot.runtime.no_htmldda_objects = true;
        let graph = optimized_graph(&snapshot);
        let text = dump(&graph, &test_layout());
        // Nothing ran before the typeof, but the branch comes after other code.
        assert_eq!(text.matches("AssumeValid").count(), 1, "{text}");
        assert!(text.find("Generic ToString") < text.find("AssumeValid"), "{text}");
        assert_eq!(graph.dependencies, vec![crate::code::Dependency::NoHtmlDdaObjects]);
        snapshot.runtime.no_htmldda_objects = false;
        let graph = optimized_graph(&snapshot);
        assert!(graph.dependencies.is_empty());
    }

    #[test]
    fn prototype_methods_become_constants_checked_once() {
        let program = assemble(|_| {
            vec![
                get_by_id(r(5), a(0), 0),
                get_by_id(r(6), a(0), 0),
                Instruction::Mov { dst: l(0), src: r(5) },
                Instruction::Return { value: r(6) },
            ]
        });
        let mut entry = own(PropertyCacheEntryType::GetPropertyInPrototypeChain, 0x100, 1);
        entry.prototype = Some(CellId::from_address(0x7000));
        entry.prototype_chain_validity = Some(CellId::from_address(0x8000));
        entry.prototype_property = Some(CellId::from_address(0x9000));
        assert_dump(
            &dump_with_caches(&program, vec![cache(vec![entry])], Vec::new()),
            "
            [[B0]]:
              [[V1]] = LoadSlot a0
              Jump [[B1]]
            [[B1]] (pc 0) <- [[B0]]:
              CheckObject ([[V1]]) [[[FS0]]]
              [[V3]]:pointer = CellAddress ([[V1]])
              CheckShape [0x100] ([[V1]], [[V3]]) [[[FS0]]]
              CheckPrototypeChainValid 0x8000 [[[FS0]]]
              [[V9]] = LoadNamed +1 (#0xfff9000000007000, #pointer:0x7000) [[[FS0]]]
              CheckValue 0xfff9000000009000 ([[V9]]) [[[FS0]]]
              Return (#0xfff9000000009000)
            frame states:
              [[FS0]]: pc 0 at {} frame [a0]
            ",
        );
        // Where the method turned out to change, it is loaded like any value.
        let text = dump_with_caches(
            &program,
            vec![cache(vec![entry])],
            vec![
                (0, ExitKind::UnexpectedValue),
                (program.offsets[1], ExitKind::UnexpectedValue),
            ],
        );
        assert!(!text.contains("CheckValue"), "{text}");
    }

    fn get_by_value(dst: Operand, base: Operand, property: Operand) -> Instruction<'static> {
        Instruction::GetByValue {
            keyed_feedback: 0,
            dst,
            base,
            property,
            cache: 0,
        }
    }

    /// `return a0[l0] + a0[l0]` with keyed feedback `keyed_bits`, where the
    /// runtime's typed array kind 3 is Uint16Array.
    fn dump_element_loads(keyed_bits: u32, exit_sites: Vec<(u32, ExitKind)>) -> String {
        let program = assemble(|_| {
            vec![
                get_by_value(r(5), a(0), l(0)),
                get_by_value(r(6), a(0), l(0)),
                Instruction::Mov { dst: l(1), src: r(5) },
                Instruction::Return { value: r(6) },
            ]
        });
        let mut snapshot = snapshot_for(&program, test_layout());
        snapshot.executables[0].feedback.keyed =
            snapshot.add(&[crate::snapshot::KeyedFeedbackSnapshot { bits: keyed_bits }]);
        snapshot.executables[0].exit_sites = snapshot.add(&exit_sites);
        snapshot.runtime.layout.typed_array_kind_uint16 = 3;
        snapshot.runtime.layout.typed_array_kind_float32 = 10;
        snapshot.runtime.layout.typed_array_kind_float64 = 11;
        dump(&optimized_graph(&snapshot), &test_layout())
    }

    #[test]
    fn unprofiled_indexed_loads_cover_sparse_typed_array_kind_ids() {
        let text = dump_element_loads(0, vec![(0, ExitKind::NoFeedback)]);
        for element in ["Float32", "Float64"] {
            assert!(text.contains(&format!("LoadElementAt TypedArray({element})")), "{text}");
        }
    }

    #[test]
    fn constant_indices_of_strings_read_characters_inline() {
        use crate::snapshot::keyed_feedback_bits::{OTHER_ELEMENTS, OTHER_KEY};

        // `return a0[10]` where the feedback saw indices of strings.
        let program = assemble(|_| vec![get_by_value(r(5), a(0), c(1)), Instruction::Return { value: r(5) }]);
        let mut snapshot = snapshot_for(&program, test_layout());
        snapshot.executables[0].feedback.keyed = snapshot.add(&[crate::snapshot::KeyedFeedbackSnapshot {
            bits: OTHER_KEY | OTHER_ELEMENTS,
        }]);
        snapshot.runtime.layout.single_ascii_character_strings = 0x1000;
        let text = dump(&optimized_graph(&snapshot), &test_layout());
        assert!(
            text.contains("LoadStringCodeUnit") && text.contains("SingleCharacterString"),
            "{text}"
        );
    }

    #[test]
    fn keyed_feedback_of_one_elements_kind_loads_elements_directly() {
        // Int32 indices into Uint16Arrays: the kind, the length and the
        // bounds checked once, loaded unboxed.
        let text = dump_element_loads(1 | (1 << (9 + 3)), Vec::new());
        assert_eq!(text.matches("CheckElements TypedArray(Uint16)").count(), 1, "{text}");
        assert_eq!(text.matches("CheckInt32").count(), 1, "{text}");
        assert_eq!(text.matches("LoadTypedArrayLength").count(), 1, "{text}");
        assert_eq!(text.matches("LoadTypedArrayDataOffset").count(), 1, "{text}");
        assert_eq!(text.matches("CheckBounds").count(), 1, "{text}");
        // NB: The first load is dead.
        assert_eq!(
            text.matches(":int32 = LoadElementAt TypedArray(Uint16)").count(),
            1,
            "{text}"
        );
        // Packed and holey arrays are holey, and holes exit.
        let text = dump_element_loads(1 | (1 << 5) | (1 << 6), Vec::new());
        assert!(text.contains("LoadElementAt Holey"), "{text}");
        assert!(text.contains("CheckNotHole"), "{text}");
        // Sites that have seen missing elements handle them directly and exit for
        // unexpected receivers until an exit shows the slow path is needed.
        for kind in [1 << 5, 1 << 6] {
            let text = dump_element_loads(1 | kind | (1 << 8), Vec::new());
            assert!(text.contains("BranchPlainArrayPrototypeChain"), "{text}");
            assert!(text.contains("Exit SlowPath"), "{text}");
            assert!(!text.contains("CallSlowPath GetByValue"), "{text}");
        }
        // Other keys, several kinds and failed
        // speculations branch on the elements kinds the feedback saw, and
        // take the slow path for anything else.
        for (bits, exit_sites) in [
            (1 | (1 << 5) | (1 << 8), vec![(0, ExitKind::SlowPath)]),
            (1 | 2 | (1 << 5), Vec::new()),
            (1 | (1 << 5) | (1 << 9), Vec::new()),
            (
                1 | (1 << 5),
                vec![(0, ExitKind::BadElements), (8, ExitKind::OutOfBounds)],
            ),
        ] {
            let text = dump_element_loads(bits, exit_sites);
            assert!(
                !text.contains("CheckBounds")
                    && text.contains("BranchElementsKind Packed")
                    && text.contains("BranchIndexInBothBounds")
                    && text.contains("= LoadElementAt Packed")
                    && text.contains("CallSlowPath GetByValue"),
                "{text}"
            );
        }
        // Other keys also try the property lookup cache.
        let text = dump_element_loads(1 | 2 | (1 << 5), Vec::new());
        assert!(
            text.contains("BranchInt32Value") && text.contains("ProbeKeyedCache"),
            "{text}"
        );
        let text = dump_element_loads(1 | (1 << 5) | (1 << 9), Vec::new());
        assert!(!text.contains("ProbeKeyedCache"), "{text}");
    }

    const KEY: u64 = 0xfffa_0000_0000_4000;

    fn keyed(entry_type: PropertyCacheEntryType, offset: u32) -> PropertyCacheEntrySnapshot {
        PropertyCacheEntrySnapshot {
            key: Some(CellId::from_address(0x4000)),
            key_value: KEY,
            ..own(entry_type, 0x100, offset)
        }
    }

    fn dump_keyed(
        program: &Program,
        entries: Vec<PropertyCacheEntrySnapshot>,
        exit_sites: Vec<(u32, ExitKind)>,
    ) -> String {
        let mut snapshot = snapshot_for(program, test_layout());
        let constants = snapshot.executables[0].constants;
        snapshot[constants][1] = KEY;
        snapshot.executables[0].property_caches = add_caches(&mut snapshot, &[cache(entries)]);
        snapshot.executables[0].exit_sites = snapshot.add(&exit_sites);
        snapshot.runtime.heap_region_offset_mask = (1 << 48) - 1;
        dump(&optimized_graph(&snapshot), &test_layout())
    }

    #[test]
    fn keyed_accesses_with_known_keys_are_named_accesses() {
        // A constant key picks its entries.
        let program = assemble(|_| vec![get_by_value(r(5), a(0), c(1)), Instruction::Return { value: r(5) }]);
        let mut other_key = keyed(GetOwnProperty, 3);
        other_key.key_value = KEY + 8;
        assert_dump(
            &dump_keyed(&program, vec![other_key, keyed(GetOwnProperty, 2)], Vec::new()),
            "
            [[B0]]:
              [[V2]] = LoadSlot a0
              Jump [[B1]]
            [[B1]] (pc 0) <- [[B0]]:
              CheckObject ([[V2]]) [[[FS0]]]
              [[V4]]:pointer = CellAddress ([[V2]])
              CheckShape [0x100] ([[V2]], [[V4]]) [[[FS0]]]
              [[V7]] = LoadNamed +2 ([[V2]], [[V4]]) [[[FS0]]]
              Return ([[V7]])
            frame states:
              [[FS0]]: pc 0 at {} frame [a0]
            ",
        );

        // A key that is not known is checked to be the one key the cache saw.
        let program = assemble(|_| vec![get_by_value(r(5), a(0), r(6)), Instruction::Return { value: r(5) }]);
        let text = dump_keyed(&program, vec![keyed(GetOwnProperty, 2)], Vec::new());
        assert!(text.contains(&format!("CheckValue {KEY:#x}")), "{text}");
        assert!(text.contains("LoadNamed +2"), "{text}");
        let text = dump_keyed(&program, vec![other_key, keyed(GetOwnProperty, 2)], Vec::new());
        assert!(text.contains("ProbeKeyedCache"), "{text}");
        let text = dump_keyed(
            &program,
            vec![keyed(GetOwnProperty, 2)],
            vec![(0, ExitKind::UnexpectedValue)],
        );
        assert!(text.contains("ProbeKeyedCache"), "{text}");

        // Stores of plain assignments.
        let program = assemble(|_| {
            vec![
                Instruction::PutByValue {
                    keyed_feedback: 0,
                    base: a(0),
                    property: c(1),
                    src: c(0),
                    kind: 0,
                    cache: 0,
                },
                Instruction::Return { value: a(0) },
            ]
        });
        let text = dump_keyed(&program, vec![keyed(ChangeOwnProperty, 2)], Vec::new());
        assert!(text.contains("StoreNamed +2"), "{text}");
    }

    #[test]
    fn numeric_typed_stores_use_guards_without_slow_path_calls() {
        use crate::ir::TypedArrayElement;

        let program = assemble(|_| {
            vec![
                Instruction::PutByValue {
                    keyed_feedback: 0,
                    base: a(0),
                    property: c(1),
                    src: r(6),
                    kind: 0,
                    cache: 0,
                },
                Instruction::Return { value: a(0) },
            ]
        });
        let mut snapshot = snapshot_for(&program, test_layout());
        let layout = &mut snapshot.runtime.layout;
        layout.typed_array_kind_uint8 = 0;
        layout.typed_array_kind_uint8_clamped = 1;
        layout.typed_array_kind_uint16 = 2;
        layout.typed_array_kind_uint32 = 3;
        layout.typed_array_kind_int8 = 5;
        layout.typed_array_kind_int16 = 6;
        layout.typed_array_kind_int32 = 7;
        layout.typed_array_kind_float32 = 10;
        layout.typed_array_kind_float64 = 11;
        snapshot.executables[0].exit_sites = snapshot.add(&[(0, ExitKind::NoFeedback)]);
        let unprofiled = dump(&optimized_graph(&snapshot), &test_layout());
        for (kind, element) in [
            (0, TypedArrayElement::Uint8),
            (1, TypedArrayElement::Uint8Clamped),
            (2, TypedArrayElement::Uint16),
            (3, TypedArrayElement::Uint32),
            (5, TypedArrayElement::Int8),
            (6, TypedArrayElement::Int16),
            (7, TypedArrayElement::Int32),
            (10, TypedArrayElement::Float32),
            (11, TypedArrayElement::Float64),
        ] {
            assert!(
                unprofiled.contains(&format!("StoreElementAt TypedArray({element:?})")),
                "{unprofiled}"
            );
            snapshot.executables[0].feedback.keyed = snapshot.add(&[crate::snapshot::KeyedFeedbackSnapshot {
                bits: 1 | (1 << (9 + kind)),
            }]);
            snapshot.executables[0].exit_sites = List::empty();
            let text = dump(&optimized_graph(&snapshot), &test_layout());
            for name in ["CheckNumber", "CheckBounds"] {
                assert!(text.contains(name), "{text}");
            }
            assert!(
                text.contains(&format!("StoreElementAt TypedArray({element:?})")),
                "{text}"
            );
            match element {
                TypedArrayElement::Uint8Clamped => assert!(text.contains("Float64ToUint8Clamped"), "{text}"),
                TypedArrayElement::Float32 | TypedArrayElement::Float64 => {
                    assert!(!text.contains("Float64ToInt32"), "{text}");
                }
                _ => assert!(text.contains("Float64ToInt32"), "{text}"),
            }
            assert!(!text.contains("CallSlowPath"), "{text}");
            snapshot.executables[0].exit_sites = snapshot.add(&[(0, ExitKind::BadType), (0, ExitKind::OutOfBounds)]);
            let text = dump(&optimized_graph(&snapshot), &test_layout());
            assert!(!text.contains("CheckNumber"), "{text}");
            assert!(text.contains("CallSlowPath PutByValue"), "{text}");
        }
    }

    #[test]
    fn calls_forget_shapes_and_stores_forward_to_loads() {
        let program = assemble(|_| {
            vec![
                put_by_id(a(0), c(1), 0),
                get_by_id(r(5), a(0), 1),
                Instruction::Exp {
                    arith_feedback: 0,
                    dst: l(1),
                    lhs: l(1),
                    rhs: c(1),
                },
                get_by_id(r(6), a(0), 1),
                Instruction::Mov { dst: l(0), src: r(5) },
                Instruction::Return { value: r(6) },
            ]
        });
        let caches = vec![
            cache(vec![own(ChangeOwnProperty, 0x100, 2)]),
            cache(vec![own(GetOwnProperty, 0x100, 2)]),
        ];
        assert_dump(
            &dump_with_caches(&program, caches, Vec::new()),
            "
            [[B0]]:
              [[V13]] = LoadSlot l1
              [[V1]] = LoadSlot a0
              Jump [[B1]]
            [[B1]] (pc 0) <- [[B0]]:
              CheckObject ([[V1]]) [[[FS0]]]
              [[V4]]:pointer = CellAddress ([[V1]])
              CheckShape [0x100] ([[V1]], [[V4]]) [[[FS0]]]
              StoreNamed +2 ([[V1]], #10, [[V4]]) [[[FS0]]]
              [[V14]] = CallSlowPath Exp @15 ([[V13]], #10) [[[FS1]]]
              CheckShape [0x100] ([[V1]], [[V4]]) [[[FS2]]]
              [[V19]] = LoadNamed +2 ([[V1]], [[V4]]) [[[FS2]]]
              Return ([[V19]])
            frame states:
              [[FS0]]: pc 0 at {} frame [l1, a0]
              [[FS1]]: pc 15 after -> l1 {r5=#10} frame [a0]
              [[FS2]]: pc 21 at {r5=#10} frame [a0]
            ",
        );
    }

    #[test]
    fn unusable_caches_and_failed_speculations_stay_generic() {
        let program = assemble(|_| {
            vec![
                get_by_id(r(5), a(0), 0),
                get_by_id(r(6), a(0), 1),
                get_by_id(r(7), a(0), 2),
                put_by_id(a(0), r(5), 3),
                Instruction::Mov { dst: l(0), src: r(6) },
                Instruction::Return { value: r(7) },
            ]
        });
        let shapeless = PropertyCacheEntrySnapshot {
            shape: None,
            ..own(GetOwnProperty, 0x100, 1)
        };
        let megamorphic = PropertyCache {
            kind: PropertyCacheKind::Megamorphic,
            entries: vec![own(GetOwnProperty, 0x100, 1)],
        };
        let caches = vec![
            cache(vec![shapeless]),
            megamorphic,
            cache(vec![own(GetOwnProperty, 0x100, 1)]),
            cache(vec![own(PropertyCacheEntryType::AddOwnProperty, 0x100, 1)]),
        ];
        let exit_sites = vec![
            (program.offsets[1], ExitKind::NotObject),
            (program.offsets[2], ExitKind::BadShape),
        ];
        let dump = dump_with_caches(&program, caches, exit_sites);
        assert!(!dump.contains("Check"), "{dump}");
        // NB: Unspeculated accesses probe the live caches instead.
        assert_eq!(dump.matches("= ProbePropertyCache").count(), 3, "{dump}");
        assert_eq!(dump.matches("= ProbePropertyStore").count(), 1, "{dump}");
    }

    #[test]
    fn megamorphic_gets_of_one_value_share_an_object_check() {
        let program = assemble(|_| {
            vec![
                get_by_id(r(5), a(0), 0),
                get_by_id(r(6), a(0), 1),
                Instruction::Return { value: r(6) },
            ]
        });
        let megamorphic = || PropertyCache {
            kind: PropertyCacheKind::Megamorphic,
            entries: vec![own(GetOwnProperty, 0x100, 1)],
        };
        let caches = vec![megamorphic(), megamorphic()];
        let dump = dump_with_caches(&program, caches, Vec::new());
        assert_eq!(dump.matches("CheckObject").count(), 1, "{dump}");
        assert_eq!(dump.matches("= ProbePropertyCache").count(), 2, "{dump}");
    }

    #[test]
    fn properties_holding_accessors_are_not_loaded_as_data() {
        let program = assemble(|_| vec![get_by_id(r(5), a(0), 0), Instruction::Return { value: r(5) }]);
        let accessor = PropertyCacheEntrySnapshot {
            holds_accessor: true,
            ..own(GetOwnProperty, 0x100, 1)
        };
        let dump = dump_with_caches(&program, vec![cache(vec![accessor])], Vec::new());
        assert!(!dump.contains("LoadNamed"), "{dump}");
        assert_eq!(dump.matches("= ProbePropertyCache").count(), 1, "{dump}");
    }
}

pub(crate) mod inlining {
    use super::*;
    use crate::code::ExitKind;
    use crate::snapshot::CallFeedbackSnapshot;
    use crate::snapshot::CellId;
    use crate::snapshot::DirectCallTarget;
    use crate::snapshot::InlinedFunctionSnapshot;
    use crate::snapshot::InliningLimits;

    pub(crate) const CALLEE_FUNCTION: u64 = 0x5000;
    pub(crate) const GLOBAL_THIS: u64 = 0x6000;
    pub(crate) const REALM: u64 = 0x8000;
    pub(crate) const ENVIRONMENT: u64 = 0x9000;

    pub(crate) fn call(
        dst: Operand,
        callee: Operand,
        this_value: Operand,
        arguments: Vec<Operand>,
    ) -> Instruction<'static> {
        Instruction::Call {
            call_feedback: 0,
            dst,
            callee,
            this_value,
            argument_count: u32::try_from(arguments.len()).unwrap(),
            arguments: crate::test_zone().alloc_slice_copy(&arguments),
        }
    }

    pub(crate) fn function(strict: bool, uses_this: bool) -> InlinedFunctionSnapshot {
        InlinedFunctionSnapshot {
            super_base: None,
            has_own_new_target: true,
            function: CellId::from_address(CALLEE_FUNCTION),
            formal_parameter_count: 1,
            strict,
            uses_this,
            global_this: CellId::from_address(GLOBAL_THIS),
            realm: CellId::from_address(REALM),
            shared_data: crate::snapshot::CellId::from_address(0x5d00),
        }
    }

    /// A snapshot of `caller` whose call feedback slot 0 offers `callee` (with
    /// `test_layout()`) for inlining.
    pub(crate) fn snapshot_with_callee(
        caller: &Program,
        callee: &Program,
        function: InlinedFunctionSnapshot,
    ) -> Snapshot {
        let mut snapshot = snapshot_for(caller, test_layout());
        snapshot.runtime.heap_region_offset_mask = (1 << 48) - 1;
        snapshot.executables[0].cell = CellId::from_address(0x100);
        snapshot.executables[0].feedback.call = snapshot.add(&[CallFeedbackSnapshot {
            target: Some(function.function),
            inline_executable: Some(1),
            ..CallFeedbackSnapshot::default()
        }]);
        add_program(&mut snapshot, callee, test_layout());
        let callee_snapshot = &mut snapshot.executables[1];
        callee_snapshot.cell = CellId::from_address(0x200);
        callee_snapshot.function = Some(function);
        callee_snapshot.supports_legacy_arguments = !function.strict;
        callee_snapshot.environment = Some(CellId::from_address(ENVIRONMENT));
        snapshot.options.inlining = InliningLimits {
            always_inlined_instructions: 10,
            max_construct_instructions: 50,
            max_instructions: 30,
            budget_instructions: 250,
            max_depth: 5,
        };
        snapshot
    }

    fn dump_inlined(caller: &Program, callee: &Program, function: InlinedFunctionSnapshot) -> String {
        let snapshot = snapshot_with_callee(caller, callee, function);
        dump(&optimized_graph(&snapshot), &test_layout())
    }

    /// `return callee(10)` with the callee in a0.
    fn caller() -> Program {
        assemble(|_| {
            vec![
                Instruction::Enter,
                call(r(5), a(0), c(0), vec![c(1)]),
                Instruction::Return { value: r(5) },
            ]
        })
    }

    #[test]
    fn only_a_fresh_closure_can_spend_the_last_partial_inlining_budget() {
        let fresh = assemble(|_| {
            vec![
                Instruction::Enter,
                Instruction::NewFunction {
                    dst: r(6),
                    shared_function_data_index: 0,
                    home_object: None,
                },
                call(r(5), r(6), c(0), vec![c(1)]),
                Instruction::Return { value: r(5) },
            ]
        });
        let identity = assemble(|_| vec![Instruction::Enter, Instruction::Return { value: a(0) }]);
        let function = function(true, false);
        let template = |shared_data, index| {
            Some(crate::snapshot::ClosureTemplateSnapshot {
                sample_slot: crate::snapshot::SampleSlot(0x1000 + u64::from(index) * 8),
                shape: CellId::from_address(0x2000),
                shared_data,
                words: List::empty(),
                slots: List::empty(),
                inline_executable: Some(index),
            })
        };
        let mut snapshot = snapshot_with_callee(&fresh, &identity, function);
        snapshot.executables[0].closure_templates = snapshot.add(&[template(function.shared_data, 1)]);
        snapshot.options.inlining.always_inlined_instructions = 0;
        snapshot.options.inlining.budget_instructions = 1;
        let text = dump(&optimized_graph(&snapshot), &test_layout());
        assert!(!text.contains("AllocateFunction"), "{text}");

        snapshot.options.inlining.budget_instructions = 0;
        let text = dump(&optimized_graph(&snapshot), &test_layout());
        assert!(text.contains("AllocateFunction"), "{text}");

        // The outer closure spends the last instruction before its body calls the inner one.
        let mut nested = snapshot_with_callee(&fresh, &fresh, function);
        let inner = InlinedFunctionSnapshot {
            function: CellId::from_address(0x6000),
            shared_data: CellId::from_address(0x6100),
            ..function
        };
        add_program(&mut nested, &identity, test_layout());
        nested.executables[2].cell = CellId::from_address(0x300);
        nested.executables[2].function = Some(inner);
        nested.executables[2].environment = Some(CellId::from_address(ENVIRONMENT));
        nested.executables[0].closure_templates = nested.add(&[template(function.shared_data, 1)]);
        nested.executables[1].closure_templates = nested.add(&[template(inner.shared_data, 2)]);
        nested.options.inlining.always_inlined_instructions = 0;
        nested.options.inlining.budget_instructions = 1;
        let text = dump(&optimized_graph(&nested), &test_layout());
        assert!(text.contains("CallSlowPath Call @e1:"), "{text}");

        nested.options.inlining.budget_instructions = 5;
        let text = dump(&optimized_graph(&nested), &test_layout());
        assert!(!text.contains("AllocateFunction"), "{text}");

        let mut ordinary = snapshot_with_callee(&caller(), &identity, function);
        ordinary.options.inlining.always_inlined_instructions = 0;
        ordinary.options.inlining.budget_instructions = 1;
        let text = dump(&optimized_graph(&ordinary), &test_layout());
        assert!(text.contains("Call"), "{text}");
    }

    #[test]
    fn inlining_a_polymorphic_call_does_not_embed_the_sample_closure() {
        let identity = assemble(|_| vec![Instruction::Enter, Instruction::Return { value: a(0) }]);
        let function = function(true, false);
        let mut snapshot = snapshot_with_callee(&caller(), &identity, function);
        let calls = snapshot.executables[0].feedback.call;
        snapshot[calls][0].flags |= crate::snapshot::call_feedback_flags::POLYMORPHIC;
        let graph = optimized_graph(&snapshot);
        assert!(dump(&graph, &test_layout()).contains("CheckClosure"));
        assert!(graph.embedded_cells.contains(&function.shared_data));
        assert!(!graph.embedded_cells.contains(&function.function));
    }

    /// The IR of `return a0.value` whose cache entries call getters that
    /// are closures of the callee `return this`.
    fn dump_getter_call(getters: &[u64], exit_sites: Vec<(u32, ExitKind)>) -> String {
        dump_getter_call_with_budget(getters, exit_sites, 250)
    }

    /// Like `dump_getter_call()`, with a budget of `budget_instructions` for the callees that are not inlined always.
    fn dump_getter_call_with_budget(
        getters: &[u64],
        exit_sites: Vec<(u32, ExitKind)>,
        budget_instructions: u32,
    ) -> String {
        use super::property_access::{add_caches, cache, get_by_id, own};
        use crate::snapshot::{AccessorFunctionSnapshot, PropertyCacheEntrySnapshot, PropertyCacheEntryType};
        let program = assemble(|_| vec![get_by_id(r(5), a(0), 0), Instruction::Return { value: r(5) }]);
        let callee = assemble(|_| {
            vec![
                Instruction::Enter,
                Instruction::Return {
                    value: r(crate::bytecode::THIS_VALUE_REGISTER),
                },
            ]
        });
        let mut snapshot = snapshot_with_callee(&program, &callee, function(true, true));
        let entries = getters
            .iter()
            .enumerate()
            .map(|(index, getter)| PropertyCacheEntrySnapshot {
                accessor_function: Some(AccessorFunctionSnapshot {
                    function: CellId::from_address(*getter),
                    intrinsic: None,
                    inline_executable: Some(1),
                    native: None,
                    direct_call: List::empty(),
                }),
                holds_accessor: true,
                ..own(PropertyCacheEntryType::GetOwnProperty, 0x100 + 0x100 * index as u64, 0)
            })
            .collect();
        snapshot.executables[0].property_caches = add_caches(&mut snapshot, &[cache(entries)]);
        snapshot.executables[0].exit_sites = snapshot.add(&exit_sites);
        snapshot.options.inlining.budget_instructions = budget_instructions;
        dump(&optimized_graph(&snapshot), &test_layout())
    }

    #[test]
    fn small_getters_are_inlined_without_any_budget_left() {
        let dump = dump_getter_call_with_budget(&[CALLEE_FUNCTION], Vec::new(), 0);
        assert!(dump.contains("CheckAccessorFunction"), "{dump}");
        assert!(!dump.contains("ProbePropertyCache"), "{dump}");
    }

    #[test]
    fn getters_are_inlined_for_their_function_then_their_executable() {
        let dump = dump_getter_call(&[CALLEE_FUNCTION], Vec::new());
        assert!(dump.contains("CheckAccessorFunction"), "{dump}");
        assert!(!dump.contains("CheckClosure"), "{dump}");

        // Objects of the shape whose accessors have other closures of the
        // getter, once a check of the function failed, or seen by the cache.
        for dump in [
            dump_getter_call(&[CALLEE_FUNCTION], vec![(0, ExitKind::UnexpectedValue)]),
            dump_getter_call(&[CALLEE_FUNCTION, CALLEE_FUNCTION + 0x100], Vec::new()),
        ] {
            assert!(!dump.contains("CheckAccessorFunction"), "{dump}");
            assert!(dump.contains("LoadAccessorFunction"), "{dump}");
            assert!(dump.contains("CheckClosure"), "{dump}");
        }

        let dump = dump_getter_call(
            &[CALLEE_FUNCTION],
            vec![(0, ExitKind::UnexpectedValue), (0, ExitKind::BadCallTarget)],
        );
        assert!(!dump.contains("Accessor"), "{dump}");
    }

    #[test]
    fn accessors_that_are_not_inlined_are_called_directly() {
        use super::property_access::{add_caches, cache, get_by_id, own};
        use crate::snapshot::{AccessorFunctionSnapshot, PropertyCacheEntrySnapshot, PropertyCacheEntryType};
        let program = assemble(|_| vec![get_by_id(r(5), a(0), 0), Instruction::Return { value: r(5) }]);
        let dump_getters = |getters: &[u64]| {
            let mut snapshot = snapshot_with_callee(&program, &program, function(true, true));
            let entries = (1..).zip(getters).map(|(index, getter)| {
                let getter = CellId::from_address(*getter);
                PropertyCacheEntrySnapshot {
                    accessor_function: Some(AccessorFunctionSnapshot {
                        function: getter,
                        intrinsic: None,
                        inline_executable: None,
                        native: None,
                        direct_call: snapshot.add(&[DirectCallTarget {
                            function: InlinedFunctionSnapshot {
                                function: getter,
                                ..function(true, true)
                            },
                            executable: CellId::from_address(0x7000),
                            entry: 0x7100,
                            registers_and_locals_count: 10,
                            registers_and_locals_and_constants_count: 12,
                            function_fields: crate::snapshot::FunctionFrameFields::default(),
                            environment: None,
                            closures: false,
                        }]),
                    }),
                    holds_accessor: true,
                    ..own(PropertyCacheEntryType::GetOwnProperty, 0x100 * index, 0)
                }
            });
            let entries = entries.collect();
            snapshot.executables[0].property_caches = add_caches(&mut snapshot, &[cache(entries)]);
            dump(&optimized_graph(&snapshot), &test_layout())
        };

        // Shapes that share a getter share its call, and others switch between theirs.
        for (getters, calls) in [([0x9000, 0x9000], 1), ([0x9000, 0x9100], 2)] {
            let text = dump_getters(&getters);
            assert_eq!(text.matches("CheckAccessorFunction").count(), calls, "{text}");
            assert_eq!(text.matches("CallDirect @0").count(), calls, "{text}");
            assert!(!text.contains("ProbePropertyCache"), "{text}");
        }
    }

    #[test]
    fn inlined_legacy_arguments_use_eligibility_but_keep_closures_conservative() {
        use super::property_access::{add_caches, cache, get_by_id, own};
        use crate::snapshot::{AccessorFunctionSnapshot, PropertyCacheEntrySnapshot, PropertyCacheEntryType};
        let caller = assemble(|_| vec![get_by_id(r(5), a(0), 0), Instruction::Return { value: r(5) }]);
        let callee = assemble(|_| {
            vec![
                Instruction::Enter,
                call(r(5), r(6), c(0), Vec::new()),
                Instruction::Return { value: c(0) },
            ]
        });
        for (strict, eligible, closures) in [
            (false, false, false),
            (false, true, false),
            (false, false, true),
            (true, false, true),
        ] {
            let mut snapshot = snapshot_with_callee(&caller, &callee, function(strict, false));
            snapshot.executables[1].supports_legacy_arguments = eligible;
            let entries = (0..if closures { 2 } else { 1 })
                .map(|index| PropertyCacheEntrySnapshot {
                    accessor_function: Some(AccessorFunctionSnapshot {
                        function: CellId::from_address(CALLEE_FUNCTION + index * 0x100),
                        intrinsic: None,
                        inline_executable: Some(1),
                        native: None,
                        direct_call: List::empty(),
                    }),
                    holds_accessor: true,
                    ..own(PropertyCacheEntryType::GetOwnProperty, 0x100 + index * 0x100, 0)
                })
                .collect();
            snapshot.executables[0].property_caches = add_caches(&mut snapshot, &[cache(entries)]);
            let graph = build_graph(&snapshot, crate::test_zone()).unwrap();
            let frames = graph
                .frame_states
                .iter()
                .filter(|frame| frame.executable == 1)
                .collect::<Vec<_>>();
            assert!(!frames.is_empty());
            let expected = eligible || (closures && !strict);
            assert!(
                frames
                    .iter()
                    .all(|frame| !frame.legacy_arguments.is_empty() == expected)
            );
            let argument = test_layout().arguments_base();
            assert_eq!(
                frames
                    .iter()
                    .any(|frame| frame.values.iter().any(|(slot, _)| *slot == argument)),
                expected
            );
            assert_eq!(
                graph
                    .nodes
                    .iter()
                    .any(|node| matches!(node.op, Op::CheckClosure { .. })),
                closures
            );
        }
    }

    #[test]
    fn native_callees_forward_their_arguments() {
        // function identity(v) { return v; }
        let callee = assemble(|_| vec![Instruction::Enter, Instruction::Return { value: a(0) }]);
        assert_dump(
            &dump_inlined(&caller(), &callee, function(true, false)),
            "
            [[B0]]:
              [[V4]] = LoadSlot a0
              Jump [[B1]]
            [[B1]] (pc 0) <- [[B0]]:
              CheckValue 0xfff9000000005000 ([[V4]]) [[[FS0]]]
              Jump [[B2]]
            [[B2]] (pc 0) <- [[B1]]:
              Jump [[B3]]
            [[B3]] <- [[B2]]:
              Return (#10)
            frame states:
              [[FS0]]: pc 1 at {} frame [a0]
            ",
        );
    }

    #[test]
    fn slow_path_calls_in_callees_take_values_and_run_in_published_frames() {
        // function twice(v) { let x = v + v; return x; }
        let callee = assemble(|_| {
            vec![
                Instruction::Enter,
                Instruction::Exp {
                    arith_feedback: 0,
                    dst: r(5),
                    lhs: a(0),
                    rhs: a(0),
                },
                Instruction::Return { value: r(5) },
            ]
        });
        assert_dump(
            &dump_inlined(&caller(), &callee, function(true, false)),
            "
            [[B0]]:
              [[V4]] = LoadSlot a0
              Jump [[B1]]
            [[B1]] (pc 0) <- [[B0]]:
              CheckValue 0xfff9000000005000 ([[V4]]) [[[FS0]]]
              Jump [[B2]]
            [[B2]] (pc 0) <- [[B1]]:
              PublishFrame
              [[V9]] = CallSlowPath Exp @e1:1 (#10, #10) [[[FS2]]]
              [[V10]] = EmptyToUndefined ([[V9]])
              Jump [[B3]]
            [[B3]] <- [[B2]]:
              Return ([[V10]])
            frame states:
              [[FS0]]: pc 1 at {} frame [a0]
              [[FS1]]: pc 1 after -> r5 {}
              [[FS2]]: e1 pc 1 after -> r5 {r0=#empty, r2=#empty, r3=#empty, r4=#empty, r5=#empty} in [[FS1]]
            ",
        );

        // A callee's `this` that its caller did not bind is resolved by the
        // slow path, in a cold block.
        let resolves_this = assemble(|_| {
            vec![
                Instruction::Enter,
                Instruction::ResolveThisBinding,
                Instruction::Return { value: r(2) },
            ]
        });
        let text = dump_inlined(&caller(), &resolves_this, function(true, false));
        assert!(text.contains("CallSlowPath ResolveThisBinding @e1:1 [fs2]"), "{text}");
        assert!(!text.contains("Generic"), "{text}");
    }

    #[test]
    fn bindings_and_global_probes_take_the_execution_context_as_inputs() {
        // function closure() { counter = counter + step; return counter; }
        // with `step` a global variable and `counter` a binding of the
        // function's environment.
        let program = |dst: Operand| {
            assemble(move |_| {
                vec![
                    Instruction::Enter,
                    Instruction::GetInitializedBinding {
                        value_feedback: 0,
                        dst: r(5),
                        cache: crate::bytecode::EnvironmentCoordinate { hops: 1, index: 2 },
                    },
                    Instruction::GetGlobal {
                        value_feedback: 0,
                        dst: r(6),
                        identifier: crate::bytecode::IdentifierTableIndex(1),
                        cache: 0,
                    },
                    Instruction::Add {
                        arith_feedback: 0,
                        dst,
                        lhs: r(5),
                        rhs: r(6),
                    },
                    Instruction::SetLexicalBinding {
                        src: dst,
                        cache: crate::bytecode::EnvironmentCoordinate { hops: 1, index: 2 },
                    },
                    Instruction::Return { value: dst },
                ]
            })
        };
        // The compiled function reads them from its frame, once, and walks
        // to the binding's environment once.
        assert_dump(
            &dump(&build(&program(r(7))), &test_layout()),
            "
            [[B0]]:
              Jump [[B1]]
            [[B1]] (pc 0) <- [[B0]]:
              [[V4]]:pointer = LoadFrameField LexicalEnvironment
              [[V5]]:pointer = LoadOuterEnvironment ([[V4]])
              [[V6]] = LoadEnvironmentBinding 2 ([[V5]])
              [[V7]]:pointer = LoadFrameField Realm
              [[V8]]:pointer = LoadFrameField Executable
              [[V9]] = ProbeGlobalCache cache 0 ([[V7]], [[V8]])
              BranchTaggedEquals ([[V9]], #empty) -> [[B7]], [[B2]]
            [[B2]] <- [[B1]]:
              Jump [[B3]]
            [[B3]] <- [[B2]], [[B7]]:
              [[V15]] = Phi ([[V9]], [[V12]])
              EnsureFrameInitialized
              [[V16]] = CallSlowPath Add @16 ([[V6]], [[V15]]) [[[FS1]]]
              [[V20]] = LoadEnvironmentBinding 2 ([[V5]])
              BranchTaggedNotEquals ([[V20]], #empty) -> [[B4]], [[B6]]
            [[B4]] <- [[B3]]:
              StoreEnvironmentBinding 2 ([[V5]], [[V16]])
              Return ([[V16]])
            [[B7]] <- [[B1]] cold:
              [[V12]] = CallSlowPath GetGlobal @8 [[[FS0]]]
              Jump [[B3]]
            [[B6]] <- [[B3]] cold:
              CallSlowPath SetLexicalBinding @22 ([[V16]]) [[[FS2]]]
              Unreachable
            frame states:
              [[FS0]]: pc 8 at {r5=[[V6]]}
              [[FS1]]: pc 16 after -> r7 {} frame [r7]
              [[FS2]]: pc 22 at {r7=[[V16]]}
            ",
        );
        // Inlined callees have constant ones: those of their function.
        assert_dump(
            &dump_inlined(&caller(), &program(r(7)), function(true, false)),
            "
            [[B0]]:
              [[V4]] = LoadSlot a0
              Jump [[B1]]
            [[B1]] (pc 0) <- [[B0]]:
              CheckValue 0xfff9000000005000 ([[V4]]) [[[FS0]]]
              Jump [[B2]]
            [[B2]] (pc 0) <- [[B1]]:
              [[V10]]:pointer = LoadOuterEnvironment (#pointer:0x9000)
              [[V11]] = LoadEnvironmentBinding 2 ([[V10]])
              [[V14]] = ProbeGlobalCache cache 0 (#pointer:0x8000, #pointer:0x200)
              BranchTaggedEquals ([[V14]], #empty) -> [[B9]], [[B3]]
            [[B3]] <- [[B2]]:
              Jump [[B4]]
            [[B4]] <- [[B3]], [[B9]]:
              [[V20]] = Phi ([[V14]], [[V17]])
              PublishFrame
              [[V21]] = CallSlowPath Add @e1:16 ([[V11]], [[V20]]) [[[FS3]]]
              [[V25]] = LoadEnvironmentBinding 2 ([[V10]])
              BranchTaggedNotEquals ([[V25]], #empty) -> [[B5]], [[B10]]
            [[B5]] <- [[B4]]:
              StoreEnvironmentBinding 2 ([[V10]], [[V21]])
              Jump [[B8]]
            [[B8]] <- [[B5]]:
              Return ([[V21]])
            [[B9]] <- [[B2]] cold:
              PublishFrame
              [[V17]] = CallSlowPath GetGlobal @e1:8 [[[FS2]]]
              Jump [[B4]]
            [[B10]] <- [[B4]] cold:
              CallSlowPath SetLexicalBinding @e1:22 ([[V21]]) [[[FS4]]]
              Unreachable
            frame states:
              [[FS0]]: pc 1 at {} frame [a0]
              [[FS1]]: pc 1 after -> r5 {}
              [[FS2]]: e1 pc 8 at {r0=#empty, r2=#empty, r3=#empty, r4=#empty, r5=[[V11]]} in [[FS1]]
              [[FS3]]: e1 pc 16 after -> r7 {r0=#empty, r2=#empty, r3=#empty, r4=#empty, r7=#empty} in [[FS1]]
              [[FS4]]: e1 pc 22 at {r0=#empty, r2=#empty, r3=#empty, r4=#empty, r7=[[V21]]} in [[FS1]]
            ",
        );
    }

    #[test]
    fn exits_in_callees_describe_every_frame() {
        let callee = assemble(|_| {
            vec![
                Instruction::Enter,
                Instruction::Mov { dst: l(0), src: a(0) },
                Instruction::Add {
                    arith_feedback: 0,
                    dst: r(5),
                    lhs: l(0),
                    rhs: l(0),
                },
                Instruction::Return { value: r(5) },
            ]
        });
        let caller = assemble(|_| {
            vec![
                Instruction::Enter,
                Instruction::Mov { dst: r(6), src: c(0) },
                call(r(5), a(0), c(0), vec![c(1)]),
                Instruction::Add {
                    arith_feedback: 1,
                    dst: r(7),
                    lhs: r(5),
                    rhs: r(6),
                },
                Instruction::Return { value: r(7) },
            ]
        });
        let mut snapshot = snapshot_with_callee(&caller, &callee, function(true, false));
        // The callee's Add never ran; the caller's did.
        snapshot.executables[1].feedback.arith = snapshot.add(&[0]);
        snapshot.executables[0].feedback.arith = snapshot.add(&[0, 1]);
        assert_dump(
            &dump(&optimized_graph(&snapshot), &test_layout()),
            "
            [[B0]]:
              [[V5]] = LoadSlot a0
              Jump [[B1]]
            [[B1]] (pc 0) <- [[B0]]:
              CheckValue 0xfff9000000005000 ([[V5]]) [[[FS0]]]
              Jump [[B2]]
            [[B2]] (pc 0) <- [[B1]]:
              Exit NoFeedback [[[FS2]]]
            frame states:
              [[FS0]]: pc 4 at {r6=#0} frame [a0]
              [[FS1]]: pc 4 after -> r5 {r6=#0}
              [[FS2]]: e1 pc 4 at {r0=#empty, r2=#empty, r3=#empty, r4=#empty, l0=#10} in [[FS1]]
            ",
        );
    }

    #[test]
    fn sloppy_callees_get_the_global_this_or_an_object() {
        let callee = assemble(|_| vec![Instruction::Enter, Instruction::Return { value: r(2) }]);
        let with_this = |this| {
            assemble(move |_| {
                vec![
                    Instruction::Enter,
                    call(r(5), a(0), this, vec![]),
                    Instruction::Return { value: r(5) },
                ]
            })
        };
        // An undefined `this` becomes the global this value.
        let mut snapshot = snapshot_with_callee(&with_this(c(0)), &callee, function(false, true));
        let constants = snapshot.executables[0].constants;
        snapshot[constants][0] = value::UNDEFINED;
        let dump = dump(&optimized_graph(&snapshot), &test_layout());
        assert!(dump.contains("Return (#0xfff9000000006000)"), "{dump}");
        // Any other `this` must be an object.
        let dump = dump_inlined(&with_this(r(2)), &callee, function(false, true));
        assert!(dump.contains("CheckObject"), "{dump}");
        // Strict callees take `this` as it is.
        let dump = dump_inlined(&with_this(r(2)), &callee, function(true, true));
        assert!(!dump.contains("CheckObject"), "{dump}");
        assert!(dump.contains("CheckValue"), "{dump}");
    }

    #[test]
    fn callees_keep_their_reserved_registers_across_merges() {
        // function f(v) { if (v) {} return this; }
        let callee = assemble(|label| {
            vec![
                Instruction::Enter,
                Instruction::JumpFalse {
                    condition: a(0),
                    target: label(3),
                },
                Instruction::Jump { target: label(3) },
                Instruction::Return { value: r(2) },
            ]
        });
        let caller = assemble(|_| {
            vec![
                Instruction::Enter,
                call(r(5), a(0), r(2), vec![r(2)]),
                Instruction::Return { value: r(5) },
            ]
        });
        // The caller's `this` is loaded once, and the callee's flows through
        // the merge without being reloaded.
        let dump = dump_inlined(&caller, &callee, function(true, true));
        assert!(dump.contains("v3 = LoadSlot r2\n"), "{dump}");
        assert!(dump.contains("v20 = EmptyToUndefined (v3)\n"), "{dump}");
        assert_eq!(dump.matches("LoadSlot r2").count(), 1, "{dump}");
    }

    #[test]
    fn distinct_closures_share_the_executable_recursion_limit() {
        let mut snapshot = snapshot_with_callee(&caller(), &caller(), function(true, false));
        snapshot.options.inlining.max_depth = 10;
        snapshot.executables[1].cell = snapshot.executables[0].cell;
        for index in 1..=3 {
            if index > 1 {
                let copy = snapshot.executables[1];
                snapshot.add_executable(copy);
            }
            let calls = snapshot.add(&[CallFeedbackSnapshot {
                target: Some(CellId::from_address(CALLEE_FUNCTION + (index as u64 % 3) * 0x100)),
                inline_executable: Some((index % 3 + 1) as u32),
                ..CallFeedbackSnapshot::default()
            }]);
            let executable = &mut snapshot.executables[index];
            let function = executable.function.as_mut().unwrap();
            function.function = CellId::from_address(CALLEE_FUNCTION + (index as u64 - 1) * 0x100);
            executable.environment = Some(CellId::from_address(ENVIRONMENT + (index as u64 - 1) * 0x100));
            executable.feedback.call = calls;
        }
        let text = dump(&optimized_graph(&snapshot), &test_layout());
        assert_eq!(text.matches("CallSlowPath Call").count(), 1, "{text}");
        assert!(text.contains("CallSlowPath Call @e2:"), "{text}");
        assert!(text.contains("CheckValue 0xfff9000000005000"), "{text}");
        assert!(text.contains("CheckValue 0xfff9000000005100"), "{text}");
        assert!(!text.contains("CheckValue 0xfff9000000005200"), "{text}");
    }

    #[test]
    fn calls_that_cannot_be_inlined_stay_generic() {
        let identity = assemble(|_| vec![Instruction::Enter, Instruction::Return { value: a(0) }]);
        let is_inlined = |snapshot: &Snapshot| {
            let dump = dump(&optimized_graph(snapshot), &test_layout());
            !dump.contains("CallSlowPath Call")
        };
        assert!(is_inlined(&snapshot_with_callee(
            &caller(),
            &identity,
            function(true, false)
        )));

        // A call target that already turned out wrong here.
        let mut snapshot = snapshot_with_callee(&caller(), &identity, function(true, false));
        snapshot.executables[0].exit_sites = snapshot.add(&[(caller().offsets[1], ExitKind::BadCallTarget)]);
        assert!(!is_inlined(&snapshot));

        // Recursion, which inlines two levels deep.
        let mut snapshot = snapshot_with_callee(&caller(), &identity, function(true, false));
        snapshot.executables[1].cell = snapshot.executables[0].cell;
        assert!(is_inlined(&snapshot));
        let mut snapshot = snapshot_with_callee(&caller(), &caller(), function(true, false));
        snapshot.executables[1].cell = snapshot.executables[0].cell;
        snapshot.executables[1].feedback.call = snapshot.executables[0].feedback.call;
        let recursive = dump(&optimized_graph(&snapshot), &test_layout());
        assert_eq!(recursive.matches("CallSlowPath Call").count(), 1, "{recursive}");
        // One check of the call target for each inlined level.
        assert_eq!(
            recursive.matches("CheckValue 0xfff9000000005000").count(),
            2,
            "{recursive}"
        );

        // Mutual recursion of f and g, which inline each other until each runs in three frames.
        let mut snapshot = snapshot_with_callee(&caller(), &caller(), function(true, false));
        snapshot.options.inlining.max_depth = 10;
        let call = snapshot[snapshot.executables[0].feedback.call][0];
        let mut g = snapshot.executables[1];
        g.cell = CellId::from_address(0x300);
        g.feedback.call = snapshot.add(&[call]);
        snapshot.executables[1].feedback.call = snapshot.add(&[CallFeedbackSnapshot {
            inline_executable: Some(2),
            ..call
        }]);
        snapshot.add_executable(g);
        let mutual = dump(&optimized_graph(&snapshot), &test_layout());
        assert_eq!(mutual.matches("CallSlowPath Call").count(), 1, "{mutual}");
        assert!(mutual.contains("CallSlowPath Call @e2:"), "{mutual}");
        assert_eq!(mutual.matches("e1 pc 1 after").count(), 3, "{mutual}");
        assert_eq!(mutual.matches("e2 pc 1 after").count(), 3, "{mutual}");

        // A callee too big to inline.
        let big = assemble(|_| {
            let mut instructions = vec![Instruction::Enter];
            instructions.extend((0..40).map(|_| Instruction::Typeof { dst: r(5), src: a(0) }));
            instructions.push(Instruction::Return { value: r(5) });
            instructions
        });
        assert!(!is_inlined(&snapshot_with_callee(
            &caller(),
            &big,
            function(true, false)
        )));

        // A callee that needs its frame in memory.
        let needs_environment = assemble(|_| {
            vec![
                Instruction::Enter,
                Instruction::GetLexicalEnvironment { dst: r(5) },
                Instruction::Return { value: r(5) },
            ]
        });
        assert!(!is_inlined(&snapshot_with_callee(
            &caller(),
            &needs_environment,
            function(true, false)
        )));

        // A callee that creates an environment, which its inlined frame
        // would lose.
        let creates_environment = assemble(|_| {
            vec![
                Instruction::Enter,
                Instruction::CreateVariableEnvironment { dst: r(5), layout: 0 },
                Instruction::Return { value: a(0) },
            ]
        });
        assert!(!is_inlined(&snapshot_with_callee(
            &caller(),
            &creates_environment,
            function(true, false)
        )));
    }

    #[test]
    fn for_in_loops_are_inlined() {
        // function f(o) { for (k in o) {} return k; }
        let callee = assemble(|label| {
            vec![
                Instruction::Enter,
                Instruction::GetObjectPropertyIterator {
                    dst_keys: r(5),
                    dst_receiver: r(6),
                    object: a(0),
                    cache: 0,
                },
                Instruction::Mov { dst: r(7), src: c(0) },
                Instruction::ObjectPropertyIteratorNext {
                    dst_value: l(0),
                    dst_done: l(1),
                    receiver: r(6),
                    keys: r(5),
                    cursor: r(7),
                },
                Instruction::JumpFalseLoop {
                    condition: l(1),
                    target: label(3),
                },
                Instruction::Return { value: l(0) },
            ]
        });
        let dump = dump_inlined(&caller(), &callee, function(true, false));
        assert!(!dump.contains("CallSlowPath Call"), "{dump}");
        assert!(dump.contains("LoadPropertyIteratorKey"), "{dump}");
    }

    #[test]
    fn methods_loaded_as_constants_are_inlined_without_a_callee_check() {
        use crate::builder::tests::property_access::add_caches;
        use crate::builder::tests::property_access::cache;
        use crate::builder::tests::property_access::get_by_id;
        use crate::builder::tests::property_access::own;
        use crate::snapshot::PropertyCacheEntryType;

        // this.method(10), with the method on a prototype.
        let caller = assemble(|_| {
            vec![
                Instruction::Enter,
                get_by_id(r(6), a(0), 0),
                call(r(5), r(6), a(0), vec![c(1)]),
                Instruction::Return { value: r(5) },
            ]
        });
        let identity = assemble(|_| vec![Instruction::Enter, Instruction::Return { value: a(0) }]);
        let mut snapshot = snapshot_with_callee(&caller, &identity, function(true, false));
        let mut entry = own(PropertyCacheEntryType::GetPropertyInPrototypeChain, 0x100, 1);
        entry.prototype = Some(CellId::from_address(0x7000));
        entry.prototype_chain_validity = Some(CellId::from_address(0x7100));
        entry.prototype_property = Some(CellId::from_address(CALLEE_FUNCTION));
        snapshot.executables[0].property_caches = add_caches(&mut snapshot, &[cache(vec![entry])]);
        let text = dump(&optimized_graph(&snapshot), &test_layout());
        // The method's load is checked; the call of it is not.
        assert_eq!(text.matches("CheckValue").count(), 1, "{text}");
        assert!(text.contains("Return (#10)"), "{text}");
    }

    #[test]
    fn calls_forwarded_through_call_apply_and_bound_functions_are_inlined() {
        use crate::builder::tests::property_access::add_caches;
        use crate::builder::tests::property_access::cache;
        use crate::builder::tests::property_access::get_by_id;
        use crate::builder::tests::property_access::own;
        use crate::snapshot::ForwardedCallSnapshot;
        use crate::snapshot::Forwarding;
        use crate::snapshot::Intrinsic;
        use crate::snapshot::PropertyCacheEntryType;

        let identity = assemble(|_| vec![Instruction::Enter, Instruction::Return { value: a(0) }]);
        let forwarded = |forwarding| ForwardedCallSnapshot {
            forwarding,
            target: CellId::from_address(CALLEE_FUNCTION),
            target_intrinsic: None,
            argument_count: 1,
            inline_executable: Some(1),
            bound_this: value::UNDEFINED,
            bound_arguments_start: 0,
            bound_argument_count: 1,
            native_call: None,
            direct_call: List::empty(),
        };

        // a0.call(c0, c1), with `call` found on a prototype.
        let caller = assemble(|_| {
            vec![
                Instruction::Enter,
                get_by_id(r(6), a(0), 0),
                call(r(5), r(6), a(0), vec![c(0), c(1)]),
                Instruction::Return { value: r(5) },
            ]
        });
        let mut snapshot = snapshot_with_callee(&caller, &identity, function(true, false));
        let mut entry = own(PropertyCacheEntryType::GetPropertyInPrototypeChain, 0x100, 1);
        entry.prototype = Some(CellId::from_address(0x7000));
        entry.prototype_chain_validity = Some(CellId::from_address(0x7100));
        entry.prototype_property = Some(CellId::from_address(0x9000));
        entry.prototype_property_intrinsic = Some(Intrinsic::FunctionPrototypeCall);
        snapshot.executables[0].property_caches = add_caches(&mut snapshot, &[cache(vec![entry])]);
        let calls = snapshot.executables[0].feedback.call;
        snapshot[calls][0].target = Some(CellId::from_address(0x9000));
        let calls = snapshot.executables[0].feedback.call;
        snapshot[calls][0].inline_executable = None;
        let calls = snapshot.executables[0].feedback.call;
        let row = snapshot.add(&[forwarded(Forwarding::Call)]);
        snapshot[calls][0].forwarded = row;
        let text = dump(&optimized_graph(&snapshot), &test_layout());
        // The function `call` is called on is checked, and gets the second argument.
        assert!(text.contains("CheckValue 0xfff9000000005000 (v6)"), "{text}");
        assert!(text.contains("Return (#10)"), "{text}");

        // Calls that went to closures of that function accept any of them.
        let calls = snapshot.executables[0].feedback.call;
        snapshot[calls][0].flags |= crate::snapshot::call_feedback_flags::FORWARDED_CLOSURES;
        let text = dump(&optimized_graph(&snapshot), &test_layout());
        assert!(text.contains("CheckClosure"), "{text}");
        assert!(!text.contains("CheckValue 0xfff9000000005000"), "{text}");
        assert!(text.contains("Return (#10)"), "{text}");

        // a0.apply(c0, [c1]) forwards the initialized element directly.
        let caller = assemble(|_| {
            vec![
                Instruction::Enter,
                get_by_id(r(6), a(0), 0),
                Instruction::NewArray {
                    dst: r(7),
                    element_count: 1,
                    elements: crate::test_zone().alloc_slice_copy(&[c(1)]),
                },
                call(r(5), r(6), a(0), vec![c(0), r(7)]),
                Instruction::Return { value: r(5) },
            ]
        });
        let mut snapshot = snapshot_with_callee(&caller, &identity, function(true, false));
        snapshot.runtime.array_allocation.slow_path = 1;
        entry.prototype_property_intrinsic = Some(Intrinsic::FunctionPrototypeApply);
        snapshot.executables[0].property_caches = add_caches(&mut snapshot, &[cache(vec![entry])]);
        let calls = snapshot.executables[0].feedback.call;
        snapshot[calls][0].target = entry.prototype_property;
        snapshot[calls][0].inline_executable = None;
        let row = snapshot.add(&[forwarded(Forwarding::Apply)]);
        snapshot[calls][0].forwarded = row;
        let text = dump(&optimized_graph(&snapshot), &test_layout());
        assert!(text.contains("CheckValue 0xfff9000000005000"), "{text}");
        assert!(text.contains("Return (#10)"), "{text}");

        // A bound function in a0 called with c1, bound to 7.
        let caller = assemble(|_| {
            vec![
                Instruction::Enter,
                call(r(5), a(0), c(0), vec![c(1)]),
                Instruction::Return { value: r(5) },
            ]
        });
        let mut snapshot = snapshot_with_callee(&caller, &identity, function(true, false));
        let calls = snapshot.executables[0].feedback.call;
        snapshot[calls][0].target = Some(CellId::from_address(0x9100));
        let calls = snapshot.executables[0].feedback.call;
        snapshot[calls][0].inline_executable = None;
        let calls = snapshot.executables[0].feedback.call;
        let row = snapshot.add(&[forwarded(Forwarding::Bound)]);
        snapshot[calls][0].forwarded = row;
        snapshot.executables[0].feedback.bound_arguments = snapshot.add(&[value::int32(7)]);
        let graph = optimized_graph(&snapshot);
        let text = dump(&graph, &test_layout());
        assert!(text.contains("CheckValue 0xfff9000000009100"), "{text}");
        assert!(text.contains("Return (#7)"), "{text}");
        assert!(graph.embedded_cells.contains(&CellId::from_address(0x9100)));

        // Five bound arguments from the middle of the table: the callee gets the last.
        let fifth_argument = Operand::from_raw(test_layout().arguments_base() + 4);
        let fifth = assemble(|_| vec![Instruction::Enter, Instruction::Return { value: fifth_argument }]);
        let mut snapshot = snapshot_with_callee(&caller, &fifth, function(true, false));
        snapshot.executables[1].layout.number_of_arguments = 5;
        let calls = snapshot.executables[0].feedback.call;
        snapshot[calls][0].target = Some(CellId::from_address(0x9100));
        let calls = snapshot.executables[0].feedback.call;
        snapshot[calls][0].inline_executable = None;
        let mut five = forwarded(Forwarding::Bound);
        five.bound_arguments_start = 2;
        five.bound_argument_count = 5;
        let calls = snapshot.executables[0].feedback.call;
        let row = snapshot.add(&[five]);
        snapshot[calls][0].forwarded = row;
        snapshot.executables[0].feedback.bound_arguments = snapshot.add(&(1..=8).map(value::int32).collect::<Vec<_>>());
        let text = dump(&optimized_graph(&snapshot), &test_layout());
        assert!(text.contains("CheckValue 0xfff9000000009100"), "{text}");
        assert!(text.contains("Return (#7)"), "{text}");

        // Bound arguments past the end of the table are not inlined.
        five.bound_arguments_start = 4;
        let calls = snapshot.executables[0].feedback.call;
        let row = snapshot.add(&[five]);
        snapshot[calls][0].forwarded = row;
        let text = dump(&optimized_graph(&snapshot), &test_layout());
        assert!(!text.contains("CheckValue 0xfff9000000009100"), "{text}");
    }

    #[test]
    fn calls_that_are_not_inlined_call_direct_targets_directly() {
        let target = DirectCallTarget {
            function: function(false, true),
            executable: CellId::from_address(0x7000),
            entry: 0x7100,
            registers_and_locals_count: 10,
            registers_and_locals_and_constants_count: 12,
            function_fields: crate::snapshot::FunctionFrameFields::default(),
            environment: None,
            closures: false,
        };
        let identity = assemble(|_| vec![Instruction::Enter, Instruction::Return { value: a(0) }]);
        let mut snapshot = snapshot_with_callee(&caller(), &identity, function(true, false));
        let calls = snapshot.executables[0].feedback.call;
        let row = snapshot.add(&[DirectCallTarget {
            function: function(true, false),
            ..target
        }]);
        snapshot[calls][0].direct_call = row;
        // Inlining comes first.
        let text = dump(&optimized_graph(&snapshot), &test_layout());
        assert!(!text.contains("CallDirect"), "{text}");

        let calls = snapshot.executables[0].feedback.call;
        snapshot[calls][0].inline_executable = None;
        let calls = snapshot.executables[0].feedback.call;
        let row = snapshot.add(&[target]);
        snapshot[calls][0].direct_call = row;
        let graph = optimized_graph(&snapshot);
        let text = dump(&graph, &test_layout());
        // NB: The callee, the `this` value (the sloppy callee reads it) and
        //     the argument are inputs.
        let expected = format!("CallDirect @{} of target 0 (v6, #0, #10) [fs", caller().offsets[1]);
        assert!(text.contains(&expected), "{text}");
        // NB: The call's value is its result.
        assert!(!text.contains("LoadSlot r5"), "{text}");
        for cell in [CALLEE_FUNCTION, 0x7000, REALM, GLOBAL_THIS] {
            assert!(graph.embedded_cells.contains(&CellId::from_address(cell)), "{cell:#x}");
        }

        // Calls with more operands than a direct call takes as inputs in
        // registers take them anywhere, and store them to the frame.
        let many_arguments = assemble(|_| {
            vec![
                Instruction::Enter,
                call(r(5), a(0), c(0), vec![c(1); crate::codegen::DIRECT_CALL_MAX_INPUTS]),
                Instruction::Return { value: r(5) },
            ]
        });
        let mut many = snapshot_with_callee(&many_arguments, &identity, function(true, false));
        let calls = many.executables[0].feedback.call;
        many[calls][0].inline_executable = None;
        let calls = many.executables[0].feedback.call;
        let row = many.add(&[target]);
        many[calls][0].direct_call = row;
        let text = dump(&optimized_graph(&many), &test_layout());
        let expected = format!(
            "CallDirect @{} storing operands of target 0 (v6, #0, #10, #10, #10, #10, #10, #10) [fs",
            many_arguments.offsets[1]
        );
        assert!(text.contains(&expected), "{text}");

        // Without a target, the call is a call of the runtime's call helper.
        let calls = snapshot.executables[0].feedback.call;
        snapshot[calls][0].direct_call = List::empty();
        let text = dump(&optimized_graph(&snapshot), &test_layout());
        assert!(text.contains("CallSlowPath Call"), "{text}");
    }
}

mod arguments {
    use libjs_abi::ArgumentsKind;

    use super::*;
    use crate::builder::tests::inlining::call;
    use crate::builder::tests::property_access::add_caches;
    use crate::builder::tests::property_access::cache;
    use crate::builder::tests::property_access::get_by_id;
    use crate::builder::tests::property_access::own;
    use crate::snapshot::CellId;
    use crate::snapshot::Intrinsic;
    use crate::snapshot::PropertyCacheEntryType;

    fn create_arguments(mapped: bool) -> Instruction<'static> {
        Instruction::CreateArguments {
            dst: Some(l(0)),
            kind: if mapped {
                ArgumentsKind::Mapped
            } else {
                ArgumentsKind::Unmapped
            } as u8,
        }
    }

    fn build(program: &Program, configure: impl FnOnce(&mut Snapshot)) -> String {
        let mut snapshot = snapshot_for(program, test_layout());
        snapshot.runtime.heap_region_offset_mask = (1 << 48) - 1;
        configure(&mut snapshot);
        dump(&optimized_graph(&snapshot), &test_layout())
    }

    #[test]
    fn apply_forwards_the_frame_arguments() {
        // a0.method.apply(a0, arguments), with `apply` found on a prototype.
        let program = assemble(|_| {
            vec![
                Instruction::Enter,
                create_arguments(true),
                get_by_id(r(6), a(0), 0),
                get_by_id(r(7), r(6), 1),
                call(r(5), r(7), r(6), vec![a(0), l(0)]),
                Instruction::Return { value: r(5) },
            ]
        });
        let mut apply = own(PropertyCacheEntryType::GetPropertyInPrototypeChain, 0x200, 1);
        apply.prototype = Some(CellId::from_address(0x7000));
        apply.prototype_chain_validity = Some(CellId::from_address(0x7100));
        apply.prototype_property = Some(CellId::from_address(0x7200));
        apply.prototype_property_intrinsic = Some(Intrinsic::FunctionPrototypeApply);
        let text = build(&program, |snapshot| {
            snapshot.executables[0].property_caches = add_caches(
                snapshot,
                &[
                    cache(vec![own(PropertyCacheEntryType::GetOwnProperty, 0x100, 0)]),
                    cache(vec![apply]),
                ],
            );
        });
        assert!(text.contains("CallForwardingArguments"), "{text}");
        assert!(!text.contains("CreateArguments"), "{text}");

        // Without knowing the callee is apply, the object is needed.
        let mut not_apply = apply;
        not_apply.prototype_property_intrinsic = None;
        let text = build(&program, |snapshot| {
            snapshot.executables[0].property_caches = add_caches(
                snapshot,
                &[
                    cache(vec![own(PropertyCacheEntryType::GetOwnProperty, 0x100, 0)]),
                    cache(vec![not_apply]),
                ],
            );
        });
        assert!(text.contains("Generic CreateArguments"), "{text}");
    }

    #[test]
    fn generic_nodes_are_followed_by_loads_of_the_slots_they_write() {
        // Where the node does not continue, the frame holds what it wrote to its outputs, or their old values.
        let program = assemble(|_| {
            vec![
                Instruction::Enter,
                create_arguments(true),
                Instruction::Return { value: l(0) },
            ]
        });
        assert_dump(
            &build(&program, |_| {}),
            "
            Generic CreateArguments @1 [[[FS0]]]
            [[ARGUMENTS]] = LoadSlot l0
            [[RESULT]] = EmptyToUndefined ([[ARGUMENTS]])
            Return ([[RESULT]])
            frame states:
              [[FS0]]: pc 1 after -> l0 {} frame [l0]
            ",
        );
    }

    #[test]
    fn spreads_forward_the_frame_arguments() {
        let program = assemble(|_| {
            vec![
                Instruction::Enter,
                create_arguments(false),
                Instruction::NewArray {
                    dst: r(7),
                    element_count: 0,
                    elements: &[],
                },
                Instruction::ArrayAppend {
                    dst: r(7),
                    src: l(0),
                    is_spread: true,
                },
                Instruction::CallWithArgumentArray {
                    call_feedback: 0,
                    dst: r(5),
                    callee: a(0),
                    this_value: c(0),
                    arguments: r(7),
                },
                Instruction::Return { value: r(5) },
            ]
        });
        let text = build(&program, |_| {});
        assert!(text.contains("CallForwardingArguments"), "{text}");
        assert!(
            !text.contains("CreateArguments") && !text.contains("NewArray"),
            "{text}"
        );
    }

    #[test]
    fn other_uses_create_the_object() {
        let returns_it = assemble(|_| {
            vec![
                Instruction::Enter,
                create_arguments(false),
                Instruction::Return { value: l(0) },
            ]
        });
        let text = build(&returns_it, |_| {});
        assert!(text.contains("Generic CreateArguments"), "{text}");

        // Writes to arguments keep it from being virtual, and so do writes to
        // the parameters a mapped object aliases.
        let writes_argument = assemble(|_| {
            vec![
                Instruction::Enter,
                create_arguments(false),
                Instruction::Mov { dst: a(0), src: c(1) },
                Instruction::GetLength {
                    keyed_feedback: 0,
                    dst: r(5),
                    base: l(0),
                    cache: 0,
                },
                Instruction::Return { value: r(5) },
            ]
        });
        assert!(build(&writes_argument, |_| {}).contains("Generic CreateArguments"));

        let reads_length = |mapped| {
            assemble(move |_| {
                vec![
                    Instruction::Enter,
                    create_arguments(mapped),
                    Instruction::GetLength {
                        keyed_feedback: 0,
                        dst: r(5),
                        base: l(0),
                        cache: 0,
                    },
                    Instruction::Return { value: r(5) },
                ]
            })
        };
        assert!(build(&reads_length(false), |_| {}).contains("ArgumentCount"));
        let aliased = |snapshot: &mut Snapshot| snapshot.executables[0].mapped_arguments_alias_parameters = true;
        assert!(build(&reads_length(true), aliased).contains("ArgumentCount"));
    }
}

fn dump_bitwise_or(feedback: u8) -> String {
    let program = assemble(|_| {
        vec![
            Instruction::BitwiseOr {
                dst: r(5),
                lhs: a(0),
                rhs: r(6),
                arith_feedback: 0,
            },
            Instruction::Return { value: r(5) },
        ]
    });
    let mut snapshot = snapshot_for(&program, test_layout());
    snapshot.executables[0].feedback.arith = snapshot.add(&[feedback]);
    dump(&optimized_graph(&snapshot), &test_layout())
}

#[test]
fn subtract_boolean_operands_as_integers() {
    let program = assemble(|_| {
        vec![
            Instruction::Sub {
                dst: r(5),
                lhs: a(0),
                rhs: r(6),
                arith_feedback: 0,
            },
            Instruction::Return { value: r(5) },
        ]
    });
    let mut snapshot = snapshot_for(&program, test_layout());
    snapshot.executables[0].feedback.arith = snapshot.add(&[crate::snapshot::arith_feedback::BOOLEAN]);
    let text = dump(&optimized_graph(&snapshot), &test_layout());
    assert_eq!(text.matches("BranchInt32OrBoolean").count(), 2, "{text}");
    assert!(text.contains("Int32Sub") && !text.contains("CallSlowPath"), "{text}");
}

#[test]
fn bitwise_operands_that_were_booleans_are_read_as_int32s() {
    use crate::snapshot::arith_feedback::{BOOLEAN, INT32, OTHER, STRING};
    let text = dump_bitwise_or(INT32 | BOOLEAN);
    assert_eq!(text.matches("BranchInt32OrBoolean").count(), 2, "{text}");
    assert!(text.contains("Int32BitwiseOr"), "{text}");
    // Operands of other kinds never came, so they exit rather than run the slow path.
    assert!(
        text.contains("Exit SlowPath") && !text.contains("CallSlowPath"),
        "{text}"
    );
    // Other kinds that came, like undefined or strings, take the slow path.
    for other in [OTHER, STRING] {
        let text = dump_bitwise_or(INT32 | BOOLEAN | other);
        assert_eq!(text.matches("CallSlowPath BitwiseOr").count(), 1, "{text}");
    }
    // Other operands, like undefined, are no booleans.
    let text = dump_bitwise_or(INT32 | OTHER);
    assert!(!text.contains("BranchInt32OrBoolean"), "{text}");
    // Without booleans, int32 speculation checks the operands instead.
    let text = dump_bitwise_or(INT32);
    assert!(!text.contains("BranchInt32OrBoolean"), "{text}");
    assert_eq!(text.matches("CheckInt32").count(), 2, "{text}");
}

#[test]
fn numeric_feedback_uses_number_guards_instead_of_type_dispatch() {
    let program = assemble(|_| {
        vec![
            Instruction::Add {
                dst: r(5),
                lhs: a(0),
                rhs: r(6),
                arith_feedback: 0,
            },
            Instruction::Return { value: r(5) },
        ]
    });
    let mut snapshot = snapshot_for(&program, test_layout());
    snapshot.executables[0].feedback.arith = snapshot.add(&[crate::snapshot::arith_feedback::DOUBLE]);
    let graph = optimized_graph(&snapshot);
    let text = dump(&graph, &test_layout());
    assert_eq!(text.matches("CheckNumber").count(), 2, "{text}");
    assert!(text.contains("Float64Add"), "{text}");
    assert!(!text.contains("BranchInt32Value"), "{text}");
    assert!(!text.contains("CallSlowPath"), "{text}");
}

#[test]
fn captured_object_bindings_are_guarded_before_becoming_constants() {
    let coordinate = crate::bytecode::EnvironmentCoordinate { hops: 0, index: 2 };
    let program = assemble(|_| {
        vec![
            Instruction::GetInitializedBinding {
                value_feedback: 0,
                dst: r(5),
                cache: coordinate,
            },
            Instruction::Return { value: r(5) },
        ]
    });
    let mut snapshot = snapshot_for(&program, test_layout());
    let object = crate::snapshot::CellId::from_address(0x1234);
    let bits = value::tagged(value::OBJECT_TAG) | object.test_address();
    snapshot.executables[0].captured_bindings = snapshot.add(&[(
        coordinate,
        crate::snapshot::GlobalValueSnapshot {
            bits,
            cell: Some(object),
            is_plain_object: false,
            intrinsic: None,
            inline_executable: None,
            typed_array: None,
            has_instance: None,
        },
    )]);
    let graph = optimized_graph(&snapshot);
    let text = dump(&graph, &test_layout());
    assert!(text.contains("LoadEnvironmentBinding 2"), "{text}");
    assert!(text.contains(&format!("CheckValue {bits:#x}")), "{text}");
    assert!(text.contains(&format!("Return (#0x{bits:x})")), "{text}");
    assert!(graph.embedded_cells.contains(&object));

    snapshot.executables[0].exit_sites = snapshot.add(&[(0, ExitKind::UnexpectedValue)]);
    let text = dump(&optimized_graph(&snapshot), &test_layout());
    assert!(text.contains("LoadEnvironmentBinding 2"), "{text}");
    assert!(!text.contains("CheckValue"), "{text}");
    assert!(!text.contains(&format!("Return (#0x{bits:x})")), "{text}");
}

#[test]
fn captured_typed_arrays_use_guarded_fixed_lengths() {
    use crate::ir::TypedArrayElement;
    use crate::snapshot::{GlobalValueSnapshot, KeyedFeedbackSnapshot, TypedArraySnapshot};
    let coordinate = crate::bytecode::EnvironmentCoordinate { hops: 0, index: 2 };
    let program = assemble(|_| {
        vec![
            Instruction::GetInitializedBinding {
                value_feedback: 0,
                dst: r(5),
                cache: coordinate,
            },
            Instruction::GetByValue {
                keyed_feedback: 0,
                dst: r(6),
                base: r(5),
                property: c(0),
                cache: 0,
            },
            Instruction::Return { value: r(6) },
        ]
    });
    let mut snapshot = snapshot_for(&program, test_layout());
    snapshot.runtime.layout.typed_array_kind_uint16 = 3;
    snapshot.executables[0].feedback.keyed = snapshot.add(&[KeyedFeedbackSnapshot {
        bits: 1 | (1 << (9 + 3)),
    }]);
    let object = crate::snapshot::CellId::from_address(0x1234);
    let bits = value::tagged(value::OBJECT_TAG) | object.test_address();
    snapshot.executables[0].captured_bindings = snapshot.add(&[(
        coordinate,
        GlobalValueSnapshot {
            bits,
            cell: Some(object),
            is_plain_object: false,
            intrinsic: None,
            inline_executable: None,
            has_instance: None,
            typed_array: Some(TypedArraySnapshot {
                element: TypedArrayElement::Uint16,
                fixed_length: Some(8),
                storage: None,
            }),
        },
    )]);
    let text = dump(&optimized_graph(&snapshot), &test_layout());
    assert!(text.contains("CheckTypedArrayStorage"), "{text}");
    assert!(text.contains("LoadTypedArrayDataOffset"), "{text}");
    assert!(!text.contains("LoadTypedArrayLength"), "{text}");
    assert!(!text.contains("CheckElements"), "{text}");
    assert!(!text.contains("CheckBounds"), "{text}");

    // Code that knows where the data is depends on it staying there instead.
    let captured_bindings = snapshot.executables[0].captured_bindings;
    snapshot[captured_bindings][0].1.typed_array.as_mut().unwrap().storage = Some((object, 0x4000));
    let graph = optimized_graph(&snapshot);
    assert!(
        graph.dependencies.iter().any(|dependency| *dependency
            == crate::code::Dependency::TypedArrayStorage {
                array: object,
                offset: 0x4000
            }),
        "the code depends on the storage"
    );
    let text = dump(&graph, &test_layout());
    assert!(text.contains("TypedArrayDataAddress (#pointer:0x4000)"), "{text}");
    assert!(!text.contains("CheckTypedArrayStorage"), "{text}");
    assert!(!text.contains("LoadTypedArrayDataOffset"), "{text}");

    let captured_bindings = snapshot.executables[0].captured_bindings;
    snapshot[captured_bindings][0]
        .1
        .typed_array
        .as_mut()
        .unwrap()
        .fixed_length = None;
    let text = dump(&optimized_graph(&snapshot), &test_layout());
    assert!(text.contains("LoadTypedArrayLength"), "{text}");
    assert!(!text.contains("CheckTypedArrayStorage"), "{text}");
    assert!(!text.contains("CheckElements"), "{text}");

    let captured_bindings = snapshot.executables[0].captured_bindings;
    snapshot[captured_bindings][0].1.typed_array.as_mut().unwrap().element = TypedArrayElement::Int8;
    let text = dump(&optimized_graph(&snapshot), &test_layout());
    assert!(text.contains("CheckElements TypedArray(Uint16)"), "{text}");
    // A length of 2^31 or more is loaded, capped at 2^31, rather than made a constant.
    snapshot[captured_bindings][0]
        .1
        .typed_array
        .as_mut()
        .unwrap()
        .fixed_length = Some(1 << 31);
    let text = dump(&optimized_graph(&snapshot), &test_layout());
    assert!(text.contains("LoadTypedArrayLength"), "{text}");
    assert!(!text.contains("CheckTypedArrayStorage"), "{text}");
}

#[test]
fn array_length_specialization_requires_monomorphic_receivers_and_exit_gates() {
    use crate::snapshot::{KeyedFeedbackSnapshot, keyed_feedback_bits};
    let program = assemble(|_| {
        vec![
            Instruction::GetLength {
                keyed_feedback: 0,
                dst: r(5),
                base: a(0),
                cache: 0,
            },
            Instruction::Return { value: r(5) },
        ]
    });
    let mut snapshot = snapshot_for(&program, test_layout());
    snapshot.executables[0].feedback.cache_value = snapshot.add(&[crate::snapshot::value_feedback::INT32]);
    for bits in [
        0,
        keyed_feedback_bits::OTHER_ELEMENTS,
        keyed_feedback_bits::MAGICAL_LENGTH | keyed_feedback_bits::OTHER_ELEMENTS,
        keyed_feedback_bits::MAGICAL_LENGTH,
    ] {
        snapshot.executables[0].feedback.keyed = snapshot.add(&[KeyedFeedbackSnapshot { bits }]);
        let text = dump(&optimized_graph(&snapshot), &test_layout());
        if bits == keyed_feedback_bits::MAGICAL_LENGTH {
            assert!(text.contains("CheckArray"), "{text}");
            assert!(text.contains("CheckNonNegativeInt32"), "{text}");
            assert!(!text.contains("CallSlowPath"), "{text}");
        } else {
            assert!(!text.contains("CheckArray"), "{text}");
            assert!(text.contains("CallSlowPath"), "{text}");
        }
    }
    for kind in [ExitKind::BadType, ExitKind::Overflow] {
        snapshot.executables[0].exit_sites = snapshot.add(&[(0, kind)]);
        let text = dump(&optimized_graph(&snapshot), &test_layout());
        assert!(!text.contains("CheckArray"), "{text}");
        assert!(text.contains("CallSlowPath"), "{text}");
    }
}

mod globals {
    use super::*;
    use crate::snapshot::CellId;
    use crate::snapshot::GlobalCacheSnapshot;
    use crate::snapshot::GlobalValueSnapshot;
    use crate::snapshot::GlobalsSnapshot;

    #[test]
    fn global_variables_the_cache_found_resolve_without_the_interpreter() {
        let program = assemble(|_| {
            vec![
                Instruction::Enter,
                Instruction::ResolveGlobalBinding {
                    dst: r(5),
                    identifier: crate::bytecode::IdentifierTableIndex(0),
                    cache: 0,
                },
                Instruction::Return { value: r(5) },
            ]
        });
        let build = |cache: Option<GlobalCacheSnapshot>| {
            let mut snapshot = snapshot_for(&program, test_layout());
            snapshot.runtime.heap_region_offset_mask = (1 << 48) - 1;
            snapshot.executables[0].globals = Some(GlobalsSnapshot {
                object: CellId::from_address(0x1000),
                declarative_environment: CellId::from_address(0x2000),
                environment_serial: 1,
                caches: snapshot.add(&[cache]),
            });
            dump(&optimized_graph(&snapshot), &test_layout())
        };

        // A binding of the global declarative environment stays.
        let binding = GlobalCacheSnapshot::Binding {
            index: 0,
            mutable: true,
            assigned: true,
            value: None,
        };
        let text = build(Some(binding));
        assert!(!text.contains("ResolveGlobalBinding"), "{text}");
        assert!(!text.contains("CheckShape"), "{text}");

        // A property of the global object stays while the object keeps its shape.
        let property = GlobalCacheSnapshot::Property {
            shape: CellId::from_address(0x3000),
            dictionary_generation: None,
            offset: 0,
            writes_data_property: true,
            assigned: true,
            value: GlobalValueSnapshot {
                bits: crate::ir::value::UNDEFINED,
                inline_executable: None,
                cell: None,
                is_plain_object: false,
                intrinsic: None,
                has_instance: None,
                typed_array: None,
            },
        };
        let text = build(Some(property));
        assert!(text.contains("CheckShape"), "{text}");
        assert!(!text.contains("ResolveGlobalBinding"), "{text}");

        // A variable the cache did not find is the interpreter's to resolve.
        let text = build(None);
        assert!(text.contains("CallSlowPath ResolveGlobalBinding"), "{text}");
    }
}
