/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The runtime side of the JIT hints (see `jit_hints`), which the "no-hints" option of LIBJS_JIT turns off.
//!
//! An executable of a function of a script with a hint key gets an `ExecutableHint` once the interpreter starts
//! collecting feedback for it, so functions that never get warm spend nothing on hints. A function that got
//! code before starts looking for the same feedback after warm-up (see `keep_profiling()`). A match lets it
//! compile early. A discard of early code raises the floor for future compiles (see `note_discard()`).
//!
//! A function starts with the exit sites of its hint to avoid repeating failed speculations. A refused function stays
//! refused. With the "dump-feedback" option, a hint leaves alone when a function is compiled and whether it is refused
//! (see `Options::hints_may_change_tier_up()`). Only refusals for what the code is are written to the hint (see
//! `RefusalReason::persists()`), never ones for what happened in a run.
//!
//! Where a failed speculation met a type, element kind or callee that the feedback keeps (see `seen_slot()`), the
//! interpreter records it in the feedback of the instruction at the exit site once it runs that instruction again. The
//! hint keeps 8 bits of that feedback for each site, and the next run ORs them into its own feedback before its first
//! snapshot, so that its first code makes the speculation that a recompile made in the last run. The site is written
//! when the code exits there, before the interpreter records what the exit met, so a run that ends before the next
//! write of the hint, at an install, a discard or a refusal, leaves that observation out; the site still keeps the
//! speculation out of the next run's first code.
//!
//! A function that starts from its hint also starts with the property lookup caches megamorphic that went megamorphic
//! in the last run, so that its first code does not speculate on the few shapes they saw first.

use core::cell::Cell;

use libjs_jit::bytecode::feedback_slots_at;
use libjs_jit::code::ExitKind;

use super::code::CompileState;
use super::snapshot::{entry_accessor_function, small_callee_without_feedback};
use crate::bytecode::executable::{Executable, PropertyLookupCache, PropertyLookupCacheTier};
use crate::bytecode::feedback::{ExecutableFeedback, call_feedback_flags, keyed_feedback_bits, tier_up_costs};
use crate::interpreter::vm::Vm;
use crate::jit::InterpreterTier;
use crate::jit_hints::{self, JitHint, MAX_MEGAMORPHIC_CACHES, RefusalReason, function_key};
use crate::layout::cell::Gc;
use crate::layout::function_object::EcmascriptFunctionObject;
use crate::runtime::shared_function_instance_data::SharedFunctionInstanceData;

/// What the hints did in a VM, for the "hint-stats" option.
#[derive(Default)]
pub struct HintStats {
    /// Updates of hints that the table kept.
    written: Cell<u64>,
    /// Updates of hints that the table did not keep, or dropped, as the hint changes nothing.
    skipped: Cell<u64>,
    /// Executables that found a hint.
    found: Cell<u64>,
    /// Found hints that were ignored as hints of other functions (see `fits()`).
    ignored: Cell<u64>,
    /// Executables that got code earlier than they would have without a hint.
    early_compiles: Cell<u64>,
    /// Discards of code compiled early because of a hint, for a speculation that failed.
    early_compiles_discarded: Cell<u64>,
}

fn add_one(counter: &Cell<u64>) {
    counter.set(counter.get() + 1);
}

/// Prints what the hints of the VM of `jit` did so far, and how full the table of the process is, in one line to
/// stderr, saying `when` it does.
pub(crate) fn print_stats(jit: &super::JitState, when: &str) {
    let (entries, evictions) = {
        let table = jit_hints::table();
        (table.in_use(), table.evictions())
    };
    let stats = &jit.hint_stats;
    ak::warnln!(
        "JIT hint stats ({when}): entries {entries} of {}, written {}, skipped {}, evictions {evictions}, found {}, \
         ignored {}, early compiles {}, early compiles discarded {}",
        jit_hints::JIT_HINT_TABLE_ENTRIES,
        stats.written.get(),
        stats.skipped.get(),
        stats.found.get(),
        stats.ignored.get(),
        stats.early_compiles.get(),
        stats.early_compiles_discarded.get(),
    );
}

