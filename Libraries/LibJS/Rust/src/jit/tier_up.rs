/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The tier-up policy, which runs when an executable has used up its tier-up budget.

use core::ops::ControlFlow;
use core::ptr::NonNull;

use libjs_jit::CompileFailure;

use super::allocation::SampleSlots;
use super::code::{CompileState, FRUITLESS_LOOP_CHECKS_AFTER_INSTALL, JitCode, SnapshotExecutable};
use super::compile_queue::{CompileQueue, CompileResult, Compiled};
use super::data_memory::DataMemory;
use super::executable_memory::ExecutableMemory;
use super::snapshot::{CapturedSnapshot, capture_snapshot};
use super::{CompileJob, JitState, executable_of};
use crate::bytecode::executable::Executable;
use crate::bytecode::feedback::tier_up_costs;
use crate::gc::defer_gc::DeferGc;
use crate::interpreter::vm::Vm;
use crate::jit::InterpreterTier;
use crate::jit::options::Options;
use crate::jit_hints::RefusalReason;
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::execution_context::{ExecutionContext, ScriptOrModule};
use crate::layout::function_object::EcmascriptFunctionObject;
use crate::runtime::ecmascript_function_object::as_ecmascript_function_object;
use crate::runtime::native_javascript_backed_function::NativeJavaScriptBackedFunction;
use crate::runtime::realm_watchpoints;
use crate::runtime::shared_function_instance_data::FunctionKind;
use crate::runtime::source_text_module::SourceTextModule;

/// `threshold` invocations.
fn threshold_budget(options: &Options) -> i32 {
    let budget = i64::from(options.threshold) * i64::from(tier_up_costs::FUNCTION_ENTRY);
    i32::try_from(budget).unwrap_or(i32::MAX)
}

/// The budget, or with the "random-thresholds" option, a random part of it.
fn randomized_budget(jit: &JitState, budget: i32) -> i32 {
    if !jit.options.random_thresholds {
        return budget;
    }
    let budget = u32::try_from(budget.max(1)).expect("the budget is positive");
    i32::try_from(jit.stress_random.between(1, budget)).expect("the budget fits")
}

/// The budget of an executable whose feedback the interpreter collects: `threshold` invocations.
pub fn initial_tier_up_budget(jit: &JitState) -> i32 {
    if !jit.options.collects_feedback() {
        return i32::MAX;
    }
    randomized_budget(jit, threshold_budget(&jit.options))
}

/// The interpreter tier and the tier-up budget a new executable starts with. While the JIT is on, new executables warm
/// up before the interpreter collects feedback for them, unless there is no warmup.
pub fn initial_tier(jit: &JitState) -> (InterpreterTier, i32) {
    if jit.options.collects_feedback() && jit.options.warmup == 0 {
        (InterpreterTier::Profiling, initial_tier_up_budget(jit))
    } else if jit.options.collects_feedback() {
        (InterpreterTier::WarmingUp, warmup_budget(jit))
    } else {
        (InterpreterTier::Plain, initial_tier_up_budget(jit))
    }
}

/// The budget of an executable that warms up (see `InterpreterTier::WarmingUp`).
fn warmup_budget(jit: &JitState) -> i32 {
    let budget = i64::from(jit.options.warmup) * i64::from(tier_up_costs::FUNCTION_ENTRY);
    randomized_budget(jit, i32::try_from(budget.max(1)).unwrap_or(i32::MAX))
}

/// How much budget an executable gets once it has code while frames of it may still run in the interpreter, which
/// keep counting so that their loops can continue in the code at an on-stack replacement entry.
fn compile_wait_budget(options: &Options) -> i32 {
    (threshold_budget(options) / 8).max(tier_up_costs::FUNCTION_ENTRY)
}

/// Has the interpreter collect feedback for `executable`, of `function` if it has one, which warmed up until now. Its
/// tier-up threshold counts from here.
pub(super) fn start_profiling(vm: &Vm, executable: &Executable, function: Option<Gc<EcmascriptFunctionObject>>) {
    executable.set_interpreter_tier(InterpreterTier::Profiling);
    executable.head.tier_up_budget.set(initial_tier_up_budget(&vm.jit));
    if let Some(function) = function {
        super::hints::note_warmed_up(vm, executable, function);
    }
}

