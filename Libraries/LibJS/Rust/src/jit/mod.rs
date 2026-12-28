/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The runtime side of the optimizing JIT: its options, the interpreter tiers executables move through as they get
//! warm, the tier-up policy, and the glue between the runtime and the `libjs_jit` compiler: snapshots of executables
//! for compile jobs, the compile threads, installing the code, and entering and leaving it.

pub mod allocation;
pub mod big_int_operations;
pub mod calls;
pub mod code;
pub mod compile_queue;
pub mod data_memory;
pub mod dependencies;
pub mod dispatch_tables;
pub mod entry_exit;
pub mod entry_table;
pub mod executable_memory;
pub mod feedback_dump;
pub mod helper_calls;
pub mod hints;
pub mod intrinsics;
pub mod runtime_info;
pub mod snapshot;
pub mod testing;
pub mod tier_up;
pub mod translate;

pub use crate::jit_options as options;

use core::cell::{Cell, OnceCell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use std::collections::BTreeMap;
use std::rc::Rc;

use ak::Column;
use libgc_api::Trace;
use libjs_jit::CompileFailure;
use libjs_jit::asm::MacroAssembler;
use libjs_jit::codegen;
use libjs_jit::snapshot::{RuntimeInfo, Snapshot};

use crate::bytecode::executable::Executable;
use crate::fast_hash::HashMap;
use crate::gc::defer_gc::{DeferGc, Deferred};
use crate::gc::gc_ref_cell::ref_cell_for_trace;
use crate::gc::visitor::Visitor;
use crate::interpreter::dispatch_tables::DispatchTable;
use crate::interpreter::vm::Vm;
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::execution_context::ExecutionContext;
use code::DetachedJitCode;
use code::EntryTrampoline;
use code::SnapshotExecutable;
use compile_queue::{CompileQueue, CompileResult};
use data_memory::DataAllocator;
use executable_memory::{CodeAllocator, ExecutableMemory};
use options::Options;

/// Whether this build has the JIT (see `disabled.rs` for builds without it).
pub const BUILT: bool = true;

/// The frame a pointer the runtime got from JIT code or the VM names.
fn frame_of<'a>(frame: NonNull<ExecutionContext>) -> &'a ExecutionContext {
    // SAFETY: Callers pass frames that are live on the interpreter stack, which stay live while the reference is used.
    unsafe { frame.as_ref() }
}

/// A field offset as JIT code takes it.
fn offset(offset: usize) -> u32 {
    u32::try_from(offset).expect("field offsets fit in u32")
}

/// The executable a frame runs.
fn executable_of(frame: &ExecutionContext) -> Gc<Executable> {
    Executable::from_head(frame.executable.get().expect("the frame runs an executable"))
}

/// Visits the frames above `frame` on the running frame's chain of callers, innermost first. Returns `None` if
/// the walk reaches the end of the chain without finding `frame`. The visitor must leave the chain intact.
fn visit_frames_above(
    vm: &Vm,
    frame: NonNull<ExecutionContext>,
    mut visit: impl FnMut(NonNull<ExecutionContext>),
) -> Option<()> {
    let mut running = NonNull::new(vm.head.running_execution_context.get());
    while let Some(current) = running {
        if current == frame {
            return Some(());
        }
        visit(current);
        running = NonNull::new(frame_of(current).caller_frame.get());
    }
    None
}

/// What calls of an executable without JIT code enter through its slot in the JIT entry table.
pub fn not_compiled_call_entry() -> code::JitEntry {
    entry_exit::libjs_jit_not_compiled_call_entry
}

/// Which interpreter handlers an executable's frames run with. Each tier's value is the index of its dispatch table
/// in the VM's dispatch tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum InterpreterTier {
    /// The plain handlers, which neither collect feedback nor count the tier-up budget. Everything runs on them while
    /// the JIT is off.
    Plain = 0,
    /// The plain handlers, except that function entry, loop back edges, calls and returns use the profiling handlers,
    /// which count the tier-up budget, enter JIT code and switch to the dispatch table of the frame they continue in.
    /// New executables warm up here while the JIT is on, so code that only runs a few times never pays for profiling.
    WarmingUp,
    /// The plain handlers, except that calls and returns use the profiling handlers, for executables the JIT never
    /// compiles: their frames neither collect feedback nor count the tier-up budget, but still enter the JIT code of
    /// the functions they call.
    Unprofiled,
    /// The profiling handlers, which collect feedback for the JIT.
    Profiling,
}