/// How an executable finds the hint of its function, and what it learns for it while it runs.
pub struct ExecutableHint {
    /// What the hint of the function is found by (see `jit_hints::function_key()`).
    key: u64,
    /// The tier-up budget the executable collects feedback with for a compile: the one it had when the interpreter
    /// started collecting feedback for it, or the one that replaced that (see `replace_profiling_budget()`). None while
    /// a compile of it is queued.
    profiling_budget: Cell<Option<i32>>,
    /// The budget the executable spent before `profiling_budget`: of the budgets that it replaced, and that compiles
    /// whose code was not installed started with.
    spent_before: Cell<i32>,
    /// The feedback to look for after warm-up, until the first compile.
    expected_feedback: Cell<Option<u16>>,
    /// The feedback captured for the compile in progress, published only when its code is installed.
    snapshot_feedback: Cell<u16>,
    /// Whether the executable got code.
    installed: Cell<bool>,
    /// The tier-up budget the executable had without the hint, if the interpreter collected feedback for it with a
    /// budget from the hint.
    unhinted_budget: Cell<Option<i32>>,
    /// After how many invocations the installed code of the executable was compiled, if that was early (see
    /// `jit_hints::early_compile_point()`). Every install sets it for the code it installs, so code that went without a
    /// discard that took it, like code flushed as idle, leaves nothing to the next code.
    code_early_at: Cell<Option<u32>>,
    /// One bit for each property lookup cache that the hint moved to the megamorphic tier.
    started_megamorphic_caches: Cell<u16>,
}

fn hint_of(executable: &Executable) -> Option<&ExecutableHint> {
    executable.jit_state_if_created()?.hint.get().map(|hint| &**hint)
}

/// Updates the hint of `executable` in the table of the process, which keeps it only if it changes something.
fn write(vm: &Vm, executable: &Executable, hint: &ExecutableHint, update: impl FnOnce(&mut JitHint)) {
    let (kept, evictions_before, evictions) = {
        let mut table = jit_hints::table();
        let evictions_before = table.evictions();
        let kept = table.update(hint.key, vm.jit.options.threshold, |stored| {
            // NB: A hint of another function that the key found says nothing about this one, and nothing this one
            //     learned is merged into it (see `fits()`).
            if !fits(executable, stored) {
                stored.forget();
            }
            // NB: The table may not have kept the hint when the executable first got code, or let it go since, so a
            //     hint written later starts from what that code taught again.
            if hint.installed.get() && !stored.compiled() {
                stored.note_compiled(hint.snapshot_feedback.get());
            }
            update(stored);
        });
        (kept, evictions_before, table.evictions())
    };
    add_one(if kept {
        &vm.jit.hint_stats.written
    } else {
        &vm.jit.hint_stats.skipped
    });
    if vm.jit.options.hint_stats && evictions != evictions_before && evictions.is_power_of_two() {
        print_stats(&vm.jit, "evictions");
    }
}

/// Has `executable`, which was just created for the function of `shared_data`, find the hint of its function now if
/// the interpreter collects feedback for it from its first call. Executables that warm up first find it once they are
/// warm (see `note_warmed_up()`).
pub(crate) fn attach(vm: &Vm, executable: &Executable, shared_data: &SharedFunctionInstanceData) {
    if vm.jit.options.uses_hints() && executable.interpreter_tier() == InterpreterTier::Profiling {
        start(vm, executable, shared_data);
    }
}

/// Has `executable`, of `function`, which is done warming up and starts collecting feedback, find the hint of its
/// function.
pub(super) fn note_warmed_up(vm: &Vm, executable: &Executable, function: Gc<EcmascriptFunctionObject>) {
    if vm.jit.options.uses_hints() {
        start(vm, executable, &function.shared_data());
    }
}

/// Gives `executable`, of the function of `shared_data`, its `ExecutableHint` if its script has a hint key, and has it
/// start from the hint of its function if the table has one.
#[cold]
#[inline(never)]
fn start(vm: &Vm, executable: &Executable, shared_data: &SharedFunctionInstanceData) {
    if hint_of(executable).is_some() {
        return;
    }
    let Some(payload) = shared_data.payload() else {
        return;
    };
    let script_key = payload.script.jit_hint_key();
    if script_key == 0 {
        return;
    }
    let Ok(bytecode_length) = u32::try_from(executable.bytecode().len()) else {
        return;
    };
    let hint = Box::new(ExecutableHint {
        key: function_key(script_key, payload.row, bytecode_length),
        profiling_budget: Cell::new(None),
        spent_before: Cell::new(0),
        expected_feedback: Cell::new(None),
        snapshot_feedback: Cell::new(0),
        installed: Cell::new(false),
        unhinted_budget: Cell::new(None),
        code_early_at: Cell::new(None),
        started_megamorphic_caches: Cell::new(0),
    });
    // NB: The executable gets its hint only after reading it, so what it takes from the hint is not written back.
    let stored = jit_hints::table().find(hint.key);
    if let Some(stored) = stored {
        add_one(&vm.jit.hint_stats.found);
        if fits(executable, &stored) {
            read(vm, executable, &hint, &stored);
        } else {
            add_one(&vm.jit.hint_stats.ignored);
        }
    }
    let attached = executable.jit_state().hint.set(hint).is_ok();
    assert!(attached, "an executable gets its hint once");
}