/// The budget of an executable whose code was discarded, or not installed. It compiles again sooner than it first did:
/// it collected feedback for longer, and its exit sites keep the new code from speculating where the old code exited.
pub fn recompile_budget(jit: &JitState) -> i32 {
    if !jit.options.collects_feedback() {
        return i32::MAX;
    }
    randomized_budget(jit, compile_wait_budget(&jit.options))
}

/// How much budget an executable gets while it waits for its compile job: one function entry, so that the next call
/// or the next few loop iterations install the code if the job has finished, and run it.
pub(super) const QUEUED_BUDGET: i32 = tier_up_costs::FUNCTION_ENTRY;

/// Charges the tier-up budget of `executable`, which the interpreter is about to run from its entry for a call from
/// compiled code, for the extra invocations the "callee-boost" option counts such a call as. Code that is hot enough
/// to be compiled calls the function, so the function is likely to be hot as well.
pub fn charge_call_from_compiled_code(vm: &Vm, executable: &Executable) {
    let boost = vm.jit.options.callee_boost;
    if boost <= 1
        || !matches!(
            executable.jit_compile_state(),
            CompileState::None | CompileState::Discarding
        )
    {
        return;
    }
    let extra = i32::try_from(boost - 1)
        .unwrap_or(i32::MAX)
        .saturating_mul(tier_up_costs::FUNCTION_ENTRY);
    let budget = &executable.head.tier_up_budget;
    budget.set(budget.get().saturating_sub(extra));
}

/// What the running frame's executable is compiled for.
#[derive(Clone, Copy)]
pub(super) enum CompileTarget {
    /// The executable of a function, whose frames run it.
    Function(Gc<EcmascriptFunctionObject>),
    /// The top-level code of a script or of a module, which runs once, in the running frame.
    TopLevel,
    /// A builtin written in JavaScript. Like top-level code it has no ECMAScript function object, but it can run again.
    Builtin,
}

impl CompileTarget {
    pub(super) fn function(self) -> Option<Gc<EcmascriptFunctionObject>> {
        match self {
            CompileTarget::Function(function) => Some(function),
            CompileTarget::TopLevel | CompileTarget::Builtin => None,
        }
    }
}

/// Executables with more bytecode than this are never compiled. The compile of one takes time and memory in proportion
/// to its size or worse (YouTube's top-level script code, 8.8 MiB of bytecode, took minutes and over 1 GiB), and code
/// that large rarely runs hot as a whole. Compiled C code is the exception: hot functions of Emscripten output can have
/// over 200 KiB of bytecode (Octane zlib has one with 209 KiB).
const MAX_COMPILED_BYTECODE_SIZE: usize = 256 * 1024;

/// What to compile the running frame's executable for, if it should be compiled at all.
fn code_to_compile(vm: &Vm) -> Option<CompileTarget> {
    if vm.current_executable().bytecode().len() > MAX_COMPILED_BYTECODE_SIZE {
        return None;
    }
    let frame = vm.running_execution_context_ref();
    let Some(function) = frame.function.get() else {
        // NB: The top-level code of a script or of a module runs once, but its loops can run long. Other code without
        //     a function, like that of eval, is not compiled.
        let top_level_executable = match frame.script_or_module() {
            ScriptOrModule::Script(script) => script.cached_executable(),
            ScriptOrModule::Module(module) => module.downcast_ref::<SourceTextModule>()?.cached_executable(),
            _ => None,
        };
        return (top_level_executable? == vm.current_executable()).then_some(CompileTarget::TopLevel);
    };
    // NB: A caller can inline a builtin, but calls from the interpreter or without a known target still run
    //     its bytecode. Compile it under the same conditions as an inline call, in the builtin's own realm.
    if let Some(builtin) = function.downcast::<NativeJavaScriptBackedFunction>() {
        return (builtin.kind() == FunctionKind::Normal && !builtin.function_environment_needed())
            .then_some(CompileTarget::Builtin);
    }
    // NB: The body of a module with top-level await runs once, as an async function. Generators, async functions and
    //     async generators resume in their code at the entries of their continuations.
    let function = as_ecmascript_function_object(function)?;
    (!function.shared_data().is_module_wrapper()).then_some(CompileTarget::Function(function))
}