impl InterpreterTier {
    pub const ALL: [InterpreterTier; 4] = [Self::Plain, Self::WarmingUp, Self::Unprofiled, Self::Profiling];
}

/// A compile job running on a compile thread. The VM keeps the executable and every cell its snapshot refers to
/// alive until the job's code is installed or the job is abandoned.
#[derive(Trace)]
pub struct CompileJob {
    pub executable: Gc<Executable>,
    pub cells: Vec<Gc<CellHeader>>,
    pub snapshot_executables: Vec<SnapshotExecutable>,
    #[gc(untraced = "the cells keep the samples alive and in place until the code is installed")]
    pub sample_slots: allocation::SampleSlots,
}

/// With the "stress-install" option, finished compile jobs wait for at most this many tier-up checks.
const MAX_STRESS_INSTALL_DELAY: u32 = 16;

/// The pseudo-random numbers the stress options make their choices with: SplitMix64, seeded from the "seed" option.
pub(crate) struct StressRandom {
    state: Cell<u64>,
}

impl StressRandom {
    fn new(seed: u64) -> Self {
        Self { state: Cell::new(seed) }
    }

    pub(crate) fn next_u64(&self) -> u64 {
        let state = self.state.get().wrapping_add(0x9e37_79b9_7f4a_7c15);
        self.state.set(state);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A number from `low` to `high`, both included.
    pub(crate) fn between(&self, low: u32, high: u32) -> u32 {
        debug_assert!(low <= high);
        let range = u64::from(high - low) + 1;
        low + (self.next_u64() % range) as u32
    }
}

/// The JIT's state on a VM.
pub struct JitState {
    pub options: Options,
    /// Where the stress options get their pseudo-random numbers.
    pub(crate) stress_random: StressRandom,
    /// With the "stress-exits" option, how many more checks JIT code runs before it exits. JIT code counts it down;
    /// `libjs_jit_exit()` sets it again after an exit it caused.
    stress_exit_countdown: Box<Cell<u32>>,
    /// With the "stress-install" option, the results of finished compile jobs that are not installed yet, with how
    /// many more tier-up checks they wait for.
    held_compile_results: RefCell<Vec<(u32, u64, CompileResult)>>,
    /// The code detached while drops were deferred (see `defer_code_drops_until_collection_is_over()`), which a
    /// post-GC task drops.
    codes_detached_in_collection: RefCell<DetachedJitCode>,
    /// Whether code that is detached now goes into `codes_detached_in_collection`.
    defers_code_drops: Cell<bool>,
    /// Whether the collection in progress patches the code once it is over (see
    /// `relocate_code_once_collection_is_over()`).
    relocates_code: Cell<bool>,
    /// With the "stress-invalidate" option, how many more tier-up checks happen before the next invalidation.
    stress_invalidation_countdown: Cell<u32>,
    /// With the "coverage" option, how often each coverage key was counted.
    coverage: RefCell<BTreeMap<String, u64>>,
    /// How often a runtime helper declined through `declined()` in helper_calls.rs (see `jit.helperDeclineCount()`).
    helper_declines: Cell<u64>,
    /// The dispatch table of executables that warm up, see `InterpreterTier::WarmingUp`. Only built while the
    /// interpreter collects feedback.
    pub(crate) warming_up_dispatch_table: Option<Box<DispatchTable>>,
    /// The dispatch table of executables the JIT never compiles, see `InterpreterTier::Unprofiled`. Only built while
    /// the interpreter collects feedback.
    pub(crate) unprofiled_dispatch_table: Option<Box<DispatchTable>>,
    /// Where calls of executables enter, and their JIT code (see `entry_table`). Only made while the JIT is on.
    pub(crate) entry_table: Option<entry_table::JitEntryTable>,
    /// The free lists call stubs pop function environments from (see `allocation::FunctionEnvironmentFreeLists`).
    pub(crate) function_environment_free_lists: allocation::FunctionEnvironmentFreeLists,
    /// The memory the VM's JIT code lives in.
    code_allocator: Rc<RefCell<CodeAllocator>>,
    /// The memory the tables of the VM's JIT code live in.
    data_allocator: Rc<RefCell<DataAllocator>>,
    /// The compile threads, started by the first asynchronous compile job.
    compile_queue: OnceCell<CompileQueue>,
    /// The compile jobs that run on the compile threads, by id.
    jobs: RefCell<HashMap<u64, CompileJob>>,
    next_job_id: Cell<u64>,
    /// The addresses of the runtime functions JIT code calls, looked up the first time a compile job needs them.
    runtime_function_addresses: OnceCell<runtime_info::RuntimeFunctionAddresses>,
    /// How native code enters JIT code, generated the first time it does.
    entry_trampoline: OnceCell<(ExecutableMemory, EntryTrampoline)>,
    /// The call stub JIT code shares (see `libjs_jit::codegen::generate_call_stub()`), generated the first time a
    /// compile job needs it, if there is one.
    call_stub: OnceCell<Option<ExecutableMemory>>,
    /// The construct stub JIT code shares (see `libjs_jit::codegen::generate_construct_stub()`).
    construct_stub: OnceCell<Option<ExecutableMemory>>,
    /// The stub JIT code dumps the registers with (see `libjs_jit::codegen::generate_register_dump_stub()`).
    register_dump_stub: OnceCell<Option<ExecutableMemory>>,
    /// The stub JIT code grows named property storage with (see `libjs_jit::codegen::generate_storage_growth_stub()`).
    storage_growth_stub: OnceCell<Option<ExecutableMemory>>,
    /// The installed code that depends on things staying as they are.
    pub(crate) dependents: dependencies::Dependents,
    /// The id the next installed code gets (see `JitCode::id()`).
    next_code_id: Cell<u64>,
    /// Whether an object with the `[[IsHTMLDDA]]` internal slot was ever made.
    pub(crate) htmldda_objects_exist: Cell<bool>,
    /// What the hints did, unless the "no-hints" option is given (see `hints`).
    pub(crate) hint_stats: hints::HintStats,
}

impl JitState {
    #[cfg_attr(
        ladybird_gc_lints,
        expect(gc_container_on_stack, reason = "the VM makes its JIT state before its heap")
    )]
    pub fn new(options: Options) -> Self {
        translate::RegisterDump::assert_layout();
        let warming_up_dispatch_table = options
            .collects_feedback()
            .then(dispatch_tables::warming_up_dispatch_table);
        let unprofiled_dispatch_table = options
            .collects_feedback()
            .then(dispatch_tables::unprofiled_dispatch_table);
        let entry_table = options
            .enabled
            .then(|| entry_table::JitEntryTable::new(not_compiled_call_entry()));
        let stress_random = StressRandom::new(options.seed);
        let stress_invalidation_countdown = Cell::new(options.stress_invalidate);
        let stress_exit_countdown = Box::new(Cell::new(0));
        if options.stress_exits != 0 {
            stress_exit_countdown.set(stress_random.between(1, options.stress_exits));
        }
        Self {
            options,
            stress_random,
            stress_exit_countdown,
            held_compile_results: RefCell::default(),
            codes_detached_in_collection: RefCell::default(),
            defers_code_drops: Cell::new(false),
            relocates_code: Cell::new(false),
            stress_invalidation_countdown,
            coverage: RefCell::default(),
            helper_declines: Cell::new(0),
            warming_up_dispatch_table,
            unprofiled_dispatch_table,
            entry_table,
            function_environment_free_lists: allocation::FunctionEnvironmentFreeLists::default(),
            code_allocator: Rc::default(),
            data_allocator: Rc::default(),
            compile_queue: OnceCell::new(),
            jobs: RefCell::default(),
            next_job_id: Cell::new(1),
            runtime_function_addresses: OnceCell::new(),
            entry_trampoline: OnceCell::new(),
            call_stub: OnceCell::new(),
            construct_stub: OnceCell::new(),
            register_dump_stub: OnceCell::new(),
            storage_growth_stub: OnceCell::new(),
            dependents: dependencies::Dependents::default(),
            next_code_id: Cell::new(1),
            htmldda_objects_exist: Cell::new(false),
            hint_stats: hints::HintStats::default(),
        }
    }

    /// Whether the interpreter collects feedback and counts down tier-up budgets.
    pub fn collects_feedback(&self) -> bool {
        self.options.collects_feedback()
    }

    pub(crate) fn htmldda_objects_exist(&self) -> bool {
        self.htmldda_objects_exist.get()
    }

    /// An id for code to be installed, which no other code of the VM has.
    pub(crate) fn next_code_id(&self) -> u64 {
        let id = self.next_code_id.get();
        self.next_code_id.set(id + 1);
        id
    }

    /// The address of the countdown JIT code exits at with the "stress-exits" option, or 0 without it.
    pub(crate) fn stress_exit_countdown_address(&self) -> u64 {
        if self.options.stress_exits == 0 {
            return 0;
        }
        self.stress_exit_countdown.as_ptr() as u64
    }

    /// Whether the exit JIT code is taking was caused by the "stress-exits" option. If so, starts the next
    /// countdown.
    pub(crate) fn take_stress_exit(&self) -> bool {
        if self.options.stress_exits == 0 || self.stress_exit_countdown.get() != 0 {
            return false;
        }
        self.stress_exit_countdown
            .set(self.stress_random.between(1, self.options.stress_exits));
        true
    }

    /// The results of finished compile jobs to install now, of those that just `finished` and those held back by the
    /// "stress-install" option, which holds each result back for a random number of calls.
    pub(crate) fn compile_results_to_install(&self, finished: Vec<(u64, CompileResult)>) -> Vec<(u64, CompileResult)> {
        if !self.options.stress_install {
            return finished;
        }
        let mut held = self.held_compile_results.borrow_mut();
        for (id, result) in finished {
            held.push((self.stress_random.between(0, MAX_STRESS_INSTALL_DELAY), id, result));
        }
        let mut install = Vec::new();
        let mut index = 0;
        while index < held.len() {
            if held[index].0 == 0 {
                let (_, id, result) = held.remove(index);
                install.push((id, result));
                continue;
            }
            held[index].0 -= 1;
            index += 1;
        }
        install
    }

    /// Whether the "stress-invalidate" option wants an invalidation at this tier-up check.
    pub(crate) fn take_stress_invalidation(&self) -> bool {
        if self.options.stress_invalidate == 0 {
            return false;
        }
        let countdown = self.stress_invalidation_countdown.get().saturating_sub(1);
        if countdown != 0 {
            self.stress_invalidation_countdown.set(countdown);
            return false;
        }
        self.stress_invalidation_countdown
            .set(self.stress_random.between(1, self.options.stress_invalidate));
        true
    }

    /// Where code that is detached from its executable now goes to be dropped once the collection in progress is
    /// over, while drops are deferred. Otherwise it is dropped right away.
    pub(crate) fn parking_for_detached_code(&self) -> Option<&RefCell<DetachedJitCode>> {
        self.defers_code_drops
            .get()
            .then_some(&self.codes_detached_in_collection)
    }

    /// Has the code of every executable patched where it holds cells that the collection in progress moves (see
    /// `JitCode::relocate()`), and the dependents keyed by where their cells are now (see `Dependents::rekey()`), once
    /// it is over and before any other post-GC task can run JS or invalidate dependents.
    pub(crate) fn relocate_code_once_collection_is_over(&self, vm: &Vm) {
        if self.relocates_code.replace(true) {
            return;
        }
        // SAFETY: The VM outlives its heap, whose collections run the task.
        unsafe {
            vm.heap()
                .enqueue_post_move_task(relocate_code, core::ptr::from_ref(vm).cast_mut().cast());
        }
    }

    /// Has the code detached until the returned guard goes away kept until the collection in progress is over, for
    /// the sweep callback of a collection that may still rewrite slots in the code.
    pub(crate) fn defer_code_drops_until_collection_is_over<'a>(&'a self, vm: &Vm) -> CodeDropDeferral<'a> {
        assert!(!self.defers_code_drops.replace(true));
        if self.codes_detached_in_collection.borrow().is_empty() {
            // SAFETY: The VM outlives its heap, whose collections run the task.
            unsafe {
                vm.heap().enqueue_post_gc_task(
                    drop_codes_detached_in_collection,
                    core::ptr::from_ref(vm).cast_mut().cast(),
                );
            }
        }
        CodeDropDeferral(self)
    }

    /// With the "coverage" option, counts `key`, which is only formatted then: what compiled code contained when it was
    /// installed (see `libjs_jit::coverage`), and what happened to it ("exit.BadShape", "discard", "osr-entry", ...).
    #[inline]
    pub(crate) fn count_coverage(&self, key: impl core::fmt::Display) {
        // OPTIMIZATION: Hot paths count, so the check that coverage is off is inlined into them.
        if self.options.coverage.is_none() {
            return;
        }
        self.count_coverage_key(&key.to_string());
    }

    /// Counts a decline of a runtime helper of a builtin, after which JIT code calls the builtin.
    #[cold]
    pub(crate) fn count_helper_decline(&self) {
        self.helper_declines.set(self.helper_declines.get() + 1);
    }

    /// How often a runtime helper of a builtin declined.
    pub(crate) fn helper_decline_count(&self) -> u64 {
        self.helper_declines.get()
    }

    #[cold]
    #[inline(never)]
    fn count_coverage_key(&self, key: &str) {
        *self.coverage.borrow_mut().entry(key.to_owned()).or_default() += 1;
    }

    /// With the "coverage" option, writes the coverage counts into a new file in the coverage directory and starts
    /// counting from zero. VMs do this when they go away; processes that never destroy theirs do it before exiting.
    pub fn flush_coverage(&self) {
        if let Some(directory) = &self.options.coverage
            && !self.coverage.borrow().is_empty()
        {
            self.write_coverage(directory);
            self.coverage.borrow_mut().clear();
        }
    }

    /// With the "hint-stats" option, prints what the JIT hints did in one line to stderr (see
    /// `hints::print_stats()`). VMs do this when they go away, and `js` does it after running a script, as it never
    /// destroys its VM. Other processes that keep their VM until they exit print only at evictions.
    pub fn print_hint_stats(&self) {
        if self.options.hint_stats {
            hints::print_stats(self, "exit");
        }
    }

    fn write_coverage(&self, directory: &str) {
        static WRITTEN: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        let number = WRITTEN.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        let mut json = String::from("{");
        for (index, (key, count)) in self.coverage.borrow().iter().enumerate() {
            if index != 0 {
                json.push_str(",\n");
            }
            json.push_str(&format!("\"{}\": {count}", key.replace(['\\', '"'], "_")));
        }
        json.push_str("}\n");
        let _ = std::fs::create_dir_all(directory);
        let path = format!("{directory}/coverage-{}-{number}.json", std::process::id());
        if let Err(error) = std::fs::write(&path, json) {
            ak::warnln!("LIBJS_JIT: Could not write {path}: {error}");
        }
    }

    /// The results of finished compile jobs the "stress-install" option holds back.
    pub(crate) fn take_held_compile_results(&self) -> Vec<(u64, CompileResult)> {
        self.held_compile_results
            .take()
            .into_iter()
            .map(|(_, id, result)| (id, result))
            .collect()
    }

    pub(crate) fn code_allocator(&self) -> &Rc<RefCell<CodeAllocator>> {
        &self.code_allocator
    }

    pub(crate) fn data_allocator(&self) -> &Rc<RefCell<DataAllocator>> {
        &self.data_allocator
    }

    pub(crate) fn compile_queue(&self) -> &CompileQueue {
        self.compile_queue
            .get_or_init(|| CompileQueue::start(self.options.compile_thread_count()))
    }

    /// The compile threads, if a compile job started them.
    pub(crate) fn started_compile_queue(&self) -> Option<&CompileQueue> {
        self.compile_queue.get()
    }

    pub(crate) fn add_job(&self, job: CompileJob, _defer_gc: &DeferGc<'_>) -> u64 {
        let id = self.next_job_id.get();
        self.next_job_id.set(id + 1);
        self.jobs.borrow_mut().insert(id, job);
        id
    }

    /// Whether compile jobs run on the compile threads.
    pub(crate) fn has_compile_jobs(&self) -> bool {
        !self.jobs.borrow().is_empty()
    }

    /// Whether a compile job for `executable` runs.
    pub(crate) fn has_compile_job_of(&self, executable: &Executable) -> bool {
        self.jobs
            .borrow()
            .values()
            .any(|job| core::ptr::eq(job.executable.as_ptr(), executable))
    }

    /// Forgets every compile job, whose results are dropped when they finish.
    pub(crate) fn abandon_compile_jobs(&self) {
        self.jobs.borrow_mut().clear();
    }

    /// Forgets the compile job of `executable`, whose result is dropped when it finishes.
    pub(crate) fn abandon_compile_job_of(&self, executable: &Executable) {
        self.jobs
            .borrow_mut()
            .retain(|_, job| !core::ptr::eq(job.executable.as_ptr(), executable));
    }

    pub(crate) fn take_job<'d>(&self, id: u64, defer_gc: &'d DeferGc<'_>) -> Option<Deferred<'d, CompileJob>> {
        self.jobs.borrow_mut().remove(&id).map(|job| defer_gc.cover(job))
    }

    /// The entry trampoline (see `libjs_jit::codegen::generate_entry_trampoline()`).
    pub(crate) fn entry_trampoline(&self) -> EntryTrampoline {
        self.entry_trampoline
            .get_or_init(|| {
                let code = libjs_jit::codegen::generate_entry_trampoline::<libjs_jit::asm::MacroAssembler>()
                    .expect("the entry trampoline can be generated");
                // NB: On Windows, the trampoline goes first in a chunk of its own, whose unwind info then describes
                //     its prologue: native code calls it, and keeps no frame pointer that a stack walk from the
                //     prologue could take for the trampoline's.
                #[cfg(windows)]
                let allocator = Rc::new(RefCell::new(CodeAllocator::default()));
                #[cfg(not(windows))]
                let allocator = Rc::clone(&self.code_allocator);
                let memory =
                    ExecutableMemory::allocate(&allocator, &[&code[..]], &["entry trampoline"], self.options.perf_map)
                        .pop()
                        .expect("one code was allocated");
                // SAFETY: The code is the entry trampoline, with its calling convention.
                let trampoline = unsafe { core::mem::transmute::<*const u8, EntryTrampoline>(memory.address()) };
                (memory, trampoline)
            })
            .1
    }

    /// The address of the call stub for code with this runtime info (whose call stub address is not set yet), or 0.
    pub(crate) fn call_stub(&self, runtime: &RuntimeInfo) -> u64 {
        self.stub(&self.call_stub, "call stub", || {
            codegen::generate_call_stub::<MacroAssembler>(runtime)
        })
    }

    /// The address of the construct stub for code with this runtime info, or 0.
    pub(crate) fn construct_stub(&self, runtime: &RuntimeInfo) -> u64 {
        self.stub(&self.construct_stub, "construct stub", || {
            codegen::generate_construct_stub::<MacroAssembler>(runtime)
        })
    }

    /// The address of the stub that exits of code with this runtime info dump the registers with.
    pub(crate) fn register_dump_stub(&self, runtime: &RuntimeInfo) -> u64 {
        self.stub(&self.register_dump_stub, "register dump stub", || {
            codegen::generate_register_dump_stub::<MacroAssembler>(runtime).map(Some)
        })
    }

    /// The address of the stub that grows named property storage for code with this runtime info, whose lists are in
    /// `snapshot`, or 0.
    pub(crate) fn storage_growth_stub(&self, runtime: &RuntimeInfo, snapshot: &Snapshot) -> u64 {
        self.stub(&self.storage_growth_stub, "storage growth stub", || {
            codegen::generate_storage_growth_stub::<MacroAssembler>(runtime, snapshot)
        })
    }

    /// The address of the stub in `cell`, which `generate` generates the first time, or 0 if there is none.
    fn stub(
        &self,
        cell: &OnceCell<Option<ExecutableMemory>>,
        name: &str,
        generate: impl FnOnce() -> Result<Option<Column<u8>>, CompileFailure>,
    ) -> u64 {
        cell.get_or_init(|| {
            let code = generate().unwrap_or_else(|failure| panic!("the {name} compiles: {failure:?}"))?;
            ExecutableMemory::allocate(&self.code_allocator, &[&code[..]], &[name], self.options.perf_map).pop()
        })
        .as_ref()
        .map_or(0, |memory| memory.address() as u64)
    }

    pub(crate) fn runtime_function_addresses(&self) -> &runtime_info::RuntimeFunctionAddresses {
        self.runtime_function_addresses
            .get_or_init(runtime_info::RuntimeFunctionAddresses::look_up)
    }
}