/// Whether `stored`, which the hint key of `executable` found, can be the hint of its function: each exit site is at an
/// instruction of its bytecode and of a kind the hints keep, and each property lookup cache that went megamorphic is
/// one it has. A key can find the hint of another function (see `JitHint::fits()`). If it does not fit, the executable
/// does not read it, and forgets it before it writes its own hint in its place (see `write()`), so neither function
/// takes feedback from the bytecode of the other.
///
/// NB: A hint of another function that fits is read and written like the function's own, which can only cost time,
///     never change what the program computes:
///     - The JIT only asks whether the exit sites hold the pc and kind of a speculation it is about to make, so a site
///       that is no speculation of the function is never looked up.
///     - A compile at another time compiles the same function.
///     - Feedback bits seeded at a site only widen what the instruction there saw (see `seen_slot()`, which takes only
///       the feedback slot that the instruction has for the kind).
///     - Moving a cache to the megamorphic tier only changes which entries it keeps.
fn fits(executable: &Executable, stored: &JitHint) -> bool {
    let bytecode = executable.bytecode();
    stored.fits(
        bytecode,
        |kind| exit_kind_from_portable(kind).is_some(),
        executable.property_lookup_caches().len(),
    )
}

/// Has `executable` start from what the hint `stored` says about its function.
fn read(vm: &Vm, executable: &Executable, hint: &ExecutableHint, stored: &JitHint) {
    // NB: The sites and their feedback are added before the first snapshot of the executable, which takes the sites as
    //     known ones.
    for (pc, portable_kind) in stored.exit_sites() {
        let Some(kind) = exit_kind_from_portable(portable_kind) else {
            continue;
        };
        executable.add_jit_exit_site((pc, kind), None);
        if kind == ExitKind::BadShape {
            executable.note_hinted_shape_exit(pc, stored.seen(pc, portable_kind));
        }
        seed_seen_feedback(executable, pc, kind, stored.seen(pc, portable_kind));
    }
    if executable.jit_compile_state() != CompileState::None {
        return;
    }
    let may_change_tier_up = vm.jit.options.hints_may_change_tier_up();
    if stored.refused() {
        if may_change_tier_up {
            super::tier_up::refuse_jit_compile(vm, executable, RefusalReason::Hinted);
        }
        return;
    }
    // NB: Executables find their hint once the interpreter collects feedback for them, with the budget they have for
    //     that, which the "random-thresholds" option may have made a random part of the threshold.
    if !stored.compiled() || executable.interpreter_tier() != InterpreterTier::Profiling {
        return;
    }
    start_megamorphic_caches(executable, hint, stored);
    if !may_change_tier_up {
        return;
    }
    let options = &vm.jit.options;
    let unhinted_budget = executable.head.tier_up_budget.get();
    let budget = stored.profiling_budget(
        options.warmup,
        options.callee_boost,
        unhinted_budget,
        tier_up_costs::FUNCTION_ENTRY,
    );
    if budget < unhinted_budget {
        // NB: After a discard the floor already determines when to try again.
        if stored.compile_floor() == 0 {
            hint.expected_feedback.set(Some(stored.feedback_fingerprint()));
        }
        executable.head.tier_up_budget.set(budget);
        hint.profiling_budget.set(Some(budget));
        hint.unhinted_budget.set(Some(unhinted_budget));
    }
}