/// Whether the running frame runs a builtin written in JavaScript.
fn runs_builtin(vm: &Vm) -> bool {
    vm.running_execution_context_ref()
        .function
        .get()
        .is_some_and(|function| function.is::<NativeJavaScriptBackedFunction>())
}

/// Makes the executable's frames run in the interpreter for good.
pub fn refuse_jit_compile(vm: &Vm, executable: &Executable, reason: RefusalReason) {
    if executable.jit_compile_state() != CompileState::Refused {
        vm.jit.count_coverage("refuse");
        super::hints::note_refused(vm, executable, reason);
    }
    vm.jit.abandon_compile_job_of(executable);
    executable.set_jit_compile_state(CompileState::Refused);
    executable.head.tier_up_budget.set(i32::MAX);
    if !vm.jit.options.dump_feedback {
        executable.set_interpreter_tier(InterpreterTier::Unprofiled);
    }
}

/// Drops the JIT code of the top-level code of a script or of a module whose frame returned, or its compile job, and
/// never compiles it again: the code never runs again, but its executable lives as long as the functions it created.
pub fn finish_top_level_code(vm: &Vm, executable: &Executable) {
    match executable.jit_compile_state() {
        CompileState::None | CompileState::Refused => {
            // NB: Code that was never compiled has nothing to drop, and keeps its tier: refuse_jit_compile() would
            //     give it feedback arrays that nothing ever fills.
            executable.set_jit_compile_state(CompileState::Refused);
            executable.head.tier_up_budget.set(i32::MAX);
            return;
        }
        CompileState::Queued => {
            vm.jit.abandon_compile_job_of(executable);
            executable.set_jit_compile_state(CompileState::None);
        }
        CompileState::Installed => executable.discard_jit_code(vm),
        // NB: No tier-up check of this executable would detach its code later.
        CompileState::Discarding => {
            executable.detach_discarded_jit_code_if_unused(vm);
        }
    }
    if executable.jit_compile_state() == CompileState::Discarding {
        executable.refuse_jit_compile_once_detached();
    } else {
        refuse_jit_compile(vm, executable, RefusalReason::TopLevelCodeFinished);
    }
}

/// Called by the interpreter once the running frame's executable has used up its tier-up budget. `pc` is the entry pc
/// for function entries and the pc of the loop back edge instruction for loops.
#[inline]
pub fn on_budget_exhausted(vm: &Vm, pc: u32, is_loop: bool) {
    if vm.jit.take_stress_invalidation() {
        super::dependencies::invalidate_random_dependency(vm);
    }
    let executable = vm.current_executable();
    let options = &vm.jit.options;

    // NB: An executable whose compile job is queued checks at every call whether the job finished, so it does nothing
    //     else here.
    if executable.jit_compile_state() == CompileState::Queued {
        install_finished_compiles(vm);
        match executable.jit_compile_state() {
            CompileState::Queued => executable.head.tier_up_budget.set(QUEUED_BUDGET),
            CompileState::Installed => executable.head.tier_up_budget.set(compile_wait_budget(options)),
            _ => {}
        }
        return;
    }

    // NB: Frames with installed code may check successive back edges to find an OSR entry. Folding all their value
    //     feedback at each check is unnecessary: a new compile's snapshot folds it before using it.
    if executable.jit_compile_state() == CompileState::Installed && !options.dump_feedback {
        install_finished_compiles(vm);
        renew_budget_beside_installed_code(vm, &executable);
        return;
    }

    tier_up(vm, executable, pc, is_loop);
}