impl Drop for JitState {
    fn drop(&mut self) {
        self.flush_coverage();
        self.print_hint_stats();
    }
}

unsafe impl Trace for JitState {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        // SAFETY: Nothing writes the jobs while a collection traces them.
        for job in unsafe { ref_cell_for_trace(&self.jobs) }.values() {
            job.trace(visitor);
        }
    }
}

/// The name of an executable in logs and perf maps, with the place of its code: "name (file:line:column)" of its
/// first instruction that has a source position, leaving out the file if the source has no name.
pub fn describe_executable(executable: &Executable) -> String {
    let name = crate::utf16::Utf16View::of_fly_string(&executable.name()).to_utf8();
    let name = if name.is_empty() {
        "<anonymous>".to_string()
    } else {
        name
    };
    let Some(entry) = executable.source_positions().find(|entry| entry.line != 0) else {
        return name;
    };
    let filename = executable.source_code().map_or(String::new(), |source_code| {
        crate::utf16::Utf16View::of_string(source_code.filename()).to_utf8()
    });
    if filename.is_empty() {
        return format!("{name} ({}:{})", entry.line, entry.column);
    }
    format!("{name} ({filename}:{}:{})", entry.line, entry.column)
}

/// Defers drops of detached code while it lives (see `JitState::defer_code_drops_until_collection_is_over()`).
pub(crate) struct CodeDropDeferral<'a>(&'a JitState);