/// Summarize the feedback a run can recognize in another realm, without keeping any identities.
/// A collision only starts compilation sooner. No code makes an assumption based on this fingerprint.
fn feedback_fingerprint(executable: &Executable) -> u16 {
    let Some(feedback) = executable.feedback() else {
        return 0;
    };
    let mut hash = 0x9e37u32;
    let mut add = |bits: u32| {
        hash = (hash.rotate_left(5) ^ bits).wrapping_mul(0x9e37_79b9);
    };
    for cache in executable.property_lookup_caches() {
        add(cache.tier() as u32);
        for entry in cache.entries() {
            add(entry.entry_type as u32 | entry.property_offset << 4);
        }
    }
    for call in feedback.call_sites() {
        add(u32::from(call.target().is_some())
            | (u32::from(call.flags.get()) << 1)
            | (u32::from(call.value.get()) << 16));
        if call.forwarded_target().is_some() {
            add(u32::from(call.forwarding.get()) | (u32::from(call.forwarded_argument_count.get()) << 8));
        }
    }
    for entry in feedback.arith() {
        add(u32::from(entry.get()));
    }
    for entry in feedback.keyed_sites() {
        add(entry.bits.get());
    }
    for entry in feedback.cache_value().iter().chain(feedback.value()) {
        add(u32::from(entry.get()));
    }
    (hash >> (u32::BITS - jit_hints::FEEDBACK_BITS)) as u16
}

/// Has the interpreter collect feedback for the small getters and setters that `executable` calls and that still warm
/// up. Returns whether there were any.
fn end_warmup_of_accessors(vm: &Vm, executable: &Executable) -> bool {
    let mut ended_any = false;
    for entry in executable
        .property_lookup_caches()
        .iter()
        .flat_map(PropertyLookupCache::entries)
    {
        if let Some(function) = entry_accessor_function(&entry)
            && let Some(function) = small_callee_without_feedback(vm, function.upcast())
        {
            super::tier_up::start_profiling(vm, &function.inline_call_executable(), Some(function));
            ended_any = true;
        }
    }
    ended_any
}

/// Try the first compile once the feedback resembles the last successful compile, or when the regular
/// budget runs out. Check only at tier-up, so recording feedback costs nothing extra.
///
/// NB: Code calls small functions without feedback out of line for as long as it lives, which is slow for getters and
///     setters. An early compile can come before they are warm, so it has them collect feedback at once, and waits a
///     few calls for it.
pub(crate) fn keep_profiling(vm: &Vm, executable: &Executable) -> bool {
    let Some(hint) = hint_of(executable) else {
        return false;
    };
    let Some(expected) = hint.expected_feedback.take() else {
        return false;
    };
    let regular = hint
        .unhinted_budget
        .get()
        .expect("a feedback check has an original budget");
    let spent = jit_hints::spent_of_budgets(
        hint.spent_before.get(),
        hint.profiling_budget.get(),
        executable.head.tier_up_budget.get(),
    );
    let Some(next) = jit_hints::next_profiling_budget(
        expected,
        feedback_fingerprint(executable),
        spent,
        regular,
        tier_up_costs::FUNCTION_ENTRY,
    ) else {
        let left = regular.saturating_sub(spent);
        if left <= 0 || !end_warmup_of_accessors(vm, executable) {
            return false;
        }
        replace_profiling_budget(executable, left.min(4 * tier_up_costs::FUNCTION_ENTRY));
        return true;
    };
    if spent.saturating_add(next) < regular {
        hint.expected_feedback.set(Some(expected));
    }
    replace_profiling_budget(executable, next);
    true
}

/// Notes that a compile of `executable` takes its snapshot now, before the budget changes to wait for the compile:
/// what it spent of its budget counts as spent before, and nothing it spends while the compile is queued counts.
pub(crate) fn note_compile_started(executable: &Executable) {
    let Some(hint) = hint_of(executable) else {
        return;
    };
    hint.expected_feedback.set(None);
    hint.snapshot_feedback.set(feedback_fingerprint(executable));
    if hint.profiling_budget.get().is_some() {
        hint.spent_before.set(jit_hints::spent_of_budgets(
            hint.spent_before.get(),
            hint.profiling_budget.take(),
            executable.head.tier_up_budget.get(),
        ));
    }
}

/// Gives `executable`, which collects feedback in the interpreter for a compile, the tier-up budget `budget` in place
/// of the one it has. What it spent of the budget it had counts on top of what it spent before. Every replacement of
/// the budget of an executable that collects feedback for a compile goes through here, but the one that a hint makes
/// (see `read()`) before the executable spent anything.
pub(crate) fn replace_profiling_budget(executable: &Executable, budget: i32) {
    if let Some(hint) = hint_of(executable)
        && hint.unhinted_budget.get().is_some()
        && !hint.installed.get()
    {
        hint.spent_before.set(jit_hints::spent_of_budgets(
            hint.spent_before.get(),
            hint.profiling_budget.get(),
            executable.head.tier_up_budget.get(),
        ));
        hint.profiling_budget.set(Some(budget));
    }
    executable.head.tier_up_budget.set(budget);
}