/// Gives an executable another budget for its frames that run in the interpreter, if it still has installed code. They
/// check for the code that replaces it as often as those of an executable that waits for its first code.
fn renew_budget_beside_installed_code(vm: &Vm, executable: &Executable) {
    if executable.jit_compile_state() != CompileState::Installed {
        return;
    }
    let budget = match vm.jit.has_compile_job_of(executable) {
        true => QUEUED_BUDGET,
        false => compile_wait_budget(&vm.jit.options),
    };
    executable.head.tier_up_budget.set(budget);
}

/// Moves an executable that has no installed code and waits for none to its next tier, or gives it another budget.
// OPTIMIZATION: This is kept out of on_budget_exhausted(), whose checks for finished compiles run at every call of an
//               executable that waits for its code.
#[inline(never)]
fn tier_up(vm: &Vm, executable: Gc<Executable>, pc: u32, is_loop: bool) {
    let options = &vm.jit.options;

    // A warm executable starts collecting feedback, and the tier-up threshold counts from here, unless the JIT would
    // never compile it.
    if executable.interpreter_tier() == InterpreterTier::WarmingUp {
        if options.enabled && code_to_compile(vm).is_none() {
            if runs_builtin(vm) {
                // NB: Keep collecting feedback for builtins that cannot compile on their own.
                executable.set_jit_compile_state(CompileState::Refused);
                executable.head.tier_up_budget.set(i32::MAX);
                executable.set_interpreter_tier(InterpreterTier::Profiling);
                return;
            }
            refuse_jit_compile(vm, &executable, RefusalReason::NeverCompiled);
            return;
        }
        let function = vm
            .running_execution_context_ref()
            .function
            .get()
            .and_then(as_ecmascript_function_object);
        start_profiling(vm, &executable, function);
        return;
    }

    if let Some(feedback) = executable.feedback() {
        feedback.update_value_feedback();
    }
    if super::hints::keep_profiling(vm, &executable) {
        return;
    }
    if options.dump_feedback && !executable.has_dumped_feedback() {
        executable.set_has_dumped_feedback();
        if let Some(description) = super::feedback_dump::describe_feedback(&executable) {
            ak::warnln!("{description}");
        }
    }

    if !options.enabled {
        super::hints::replace_profiling_budget(&executable, initial_tier_up_budget(&vm.jit));
        return;
    }

    install_finished_compiles(vm);
    match executable.jit_compile_state() {
        CompileState::None => {}
        // NB: The code that a job replaces was detached just now, by a garbage collection while finished compiles were
        //     installed.
        CompileState::Queued => return,
        CompileState::Discarding => {
            // NB: Once no frame may still run the discarded code, the executable is compiled again.
            if !executable.detach_discarded_jit_code_if_unused(vm) {
                executable.head.tier_up_budget.set(recompile_budget(&vm.jit));
                return;
            }
            if executable.jit_compile_state() != CompileState::None {
                return;
            }
        }
        CompileState::Installed => {
            // NB: Frames of the executable that still run in the interpreter, because they exited from its code or
            //     were already running when the code was installed, keep counting so that their loops can continue
            //     in the code at an on-stack replacement entry.
            renew_budget_beside_installed_code(vm, &executable);
            return;
        }
        CompileState::Refused => {
            executable.head.tier_up_budget.set(i32::MAX);
            return;
        }
    }
    // NB: A debugger may keep code from being compiled for a while, which says nothing about the code: it compiles at a
    //     later check, once the debugger no longer does.
    if super::debugging::must_interpret(vm, &executable) {
        super::hints::replace_profiling_budget(&executable, initial_tier_up_budget(&vm.jit));
        return;
    }
    let Some(code) = code_to_compile(vm) else {
        refuse_jit_compile(vm, &executable, RefusalReason::NeverCompiled);
        return;
    };
    if let Some(function) = code.function() {
        function.shared_data().note_jit_compile(vm);
    }
    compile(vm, executable, code, is_loop.then_some(pc), options.sync);
    if executable.jit_compile_state() == CompileState::Queued {
        executable.head.tier_up_budget.set(QUEUED_BUDGET);
    }
}