impl Drop for CodeDropDeferral<'_> {
    fn drop(&mut self) {
        self.0.defers_code_drops.set(false);
    }
}

/// How JIT code of `vm` encodes cells (see `libjs_jit::relocation`).
fn cell_encoding(vm: &Vm) -> libjs_jit::relocation::CellEncoding {
    libjs_jit::relocation::CellEncoding {
        heap_region_base: vm.head.heap_region_base.get() as u64,
        value_offset_mask: crate::build_configuration::HEAP_REGION_OFFSET_MASK,
        value_is_cell_pattern: libjs_abi::value::SHIFTED_IS_CELL_PATTERN,
    }
}

unsafe extern "C" fn relocate_code(context: *mut c_void) {
    // SAFETY: The task was enqueued with the VM as its context.
    let vm = unsafe { &*context.cast::<Vm>() };
    vm.jit.relocates_code.set(false);
    vm.jit.dependents.rekey();
    let encoding = cell_encoding(vm);
    vm.for_each_executable(|executable| {
        if let Some(code) = executable.jit_code(vm) {
            code.relocate(encoding);
        }
    });
}

unsafe extern "C" fn drop_codes_detached_in_collection(context: *mut c_void) {
    // SAFETY: The task was enqueued with the VM as its context.
    let vm = unsafe { &*context.cast::<Vm>() };
    vm.jit.codes_detached_in_collection.borrow_mut().clear();
}