/// Notes that `executable` got code.
pub(crate) fn note_installed(vm: &Vm, executable: &Executable) {
    let Some(hint) = hint_of(executable) else {
        return;
    };
    // NB: Only the first compile can be early. After a discard, remember the new feedback too,
    //     including what the speculation that failed taught the interpreter.
    let first_code = !hint.installed.replace(true);
    let early_at = jit_hints::early_compile_point(
        first_code,
        i64::from(hint.spent_before.get()),
        hint.unhinted_budget.get(),
        tier_up_costs::FUNCTION_ENTRY,
    );
    hint.code_early_at.set(early_at);
    if early_at.is_some() {
        add_one(&vm.jit.hint_stats.early_compiles);
    }
    write(vm, executable, hint, |stored| {
        stored.note_compiled(hint.snapshot_feedback.get());
        note_observations(executable, stored);
    });
}

/// The exit kind as the hints keep it, if it says something about the code: an invalidation says that something the
/// code depended on stopped holding, which a recompile sees anyway, and an interrupt speculated nothing. A block that
/// had not run when the code was compiled may not have run either when the next run compiles the function, whose code
/// would then run it without feedback for good, instead of exiting there and compiling again with feedback.
fn portable_exit_kind(kind: ExitKind) -> Option<u8> {
    // NB: Every kind is listed, so that a new one gets decided on here.
    match kind {
        ExitKind::Invalidated | ExitKind::Interrupted | ExitKind::DebuggerStatement | ExitKind::NoFeedback => None,
        ExitKind::NotObject
        | ExitKind::BadShape
        | ExitKind::BadCallTarget
        | ExitKind::BadClosure
        | ExitKind::UnexpectedValue
        | ExitKind::SlowPath
        | ExitKind::ArgumentsIndex
        | ExitKind::NotInt32
        | ExitKind::Overflow
        | ExitKind::BadElements
        | ExitKind::OutOfBounds
        | ExitKind::BadType
        | ExitKind::Uninitialized
        | ExitKind::Hoisted
        | ExitKind::SliceBounds
        | ExitKind::LegacyArgumentsRead
        | ExitKind::UnstableShape => Some(kind as u8),
    }
}

/// The exit kind of a hint, if it is one the hints keep.
fn exit_kind_from_portable(kind: u8) -> Option<ExitKind> {
    let kind = *ExitKind::ALL.get(usize::from(kind))?;
    portable_exit_kind(kind).map(|_| kind)
}

/// Notes a new exit site or a shape check that failed with more shapes than before.
pub(crate) fn note_exit_site(executable: &Executable, (pc, kind): (u32, ExitKind), failed_size: Option<u8>) {
    let Some(hint) = hint_of(executable) else {
        return;
    };
    let Some(kind) = portable_exit_kind(kind) else {
        return;
    };
    write(Vm::of_cell(executable), executable, hint, |stored| {
        stored.add_exit_site(pc, kind);
        // NB: For a bad shape the observation byte records only how many shapes the failed check tried.
        //     Shape identities themselves belong to the current run.
        if let Some(size) = failed_size {
            stored.set_seen(pc, kind, size.max(stored.seen(pc, kind)));
        }
        note_observations(executable, stored);
    });
}

/// Notes that the code of `executable` was discarded, which counts as a discard, and whether that was for a speculation
/// that failed: its exits met a site that the code did not know of. Other discards, and all discards while a debugger
/// is attached, which discards all code when it attaches, say nothing about when the code was compiled.
pub(crate) fn note_discard(vm: &Vm, executable: &Executable, failed_speculation: bool) {
    let Some(hint) = hint_of(executable) else {
        return;
    };
    // NB: A hint that had the executable compiled too early has the next run compile it later.
    let early_at =
        jit_hints::discarded_early_compile_point(hint.code_early_at.take(), failed_speculation, vm.debugging_enabled());
    if early_at.is_some() {
        add_one(&vm.jit.hint_stats.early_compiles_discarded);
    }
    write(vm, executable, hint, |stored| {
        note_observations(executable, stored);
        if let Some(early_at) = early_at {
            stored.note_discard_of_early_code(early_at, vm.jit.options.threshold);
        }
    });
}