/// `asm_helper_tier_up_check`: the interpreter calls this when the running frame's executable has used up its tier-up
/// budget, with the pc shifted left by one and the low bit set for a loop back edge (rather than a function entry). At
/// a loop back edge, the running frame may continue in JIT code. Returns 0 to continue interpreting, 1 to continue
/// interpreting the running execution context at its program counter after JIT code ran,
/// and -1 to leave the interpreter.
#[inline]
pub fn tier_up_check(vm: &Vm, encoded_pc: u64) -> i64 {
    if vm.did_reach_jit_native_stack_limit() {
        let executable = vm.current_executable();
        if executable.jit_compile_state() == CompileState::None {
            super::hints::replace_profiling_budget(&executable, tier_up_costs::FUNCTION_ENTRY);
        } else {
            executable.head.tier_up_budget.set(tier_up_costs::FUNCTION_ENTRY);
        }
        return 0;
    }
    let pc = (encoded_pc >> 1) as u32;
    let is_loop = encoded_pc & 1 != 0;
    on_budget_exhausted(vm, pc, is_loop);
    if !is_loop {
        return 0;
    }
    let frame = vm.running_execution_context().expect("a frame is running");
    let Some(result) = super::entry_exit::enter_jit_code_at_loop(vm, frame, pc) else {
        return 0;
    };
    super::entry_exit::control_after_entry(vm, result)
}

/// Whether the code of a finished compile goes into executable memory. Code whose dependencies stopped holding since
/// the snapshot was taken is not installed; the executable may be compiled again with what it learned.
fn should_install(vm: &Vm, result: &CompileResult, snapshot_executables: &[SnapshotExecutable]) -> bool {
    result.as_ref().is_ok_and(|compiled| {
        compiled
            .artifact()
            .dependencies()
            .all(|dependency| super::dependencies::holds(vm, &dependency))
            && compiled.is_debuggable == vm.debugging_enabled()
    }) && !snapshot_executables
        .iter()
        .any(|snapshot| snapshot.executable.has_debugger_breakpoints())
}

fn install(
    vm: &Vm,
    executable: Gc<Executable>,
    compiled: Compiled,
    memory: ExecutableMemory,
    snapshot: SnapshotExecutables,
    sample_slots: SampleSlots,
    defer_gc: &DeferGc<'_>,
) {
    let artifact = compiled.artifact();
    let embedded_cells: Vec<Gc<CellHeader>> = artifact
        .embedded_cells()
        .map(|cell| {
            // SAFETY: The snapshot kept every cell it captured alive, and the code embeds only those.
            unsafe {
                Gc::from_non_null(NonNull::new(cell.address() as *mut CellHeader).expect("embedded cells are not null"))
            }
        })
        .collect();
    let id = vm.jit.next_code_id();
    let mut code = JitCode::new(
        memory,
        DataMemory::allocate(vm.jit.data_allocator(), &compiled.words[..compiled.layout.kept_len()]),
        compiled.layout,
        embedded_cells,
        snapshot,
        defer_gc,
    );
    code.set_sample_slots(sample_slots, defer_gc);
    code.set_id(id);
    code.set_frame_offsets(compiled.site_index_frame_offset, compiled.register_dump_frame_offset);
    if compiled.is_debuggable {
        code.set_debuggable(compiled.debug_site_index_frame_offset);
    }
    let dependencies = artifact.dependencies().collect::<Vec<_>>();
    vm.jit.dependents.register(vm, executable, id, &dependencies);
    // NB: A callee's tier-up check may install the code while its caller still runs in the interpreter, possibly
    //     past the loop the code has an on-stack replacement entry at.
    vm.for_each_live_execution_context(|frame| {
        if !frame.runs_jit_code.get() && frame.executable.get().is_some() && executable_of(frame) == executable {
            code.note_interpreted_frame(vm, frame, FRUITLESS_LOOP_CHECKS_AFTER_INSTALL);
        }
        ControlFlow::Continue(())
    });
    // NB: Code may be installed while frames of the executable loop in the interpreter, because the compile was
    //     queued (from the tier-up check of another executable, like a callee's), or because they exited from the
    //     code before. Those frames keep counting, so that they continue in the code at its on-stack replacement
    //     entry rather than run in the interpreter until they return.
    executable.install_jit_code(vm, code, compile_wait_budget(&vm.jit.options), defer_gc);
    super::hints::note_installed(vm, &executable);
}

type SnapshotExecutables = Vec<SnapshotExecutable>;

/// Finishes a compile whose code, if it should be installed, is in `memory`.
fn finish_compile(
    vm: &Vm,
    executable: Gc<Executable>,
    result: CompileResult,
    memory: Option<ExecutableMemory>,
    snapshot_executables: SnapshotExecutables,
    sample_slots: SampleSlots,
    defer_gc: &DeferGc<'_>,
) {
    // The code that the new code replaces, if any, goes away first (see `compile_replacement()`).
    if executable.jit_compile_state() == CompileState::Installed {
        executable.discard_jit_code(vm);
    } else if executable.jit_compile_state() == CompileState::Discarding {
        executable.detach_discarded_jit_code_if_unused(vm);
    }
    match executable.jit_compile_state() {
        CompileState::Queued => {}
        CompileState::None => executable.set_jit_compile_state(CompileState::Queued),
        // NB: While frames still run the old code, there is no place for the new one, and a later tier-up check
        //     compiles the executable again. Code that was discarded too often is not replaced.
        CompileState::Discarding | CompileState::Refused => return,
        CompileState::Installed => unreachable!("the old code was discarded"),
    }
    let options = &vm.jit.options;
    let compiled = match result {
        Ok(compiled) => compiled,
        Err(failure) => {
            if options.coverage.is_some() {
                let reason = format!("{failure:?}");
                let reason = reason.split([' ', '{', '(']).next().unwrap_or_default();
                vm.jit.count_coverage(format_args!("compile-failure.{reason}"));
            }
            if options.dump_ir || options.dump_passes || options.dump_asm {
                ak::warnln!(
                    "LIBJS_JIT: Not compiling {}: {failure:?}",
                    super::describe_executable(&executable)
                );
            }
            // NB: A compile that runs out of room may not with what another run inlines and speculates on.
            let reason = match failure {
                CompileFailure::InvalidBytecode { .. }
                | CompileFailure::UnsupportedInstruction { .. }
                | CompileFailure::MissingRuntimeHelper { .. } => RefusalReason::Unsupported,
                CompileFailure::CodeGeneration | CompileFailure::TooLarge => RefusalReason::CompileTooLarge,
            };
            refuse_jit_compile(vm, &executable, reason);
            return;
        }
    };
    vm.jit.count_coverage("compile");
    for key in compiled.coverage() {
        vm.jit.count_coverage(key);
    }
    if let Some(dump) = compiled.dump() {
        ak::warnln!("JIT code for {}:\n{dump}", super::describe_executable(&executable));
    }
    if let Some(memory) = memory {
        install(
            vm,
            executable,
            compiled,
            memory,
            snapshot_executables,
            sample_slots,
            defer_gc,
        );
    }
    if executable.jit_compile_state() != CompileState::Installed {
        executable.set_jit_compile_state(CompileState::None);
        super::hints::replace_profiling_budget(&executable, recompile_budget(&vm.jit));
    }
}