/// Notes that `executable` is never compiled, for `reason`.
pub(crate) fn note_refused(vm: &Vm, executable: &Executable, reason: RefusalReason) {
    if !reason.persists() {
        return;
    }
    let Some(hint) = hint_of(executable) else {
        return;
    };
    write(vm, executable, hint, |stored| {
        stored.set_refused();
        note_observations(executable, stored);
    });
}

/// The element kind bits of the keyed feedback that are not typed array kinds, which follow each other.
const ELEMENT_KIND_SHIFT: u32 = 5;
const ELEMENT_KIND_BITS: u32 = keyed_feedback_bits::PACKED
    | keyed_feedback_bits::HOLEY
    | keyed_feedback_bits::OTHER_ELEMENTS
    | keyed_feedback_bits::OUT_OF_BOUNDS;
const _: () = assert!(ELEMENT_KIND_BITS == 0xf << ELEMENT_KIND_SHIFT);

/// The typed array kind bits of the keyed feedback, of which there are at most 15, so that a kind plus one fits in 4
/// bits.
const TYPED_ARRAY_KIND_BITS: u32 =
    (keyed_feedback_bits::MAGICAL_LENGTH - 1) & !((1 << keyed_feedback_bits::TYPED_ARRAY_SHIFT) - 1);
const _: () = assert!(TYPED_ARRAY_KIND_BITS >> keyed_feedback_bits::TYPED_ARRAY_SHIFT < 1 << 15);

/// The bits of the call feedback that tell which kinds of callees a call site saw.
const CALLEE_KIND_FLAGS: u8 = call_feedback_flags::POLYMORPHIC
    | call_feedback_flags::SAW_NATIVE
    | call_feedback_flags::OTHER_FUNCTIONS
    | call_feedback_flags::FORWARDED_POLYMORPHIC
    | call_feedback_flags::FORWARDED_CLOSURES;

/// The feedback of an instruction that tells what a failed speculation at it met, in 8 bits of a hint.
enum SeenSlot<'f> {
    /// All 8 bits of the arith feedback.
    Arith(&'f Cell<u8>),
    /// The element kinds of the keyed feedback: the packed, holey, other and out of bounds bits in the low 4 bits, and
    /// the typed array kind plus one in the high 4 bits, if exactly one was seen.
    Keyed(&'f Cell<u32>),
    /// The callee kinds of the call feedback.
    Call(&'f Cell<u8>),
}

impl SeenSlot<'_> {
    /// The 8 bits of the slot that the hints keep.
    fn encode(&self) -> u8 {
        match *self {
            Self::Arith(bits) => bits.get(),
            Self::Keyed(bits) => {
                let bits = bits.get();
                let element_kinds = ((bits & ELEMENT_KIND_BITS) >> ELEMENT_KIND_SHIFT).to_le_bytes()[0];
                let typed_array_kinds = (bits & TYPED_ARRAY_KIND_BITS) >> keyed_feedback_bits::TYPED_ARRAY_SHIFT;
                let typed_array_kind = if typed_array_kinds.count_ones() == 1 {
                    (typed_array_kinds.trailing_zeros() + 1).to_le_bytes()[0]
                } else {
                    0
                };
                element_kinds | (typed_array_kind << 4)
            }
            Self::Call(flags) => flags.get() & CALLEE_KIND_FLAGS,
        }
    }

    /// `seen`, which the hint had, merged with what the slot encodes now.
    fn merge(&self, seen: u8) -> u8 {
        let now = self.encode();
        match self {
            Self::Arith(_) | Self::Call(_) => seen | now,
            // NB: A typed array kind of now is one the feedback has, and one of before is one it had.
            Self::Keyed(_) => {
                let typed_array_kind = if now >> 4 != 0 { now >> 4 } else { seen >> 4 };
                ((seen | now) & 0xf) | (typed_array_kind << 4)
            }
        }
    }

    /// ORs the feedback bits that `seen` encodes into the slot.
    fn widen(&self, seen: u8) {
        match *self {
            Self::Arith(cell) => cell.set(cell.get() | seen),
            Self::Keyed(cell) => {
                let mut bits = u32::from(seen & 0xf) << ELEMENT_KIND_SHIFT;
                let typed_array_kind = seen >> 4;
                if typed_array_kind != 0 {
                    bits |= keyed_feedback_bits::typed_array_bit(typed_array_kind - 1) & TYPED_ARRAY_KIND_BITS;
                }
                cell.set(cell.get() | bits);
            }
            Self::Call(cell) => cell.set(cell.get() | (seen & CALLEE_KIND_FLAGS)),
        }
    }
}

/// The feedback slot that records the types, element kinds or callees that a failed speculation met,
/// if the instruction has one for this kind of exit. A bad shape has no such slot. `note_exit_site()`
/// records the number of shapes the check tried directly in the hint.
fn seen_slot<'f>(feedback: &'f ExecutableFeedback, bytecode: &[u8], pc: u32, kind: ExitKind) -> Option<SeenSlot<'f>> {
    // NB: Every kind is listed, so that a new one gets decided on here.
    match kind {
        ExitKind::NotInt32 | ExitKind::Overflow | ExitKind::BadType => {
            let slot = feedback_slots_at(bytecode, pc)?.arith?;
            feedback.arith().get(usize::from(slot)).map(SeenSlot::Arith)
        }
        ExitKind::BadElements | ExitKind::OutOfBounds => {
            let slot = feedback_slots_at(bytecode, pc)?.keyed?;
            feedback
                .keyed()
                .get(usize::from(slot))
                .map(|keyed| SeenSlot::Keyed(&keyed.bits))
        }
        ExitKind::BadCallTarget | ExitKind::BadClosure => {
            let slot = feedback_slots_at(bytecode, pc)?.call?;
            feedback
                .call()
                .get(usize::from(slot))
                .map(|call| SeenSlot::Call(&call.flags))
        }
        ExitKind::NoFeedback
        | ExitKind::NotObject
        | ExitKind::BadShape
        | ExitKind::UnexpectedValue
        | ExitKind::SlowPath
        | ExitKind::ArgumentsIndex
        | ExitKind::Uninitialized
        | ExitKind::Hoisted
        | ExitKind::SliceBounds
        | ExitKind::Invalidated
        | ExitKind::Interrupted
        | ExitKind::LegacyArgumentsRead
        | ExitKind::UnstableShape
        | ExitKind::DebuggerStatement => None,
    }
}