/// Compiles `executable` for `target` in the running frame,
/// right away if `sync`, otherwise on a compile thread, whose code a later tier-up check installs.
fn compile(vm: &Vm, executable: Gc<Executable>, target: CompileTarget, osr_pc: Option<u32>, sync: bool) {
    super::hints::note_compile_started(&executable);
    match executable.jit_compile_state() {
        CompileState::None => executable.set_jit_compile_state(CompileState::Queued),
        // NB: The code stays in use until the new code replaces it (see `compile_replacement()`).
        CompileState::Installed => {}
        state => unreachable!("nothing is compiled in state {state:?}"),
    }

    // NB: Nothing may collect the cells the snapshot captured before something keeps them alive, or detach installed
    //     code before the job that replaces it is registered.
    let defer_gc = DeferGc::new(vm);

    // NB: Asking the realm watches its intrinsics anew with new sets where the old ones fired, which allocates, so it
    //     happens before the snapshot captures which valid sets the realm holds.
    let realm = match target.function() {
        Some(function) => function.realm().expect("an ECMAScript function has a realm"),
        None => vm.current_realm().expect("a builtin or top-level frame has a realm"),
    };
    realm_watchpoints::array_iterators_have_no_return(vm, realm);
    realm_watchpoints::array_iterators_have_builtin_next(vm, realm);
    realm_watchpoints::arrays_have_builtin_iterator_method(vm, realm);

    let CapturedSnapshot {
        snapshot,
        cells,
        snapshot_executables,
        sample_slots,
    } = capture_snapshot(vm, executable, target, realm, osr_pc, &defer_gc);
    if sync {
        // NB: Nothing collects garbage while compiling on this thread, so the snapshot's cells stay alive.
        let result = super::compile_queue::compile(&snapshot);
        super::compile_queue::give_back_snapshot(snapshot);
        let memory = should_install(vm, &result, &snapshot_executables).then(|| {
            let code = &result.as_ref().expect("the compile succeeded").code;
            let name = super::describe_executable(&executable);
            ExecutableMemory::allocate(
                vm.jit.code_allocator(),
                &[&code[..]],
                &[name.as_str()],
                vm.jit.options.perf_map,
            )
            .pop()
            .expect("one code was allocated")
        });
        finish_compile(
            vm,
            executable,
            result,
            memory,
            snapshot_executables.into_inner(),
            sample_slots.into_inner(),
            &defer_gc,
        );
        drop(defer_gc);
        return;
    }

    let job_id = vm.jit.add_job(
        CompileJob {
            executable,
            cells: cells.into_inner(),
            snapshot_executables: snapshot_executables.into_inner(),
            sample_slots: sample_slots.into_inner(),
        },
        &defer_gc,
    );
    drop(defer_gc);
    vm.jit.compile_queue().submit(job_id, snapshot);
}

/// Compiles `executable` again while its installed code stays in use, until the new code replaces it. `frame` runs it
/// in the interpreter, at the loop back edge `osr_pc`. Returns whether it does, which it only does for functions.
pub(super) fn compile_replacement(vm: &Vm, executable: Gc<Executable>, frame: &ExecutionContext, osr_pc: u32) -> bool {
    assert_eq!(executable.jit_compile_state(), CompileState::Installed);
    let Some(function) = frame.function.get().and_then(as_ecmascript_function_object) else {
        return false;
    };
    if let Some(feedback) = executable.feedback() {
        feedback.update_value_feedback();
    }
    function.shared_data().note_jit_compile(vm);
    compile(
        vm,
        executable,
        CompileTarget::Function(function),
        Some(osr_pc),
        vm.jit.options.sync,
    );
    // NB: The frame checks at its next back edges whether it can continue in the new code.
    if matches!(
        executable.jit_compile_state(),
        CompileState::Installed | CompileState::Queued
    ) {
        executable.head.tier_up_budget.set(QUEUED_BUDGET);
    }
    true
}

/// Whether the JIT compiles functions in this VM.
pub fn compiles(vm: &Vm) -> bool {
    vm.jit.options.enabled && !vm.must_interpret_for_debugger()
}

/// Compiles the executable of `function` right away, from the feedback it has, unless it has code, is being compiled or
/// is never compiled. Returns whether it has code afterwards. For tests (see `jit::testing`).
pub fn compile_now(vm: &Vm, function: Gc<EcmascriptFunctionObject>) -> bool {
    if !compiles(vm) {
        return false;
    }
    if vm.did_reach_jit_native_stack_limit() {
        return function
            .bytecode_executable()
            .is_some_and(|executable| executable.jit_compile_state() == CompileState::Installed);
    }
    let Ok(executable) = function.compiled_executable(vm) else {
        return false;
    };
    // NB: The executable may wait for the job that replaces its discarded code once that code is detached.
    if executable.jit_compile_state() == CompileState::Discarding {
        executable.detach_discarded_jit_code_if_unused(vm);
    }
    wait_for_compile_job(vm, &executable);
    if executable.jit_compile_state() == CompileState::None && !executable.has_debugger_breakpoints() {
        executable.ensure_feedback().update_value_feedback();
        function.shared_data().note_jit_compile(vm);
        compile(vm, executable, CompileTarget::Function(function), None, true);
    }
    executable.jit_compile_state() == CompileState::Installed
}

/// Installs the code of the compile jobs that finished since the last call.
#[inline]
pub fn install_finished_compiles(vm: &Vm) {
    let Some(queue) = vm.jit.started_compile_queue() else {
        return;
    };
    // OPTIMIZATION: Functions that wait for their code poll at every call, and most polls find no finished jobs.
    // NB: The "stress-install" option counts empty polls too.
    if queue.may_have_finished() || vm.jit.options.stress_install {
        take_and_install_finished_compiles(vm, queue);
    }
}

#[inline(never)]
fn take_and_install_finished_compiles(vm: &Vm, queue: &CompileQueue) {
    let results = vm.jit.compile_results_to_install(queue.take_finished());
    if !results.is_empty() {
        install_compile_results(vm, results, &DeferGc::new(vm));
    }
}

/// Waits for the compile job of `executable` to finish and installs its code, and that of every other job that
/// finished meanwhile.
pub(crate) fn wait_for_compile_job(vm: &Vm, executable: &Executable) {
    let Some(queue) = vm.jit.started_compile_queue() else {
        return;
    };
    // NB: The job may have finished already, and be held back by the "stress-install" option.
    install_compile_results(vm, vm.jit.take_held_compile_results(), &DeferGc::new(vm));
    while executable.jit_compile_state() == CompileState::Queued {
        install_compile_results(vm, queue.wait_for_finished(), &DeferGc::new(vm));
    }
}

/// Waits for every compile job to finish and installs its code.
pub fn wait_for_compile_jobs(vm: &Vm) {
    let Some(queue) = vm.jit.started_compile_queue() else {
        return;
    };
    install_compile_results(vm, vm.jit.take_held_compile_results(), &DeferGc::new(vm));
    while vm.jit.has_compile_jobs() {
        install_compile_results(vm, queue.wait_for_finished(), &DeferGc::new(vm));
    }
}

/// Installs the code of finished compile jobs.
fn install_compile_results(vm: &Vm, results: Vec<(u64, CompileResult)>, defer_gc: &DeferGc<'_>) {
    let finished: Vec<(CompileJob, CompileResult)> = results
        .into_iter()
        // NB: Jobs abandoned meanwhile have no entry anymore.
        .filter_map(|(id, result)| Some((vm.jit.take_job(id, defer_gc)?.into_inner(), result)))
        .collect();
    if finished.is_empty() {
        return;
    }

    // NB: Code goes into executable memory for all compiles at once, which changes page protections less often. The
    //     verdicts are taken once, so that each compile that gets memory is one the memory was allocated for.
    let verdicts: Vec<bool> = finished
        .iter()
        .map(|(job, result)| should_install(vm, result, &job.snapshot_executables))
        .collect();
    let installed = || {
        finished
            .iter()
            .zip(&verdicts)
            .filter(|(_, install)| **install)
            .map(|(compile, _)| compile)
    };
    let codes: Vec<&[u8]> = installed()
        .map(|(_, result)| &result.as_ref().expect("the compile succeeded").code[..])
        .collect();
    let names: Vec<String> = if vm.jit.options.perf_map {
        installed()
            .map(|(job, _)| super::describe_executable(&job.executable))
            .collect()
    } else {
        Vec::new()
    };
    let name_views: Vec<&str> = if vm.jit.options.perf_map {
        names.iter().map(String::as_str).collect()
    } else {
        vec![""; codes.len()]
    };
    let mut memories =
        ExecutableMemory::allocate(vm.jit.code_allocator(), &codes, &name_views, vm.jit.options.perf_map).into_iter();

    for ((job, result), install) in finished.into_iter().zip(verdicts) {
        let memory = install.then(|| memories.next().expect("there is memory for each installed code"));
        finish_compile(
            vm,
            job.executable,
            result,
            memory,
            job.snapshot_executables,
            job.sample_slots,
            defer_gc,
        );
    }
}