/// ORs the feedback bits that `seen`, which a hint saw at the exit site `(pc, kind)`, encodes into the feedback of
/// `executable`.
fn seed_seen_feedback(executable: &Executable, pc: u32, kind: ExitKind, seen: u8) {
    if seen == 0 {
        return;
    }
    if let Some(slot) = executable
        .feedback()
        .and_then(|feedback| seen_slot(feedback, executable.bytecode(), pc, kind))
    {
        slot.widen(seen);
    }
}

/// Moves the property lookup caches of `executable` that went megamorphic in the last run, as `stored` says, to the
/// megamorphic tier.
fn start_megamorphic_caches(executable: &Executable, hint: &ExecutableHint, stored: &JitHint) {
    let caches = executable.property_lookup_caches();
    let mut started = 0_u16;
    for index in stored.megamorphic_caches() {
        if caches.get(index).is_some_and(PropertyLookupCache::start_megamorphic) {
            started |= 1 << index;
        }
    }
    hint.started_megamorphic_caches.set(started);
}

/// Notes in `stored` what the interpreter learned so far about `executable`: the feedback at the exit sites of the
/// hint, and which property lookup caches went megamorphic. The caches that the hint moved to the megamorphic tier say
/// nothing, and the stored hint keeps them.
fn note_observations(executable: &Executable, stored: &mut JitHint) {
    if let Some(feedback) = executable.feedback() {
        for (pc, portable_kind) in stored.exit_sites() {
            let Some(kind) = exit_kind_from_portable(portable_kind) else {
                continue;
            };
            if let Some(slot) = seen_slot(feedback, executable.bytecode(), pc, kind) {
                stored.set_seen(pc, portable_kind, slot.merge(stored.seen(pc, portable_kind)));
            }
        }
    }
    let started_megamorphic = hint_of(executable).map_or(0, |hint| hint.started_megamorphic_caches.get());
    for (index, cache) in executable
        .property_lookup_caches()
        .iter()
        .enumerate()
        .take(MAX_MEGAMORPHIC_CACHES)
    {
        if started_megamorphic & (1 << index) == 0 && cache.tier() == PropertyLookupCacheTier::Megamorphic {
            stored.note_megamorphic_cache(index);
        }
    }
}
