/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the optimizing JIT learned about the functions of scripts, kept in one fixed table per process for the next
//! run of the same script, like after a reload of a page. `jit::hints` writes and reads the table, unless the
//! "no-hints" option of LIBJS_JIT is given; this module holds the table and the rules of its entries, which the tests
//! build without the runtime.

use std::hash::{BuildHasher, Hasher, RandomState};
use std::sync::{Mutex, MutexGuard, OnceLock};

use crate::bytecode::instruction::instruction_length_from_bytes;
use crate::parser::FunctionRow;

/// Each function keeps its latest exits. One function per set can keep a longer history.
const INLINE_EXIT_SITES: usize = 2;
const EXTRA_EXIT_SITES: usize = 12;
const MAX_EXIT_SITES: usize = INLINE_EXIT_SITES + EXTRA_EXIT_SITES;

/// An exit site is one word of a hint: the bytecode offset in the low 19 bits, then the exit kind plus one in 5 bits,
/// so that a word of 0 is no site, then 8 bits of what the failed speculation there met.
const EXIT_SITE_PC_BITS: u32 = 19;
const MAX_EXIT_SITE_PC: u32 = (1 << EXIT_SITE_PC_BITS) - 1;
const EXIT_SITE_KIND_BITS: u32 = 5;
const EXIT_SITE_SEEN_SHIFT: u32 = EXIT_SITE_PC_BITS + EXIT_SITE_KIND_BITS;

const _: () = assert!(EXIT_SITE_SEEN_SHIFT + 8 == u32::BITS);

/// How many property lookup caches of a function, the first ones by index, a hint tells whether they went megamorphic.
pub const MAX_MEGAMORPHIC_CACHES: usize = 16;

const _: () = assert!(MAX_MEGAMORPHIC_CACHES == u16::BITS as usize);

/// The first word of a hint is its tag (see `tag_of()`) in the low 24 bits, then its compile floor (see
/// `JitHint::compile_floor()`) in units of `COMPILE_FLOOR_UNIT` invocations, rounded up, where the highest value stands
/// for a floor that does not fit.
const TAG_BITS: u32 = 24;
const TAG_MASK: u32 = (1 << TAG_BITS) - 1;
const COMPILE_FLOOR_UNIT: u32 = 4;
const NEVER_EARLY_UNITS: u32 = u32::MAX >> TAG_BITS;
const MAX_COMPILE_FLOOR: u32 = (NEVER_EARLY_UNITS - 1) * COMPILE_FLOOR_UNIT;

/// The state of a hint is the stable count (see `JitHint::stable_count()`) in the low 10 bits, two flags, a bit that is
/// not used, and the age of the hint in its set of the table in the high 3 bits (see `JitHintTable::touch()`).
const STABLE_COUNT_BITS: u32 = 10;
const MAX_STABLE_COUNT: u16 = (1 << STABLE_COUNT_BITS) - 1;
const COMPILED_FLAG: u16 = 1 << STABLE_COUNT_BITS;
const REFUSED_FLAG: u16 = 1 << (STABLE_COUNT_BITS + 1);
const AGE_SHIFT: u32 = STABLE_COUNT_BITS + 3;
const MAX_AGE: u16 = u16::MAX >> AGE_SHIFT;

/// How many invocations after its feedback last changed in the last run a function with a hint gets compiled at.
const STABLE_COUNT_MARGIN: u16 = 10;

/// How many invocations after code compiled early from its hint was compiled, if that code was discarded for a
/// speculation that failed, the next run compiles the function at the earliest.
const DISCARD_STEP: u16 = 100;

const _: () = assert!(
    MAX_STABLE_COUNT + STABLE_COUNT_MARGIN > 400 && MAX_COMPILE_FLOOR >= 400,
    "the default threshold fits"
);

/// The table keeps two exit sites inline for every function. Readers and writers see the full history,
/// including any older sites the set still has room for.
pub type JitHint = Hint<MAX_EXIT_SITES>;
type StoredHint = Hint<INLINE_EXIT_SITES>;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Hint<const N: usize>
where
    [u32; N]: Default,
{
    /// The tag in the low 24 bits (zero for an empty entry) and the compile floor above it.
    tag_and_floor: u32,
    /// The stable count, compiled and refused flags, and age within the set (see `STABLE_COUNT_BITS`).
    state: u16,
    /// One bit for each of the first 16 property lookup caches that went megamorphic.
    megamorphic_caches: u16,
    /// Newest first, so that a shorter prefix keeps the most recent exits.
    exit_sites: [u32; N],
}

const _: () = assert!(size_of::<StoredHint>() == 16);

/// The tag of the entry of the hint found by `key`: its high bits, as the low bits pick the set. Never 0.
fn tag_of(key: u64) -> u32 {
    u32::try_from(key >> (u64::BITS - TAG_BITS))
        .expect("the high bits of a key fit")
        .max(1)
}

/// The exit site `(pc, kind)` as a word of a hint, if a hint can keep it.
fn pack_exit_site(pc: u32, kind: u8) -> Option<u32> {
    let kind = u32::from(kind) + 1;
    (pc <= MAX_EXIT_SITE_PC && kind < (1 << EXIT_SITE_KIND_BITS)).then_some(pc | (kind << EXIT_SITE_PC_BITS))
}

/// The exit site in a word of a hint, if it has one.
fn unpack_exit_site(word: u32) -> Option<(u32, u8)> {
    let kind = (word >> EXIT_SITE_PC_BITS) & ((1 << EXIT_SITE_KIND_BITS) - 1);
    let kind = u8::try_from(kind.checked_sub(1)?).ok()?;
    Some((word & MAX_EXIT_SITE_PC, kind))
}

impl<const N: usize> Hint<N>
where
    [u32; N]: Default,
{
    fn with_site_capacity<const M: usize>(&self) -> Hint<M>
    where
        [u32; M]: Default,
    {
        let mut sites = [0; M];
        let count = N.min(M);
        sites[..count].copy_from_slice(&self.exit_sites[..count]);
        Hint {
            tag_and_floor: self.tag_and_floor,
            state: self.state,
            megamorphic_caches: self.megamorphic_caches,
            exit_sites: sites,
        }
    }

    fn new(key: u64) -> Self {
        Self {
            tag_and_floor: tag_of(key),
            ..Self::default()
        }
    }

    /// How many invocations, counted like the tier-up budget from when the interpreter started collecting feedback for
    /// the function, it took until its feedback last changed in a way the JIT reads before its first compile.
    /// `MAX_STABLE_COUNT` stands for that many or more.
    pub fn stable_count(&self) -> u16 {
        self.state & MAX_STABLE_COUNT
    }

    fn set_stable_count(&mut self, count: u16) {
        self.state = (self.state & !MAX_STABLE_COUNT) | count.min(MAX_STABLE_COUNT);
    }

    /// Whether the function got code.
    pub fn compiled(&self) -> bool {
        self.state & COMPILED_FLAG != 0
    }

    /// Whether the function is never compiled.
    pub fn refused(&self) -> bool {
        self.state & REFUSED_FLAG != 0
    }

    pub fn set_refused(&mut self) {
        self.state |= REFUSED_FLAG;
    }

    fn tag(&self) -> u32 {
        self.tag_and_floor & TAG_MASK
    }

    /// After how many invocations the function is compiled at the earliest, as code compiled earlier from this hint
    /// was discarded (see `note_discard_of_early_code()`), or `u32::MAX` if that floor would be more than
    /// `MAX_COMPILE_FLOOR`: then the hint never has the function compiled earlier than without it. It is kept apart
    /// from the stable count, which the first code of every executable of the function replaces.
    pub fn compile_floor(&self) -> u32 {
        match self.tag_and_floor >> TAG_BITS {
            NEVER_EARLY_UNITS => u32::MAX,
            units => units * COMPILE_FLOOR_UNIT,
        }
    }

    fn set_compile_floor(&mut self, floor: u32) {
        let units = if floor > MAX_COMPILE_FLOOR {
            NEVER_EARLY_UNITS
        } else {
            floor.div_ceil(COMPILE_FLOOR_UNIT)
        };
        self.tag_and_floor = self.tag() | (units << TAG_BITS);
    }

    fn age(&self) -> u16 {
        self.state >> AGE_SHIFT
    }

    fn set_age(&mut self, age: u16) {
        self.state = (self.state & !(MAX_AGE << AGE_SHIFT)) | (age << AGE_SHIFT);
    }

    /// The sites where the code of the function exited, as bytecode offsets and exit kinds, the oldest first.
    pub fn exit_sites(&self) -> impl Iterator<Item = (u32, u8)> + use<N> {
        self.exit_sites.into_iter().rev().filter_map(unpack_exit_site)
    }

    /// Adds a site where the code of the function exited, unless the hint has it or cannot keep it. A hint with
    /// `MAX_EXIT_SITES` sites forgets the oldest one for it.
    pub fn add_exit_site(&mut self, pc: u32, kind: u8) {
        let Some(word) = pack_exit_site(pc, kind) else {
            return;
        };
        if self.exit_sites().any(|site| site == (pc, kind)) {
            return;
        }
        self.exit_sites.rotate_right(1);
        self.exit_sites[0] = word;
    }

    /// The 8 bits of feedback seen at the exit site `(pc, kind)`, or 0 if the hint does not have the site.
    pub fn seen(&self, pc: u32, kind: u8) -> u8 {
        self.exit_sites
            .into_iter()
            .find(|&word| unpack_exit_site(word) == Some((pc, kind)))
            .map_or(0, |word| (word >> EXIT_SITE_SEEN_SHIFT).to_le_bytes()[0])
    }

    /// Sets the 8 bits of feedback seen at the exit site `(pc, kind)`, if the hint has it.
    pub fn set_seen(&mut self, pc: u32, kind: u8, seen: u8) {
        for word in &mut self.exit_sites {
            if unpack_exit_site(*word) == Some((pc, kind)) {
                *word = (*word & !(0xff << EXIT_SITE_SEEN_SHIFT)) | (u32::from(seen) << EXIT_SITE_SEEN_SHIFT);
            }
        }
    }

    /// The indices of the property lookup caches that went megamorphic.
    pub fn megamorphic_caches(&self) -> impl Iterator<Item = usize> + use<N> {
        let bits = self.megamorphic_caches;
        (0..MAX_MEGAMORPHIC_CACHES).filter(move |&index| bits & (1 << index) != 0)
    }

    /// Notes that the property lookup cache at `index` went megamorphic, unless the hint tells nothing about it.
    pub fn note_megamorphic_cache(&mut self, index: usize) {
        if index < MAX_MEGAMORPHIC_CACHES {
            self.megamorphic_caches |= 1 << index;
        }
    }

    /// Notes that the function got code, after its feedback last changed `stable_count` invocations into collecting
    /// it.
    pub fn note_compiled(&mut self, stable_count: u16) {
        self.set_stable_count(stable_count);
        self.state |= COMPILED_FLAG;
    }

    /// Notes that code of the function that was compiled early from this hint, after `early_compile_point` invocations
    /// (see `early_compile_point()`), was discarded for a speculation that failed: the hint was wrong to compile it
    /// then. The next run compiles the function `DISCARD_STEP` invocations after that point at the earliest, but never
    /// later than after `threshold` invocations. The floor only rises, so executables that compiled at the same point
    /// move it once, and one that does not fit stays.
    pub fn note_discard_of_early_code(&mut self, early_compile_point: u32, threshold: u32) {
        let floor = early_compile_point
            .saturating_add(u32::from(DISCARD_STEP))
            .min(threshold);
        self.set_compile_floor(floor.max(self.compile_floor()));
    }

    /// After how many invocations the hint has the function compiled, before the warm-up and the threshold bound it: a
    /// few after its feedback last changed in the last run, but not before the compile floor, or never if its feedback
    /// took `MAX_STABLE_COUNT` invocations or more to settle.
    fn compile_after(&self) -> u32 {
        let stable_count = self.stable_count();
        if stable_count >= MAX_STABLE_COUNT {
            return u32::MAX;
        }
        (u32::from(stable_count) + u32::from(STABLE_COUNT_MARGIN)).max(self.compile_floor())
    }

    /// After how many invocations, counted from when the interpreter starts collecting feedback for it, a function with
    /// this hint gets compiled: as `compile_after()` says, but after no fewer than the `warmup` invocations of a
    /// warm-up, and never later than after `threshold` invocations, as without the hint. At least one.
    pub fn first_compile_after(&self, warmup: u32, threshold: u32) -> u32 {
        self.compile_after().max(warmup).min(threshold).max(1)
    }

    /// The tier-up budget that a function with this hint collects feedback with, where `regular_budget` is the one it
    /// has without the hint and an invocation costs `invocation_cost`. The hint never makes it larger, also when the
    /// "random-thresholds" option of LIBJS_JIT made it a part of the threshold.
    pub fn profiling_budget(
        &self,
        warmup: u32,
        callee_boost: u32,
        threshold: u32,
        regular_budget: i32,
        invocation_cost: i32,
    ) -> i32 {
        // Entry charges the budget before executing the body. Leave room for a profiling call
        // even when a compiled caller spends the whole boost at once. Otherwise the first
        // snapshot can lack feedback even for the first instruction after Enter.
        let minimum = warmup.max(callee_boost.saturating_add(1));
        i32::try_from(self.first_compile_after(minimum, threshold))
            .unwrap_or(i32::MAX)
            .saturating_mul(invocation_cost)
            .min(regular_budget)
    }

    /// Forgets everything but which entry of the table the hint is, for a hint of another function that a key found
    /// (see `fits()`), which the function of the key then takes over.
    pub fn forget(&mut self) {
        *self = Self {
            tag_and_floor: self.tag(),
            ..Self::default()
        };
    }

    /// Whether the next run of the function does anything else with this hint than without it, with a tier-up
    /// threshold of `threshold`: it stays refused, leaves out speculations at exit sites, compiles earlier than the
    /// threshold, maybe with caches that start megamorphic, or has a compile floor, which keeps a later stable count
    /// from compiling the function as early again as the code that was discarded. The table keeps only such hints.
    fn changes_something(&self, threshold: u32) -> bool {
        self.refused()
            || self.exit_sites().next().is_some()
            || self.compile_floor() != 0
            || (self.compiled() && (self.compile_after() < threshold || self.megamorphic_caches != 0))
    }

    /// Whether this hint fits the function's bytecode and property lookup caches. A key can find the
    /// hint of another function with the same tag in the same set, about once in 2^24 lookups per hint.
    pub fn fits(&self, bytecode: &[u8], is_exit_kind: impl Fn(u8) -> bool, property_lookup_cache_count: usize) -> bool {
        if self
            .megamorphic_caches()
            .any(|index| index >= property_lookup_cache_count)
        {
            return false;
        }
        // Keep the hint itself in recency order. Sorting just its offsets lets us check all the
        // instruction boundaries in one forward walk, including when several exits share a PC.
        let mut offsets = [0; N];
        let mut count = 0;
        for (pc, kind) in self.exit_sites() {
            if !is_exit_kind(kind) {
                return false;
            }
            offsets[count] = pc;
            count += 1;
        }
        are_instruction_starts(bytecode, &mut offsets[..count])
    }
}

/// After how many invocations of `invocation_cost` code was compiled whose compile started once its function spent
/// `spent` of its tier-up budget, if that was early: before the function spent `unhinted_budget`, the budget it had
/// without its hint, if it started from one. Only the `first_code` of a function can be compiled early; later code is
/// compiled after a discard, from a budget that has nothing to do with the hint.
pub fn early_compile_point(
    first_code: bool,
    spent: i64,
    unhinted_budget: Option<i32>,
    invocation_cost: i32,
) -> Option<u32> {
    let unhinted_budget = unhinted_budget.filter(|_| first_code)?;
    (spent < i64::from(unhinted_budget))
        .then(|| u32::try_from(spent.max(0) / i64::from(invocation_cost)).unwrap_or(u32::MAX))
}

/// The point that a discard of code compiled after `code_early_at` invocations, if that was early, moves the compile
/// floor of the hint from (see `JitHint::note_discard_of_early_code()`): only a discard for a `failed_speculation` says
/// that the code was compiled too early, and no discard says anything while a debugger is attached, which discards all
/// code when it attaches.
pub fn discarded_early_compile_point(
    code_early_at: Option<u32>,
    failed_speculation: bool,
    debugger_attached: bool,
) -> Option<u32> {
    code_early_at.filter(|_| failed_speculation && !debugger_attached)
}

/// Whether recompiles still leave out the speculation at a bad shape exit site whose property lookup cache has
/// `cache_size` entries now (see `jit::code::speculated_cache_size()`): while it has no more than `failed_size`, the
/// size it had when the code that exited there was compiled. A site from a hint has no such size until the first code
/// of its executable is installed, so that first code leaves the speculation out whatever the cache learned before.
/// Later checks need more shapes than both that first compile and the largest failed check in the hint.
pub fn keeps_shape_exit(failed_size: Option<u8>, hinted_size: u8, cache_size: u8) -> bool {
    failed_size.is_none_or(|failed_size| cache_size <= failed_size.max(hinted_size))
}

/// How much of its tier-up budgets an executable spent while it collected feedback: `spent_before` of earlier budgets,
/// and of `budget`, the one it collects feedback with if it has one, what it spent of it down to `remaining`.
pub fn spent_of_budgets(spent_before: i32, budget: Option<i32>, remaining: i32) -> i32 {
    let spent = budget.map_or(0, |budget| budget.saturating_sub(remaining).max(0));
    spent_before.saturating_add(spent)
}

/// Why a function is never compiled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefusalReason {
    /// Its code is of a kind or a size that is never compiled.
    NeverCompiled,
    /// The JIT does not handle its bytecode.
    Unsupported,
    /// Its hint says that it was refused.
    Hinted,
    /// Its compile needed more room than the compiler has, which depends on what the compile inlined and speculated on.
    CompileTooLarge,
    /// Its code was discarded too often.
    DiscardLimit,
    /// The table of JIT entries of the process is full.
    NoEntrySlot,
    /// It is the top-level code of a script or of a module, which ran to its end.
    TopLevelCodeFinished,
    /// It was refused while frames still ran its discarded code, for one of the reasons above that does not persist.
    RefusedWhileDiscarding,
    /// A test asked for it.
    Requested,
}

impl RefusalReason {
    /// Whether the hint of the function keeps the refusal for its next run: only one for what its code is.
    pub fn persists(self) -> bool {
        // NB: Every reason is listed, so that a new one gets decided on here.
        match self {
            Self::NeverCompiled | Self::Unsupported | Self::Hinted => true,
            Self::CompileTooLarge
            | Self::DiscardLimit
            | Self::NoEntrySlot
            | Self::TopLevelCodeFinished
            | Self::RefusedWhileDiscarding
            | Self::Requested => false,
        }
    }
}

/// Whether instructions of `bytecode` start at all the given offsets. Sorts the offsets in place.
pub(crate) fn are_instruction_starts(bytecode: &[u8], offsets: &mut [u32]) -> bool {
    offsets.sort_unstable();
    let mut at = 0;
    for &pc in offsets.iter() {
        let pc = pc as usize;
        if pc >= bytecode.len() {
            return false;
        }
        while at < pc {
            match instruction_length_from_bytes(bytecode[at], bytecode, at) {
                Ok(length) if length > 0 => at += length,
                _ => return false,
            }
        }
        if at != pc {
            return false;
        }
    }
    true
}

pub const JIT_HINT_TABLE_ENTRIES: usize = 8192;
const WAYS: usize = 8;
const SET_COUNT: usize = JIT_HINT_TABLE_ENTRIES / WAYS;

/// Many functions never exit, but one handler can exit at a different site for each kind of event.
/// Share the space for older exits within a set. When a different way needs that space, the previous
/// owner still has its two most recent sites. The table needs no per-function allocations.
#[repr(C, align(64))]
#[derive(Clone, Copy, Default)]
struct HintSet {
    ways: [StoredHint; WAYS],
    owner: Option<usize>,
    older: [u32; EXTRA_EXIT_SITES],
}

impl HintSet {
    fn read(&self, way: usize) -> JitHint {
        let mut hint: JitHint = self.ways[way].with_site_capacity();
        if self.owner == Some(way) {
            hint.exit_sites[INLINE_EXIT_SITES..].copy_from_slice(&self.older);
        }
        hint
    }
}

const _: () = assert!(size_of::<HintSet>() * SET_COUNT == 192 * 1024);
const _: () = assert!(
    MAX_AGE as usize + 1 == WAYS,
    "the ages of a full set are the order of last use"
);
const _: () = assert!(
    SET_COUNT as u64 <= 1 << (u64::BITS - TAG_BITS),
    "the set of a key is in bits that its tag does not use"
);

/// A set-associative table of hints, of a fixed size, which it allocates when the first hint is written.
pub struct JitHintTable {
    sets: Option<Box<[HintSet]>>,
    /// How many entries hold a hint.
    in_use: usize,
    /// How many hints went to make room for others.
    evictions: u64,
}

/// The index of the set that the hint found by `key` is in: the low bits of the key.
fn set_index(key: u64) -> usize {
    usize::try_from(key % SET_COUNT as u64).expect("a set index fits")
}

/// The way of `set` that holds the hint found by `key`, if the set has it.
fn way_of(set: &[StoredHint], key: u64) -> Option<usize> {
    let tag = tag_of(key);
    set.iter().position(|entry| entry.tag() == tag)
}

impl JitHintTable {
    pub(crate) const fn new() -> Self {
        Self {
            sets: None,
            in_use: 0,
            evictions: 0,
        }
    }

    /// Notes that the hint at `way` of `set` was used: it gets the highest age, and the hints younger than it age by
    /// one. touch(), place() and remove() keep the ages of the hints of a set their order of last use: the hint used
    /// last has `MAX_AGE`, and the others follow without gaps, so that the hint used the longest time ago has the
    /// lowest age, and an empty way, with age 0, has an age below all of them (see `ages_are_order_of_use()`).
    fn touch(set: &mut [StoredHint], way: usize) {
        let age = set[way].age();
        for (index, entry) in set.iter_mut().enumerate() {
            if index == way {
                entry.set_age(MAX_AGE);
            } else if entry.tag() != 0 && entry.age() > age {
                entry.set_age(entry.age() - 1);
            }
        }
    }

    /// Puts `hint` at `way` of `set`, in place of the hint there or in an empty way, as the hint used last.
    fn place(bucket: &mut HintSet, way: usize, mut hint: JitHint) {
        if hint.exit_sites[INLINE_EXIT_SITES] != 0 {
            bucket.older.copy_from_slice(&hint.exit_sites[INLINE_EXIT_SITES..]);
            bucket.owner = Some(way);
        } else if bucket.owner == Some(way) {
            bucket.owner = None;
        }
        let set = &mut bucket.ways;
        // NB: The hint takes the age of the one it replaces, so that touch() keeps the order of the others.
        hint.set_age(set[way].age());
        set[way] = hint.with_site_capacity();
        Self::touch(set, way);
    }

    /// Empties `way` of `set`. The hints used before it age by one, so that the ages stay without gaps.
    fn remove(bucket: &mut HintSet, way: usize) {
        if bucket.owner == Some(way) {
            bucket.owner = None;
        }
        let set = &mut bucket.ways;
        let age = set[way].age();
        set[way] = StoredHint::default();
        for entry in set.iter_mut() {
            if entry.tag() != 0 && entry.age() < age {
                entry.set_age(entry.age() + 1);
            }
        }
    }

    /// Whether the ages of the hints of `set` are their order of last use (see `touch()`).
    #[cfg(test)]
    fn ages_are_order_of_use(set: &[StoredHint]) -> bool {
        let mut ages = set
            .iter()
            .filter(|entry| entry.tag() != 0)
            .map(StoredHint::age)
            .collect::<Vec<_>>();
        ages.sort_unstable();
        let lowest = (MAX_AGE + 1).checked_sub(u16::try_from(ages.len()).expect("a set has few ways"));
        lowest.is_some_and(|lowest| ages.into_iter().eq(lowest..=MAX_AGE))
    }

    /// The hint found by `key`, if the table has it.
    pub fn find(&mut self, key: u64) -> Option<JitHint> {
        let set = &mut self.sets.as_deref_mut()?[set_index(key)];
        let way = way_of(&set.ways, key)?;
        Self::touch(&mut set.ways, way);
        Some(set.read(way))
    }

    /// Updates the hint found by `key`, starting from an empty one if the table has none, and keeps it if it changes
    /// something with a tier-up threshold of `threshold`. A hint that changes nothing is dropped. When the set of the
    /// key is full, a hint of a function that never got code goes first, and of those that got code, the one used the
    /// longest time ago. Returns whether the table keeps the hint.
    pub fn update(&mut self, key: u64, threshold: u32, update: impl FnOnce(&mut JitHint)) -> bool {
        let index = set_index(key);
        let existing = self.sets.as_deref().and_then(|sets| {
            let set = &sets[index];
            way_of(&set.ways, key).map(|way| (way, set.read(way)))
        });
        let mut hint = existing.map_or_else(|| JitHint::new(key), |(_, hint)| hint);
        update(&mut hint);
        if !hint.changes_something(threshold) {
            if let Some((way, _)) = existing {
                Self::remove(&mut self.sets.as_deref_mut().expect("the table has memory")[index], way);
                self.in_use -= 1;
            }
            return false;
        }
        let set = &mut self
            .sets
            .get_or_insert_with(|| vec![HintSet::default(); SET_COUNT].into_boxed_slice())[index];
        let way = match existing {
            Some((way, _)) => way,
            None => {
                let set = &set.ways;
                let way = (0..WAYS)
                    .min_by_key(|&way| (set[way].tag() != 0, set[way].compiled(), set[way].age()))
                    .expect("a set has ways");
                if set[way].tag() == 0 {
                    self.in_use += 1;
                } else {
                    self.evictions += 1;
                }
                way
            }
        };
        Self::place(set, way, hint);
        true
    }

    /// Drops every hint, and the memory of the table.
    pub fn clear(&mut self) {
        self.sets = None;
        self.in_use = 0;
    }

    /// How many entries of the table hold a hint.
    pub fn in_use(&self) -> usize {
        self.in_use
    }

    /// How many hints went to make room for others.
    pub fn evictions(&self) -> u64 {
        self.evictions
    }
}

/// The table of hints of the process. Threads that run scripts each lock it briefly when they read or write a hint.
///
/// NB: The table takes 192 KiB once the first hint is written, and no memory before. Every key holds the
///     partition of the HTTP cache that the script was fetched in, and keys are hashed with keys that are random in
///     each process, so a key of one site finds a hint written for another only as any key finds the hint of another
///     function: when the set and the tag match by chance (see `JitHint::fits()`), never in a way that a page can
///     choose. The embedder clears the table with its HTTP memory cache, after which functions that keep running
///     write hints again, as pages that keep running fill the HTTP cache again. The table is never written to disk,
///     and it holds no pointers: only parts of keys, counts, flags, bytecode offsets, exit kinds and feedback bits.
///     Hints can only change when a function is compiled and which speculations its code makes, never what a program
///     computes.
static TABLE: Mutex<JitHintTable> = Mutex::new(JitHintTable::new());

pub fn table() -> MutexGuard<'static, JitHintTable> {
    TABLE.lock().expect("nothing panics with the JIT hints")
}

/// The keys of the hashes that hints are found by, random in each process, so that which inputs have the same hash
/// cannot be known outside it.
fn hash_keys() -> &'static RandomState {
    static KEYS: OnceLock<RandomState> = OnceLock::new();
    KEYS.get_or_init(RandomState::new)
}

/// What the hints of the functions of a script are found by, from the partition of the embedder's HTTP cache that the
/// script was fetched in and a fingerprint of its content. Never 0, which stands for a script without hints.
pub fn script_key(partition: &[u8], content_fingerprint: &[u8]) -> u64 {
    let mut hasher = hash_keys().build_hasher();
    hasher.write_usize(partition.len());
    hasher.write(partition);
    hasher.write_usize(content_fingerprint.len());
    hasher.write(content_fingerprint);
    hasher.finish().max(1)
}

/// What the hint of the function at `row` of the script with the key `script_key` is found by. The length of the
/// function's bytecode is part of it, so that other bytecode for the same function, like that of another version of
/// the compiler, has another key.
pub fn function_key(script_key: u64, row: FunctionRow, bytecode_length: u32) -> u64 {
    let mut hasher = hash_keys().build_hasher();
    hasher.write_u64(script_key);
    hasher.write_u32(row.0);
    hasher.write_u32(bytecode_length);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    const THRESHOLD: u32 = 400;
    const WARMUP: u32 = 8;

    /// Keys in one set, each with its own tag.
    fn key_in_set(index: u64) -> u64 {
        7 + ((index + 1) << (u64::BITS - TAG_BITS))
    }

    fn compiled(hint: &mut JitHint) {
        hint.note_compiled(1);
    }

    fn set_of_keys_in_set(table: &JitHintTable) -> &[StoredHint] {
        &table.sets.as_ref().expect("the table has memory")[set_index(key_in_set(0))].ways
    }

    #[test]
    fn removing_a_hint_keeps_the_order_of_the_others() {
        let mut table = JitHintTable::new();
        for index in 0..WAYS as u64 {
            table.update(key_in_set(index), THRESHOLD, compiled);
        }
        for index in 0..WAYS as u64 - 1 {
            assert!(table.find(key_in_set(index)).is_some());
        }
        assert!(!table.update(key_in_set(3), THRESHOLD, JitHint::forget));
        assert!(JitHintTable::ages_are_order_of_use(set_of_keys_in_set(&table)));
        table.update(key_in_set(8), THRESHOLD, compiled);
        table.update(key_in_set(9), THRESHOLD, compiled);
        assert_eq!(
            table.find(key_in_set(7)),
            None,
            "the hint used the longest time ago goes"
        );
        assert!(table.find(key_in_set(0)).is_some());
        assert!(JitHintTable::ages_are_order_of_use(set_of_keys_in_set(&table)));
    }

    #[test]
    fn the_ages_of_a_set_stay_its_order_of_use() {
        let mut table = JitHintTable::new();
        // NB: A fixed sequence of pseudo-random steps, on 12 keys in one set of 8 ways.
        let mut state = 0x2545_f491_u32;
        for _ in 0..10_000 {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let key = key_in_set(u64::from(state % 12));
            match (state >> 8) % 4 {
                0 => {
                    table.update(key, THRESHOLD, compiled);
                }
                1 => {
                    table.update(key, THRESHOLD, |hint| hint.add_exit_site(1, 1));
                }
                2 => {
                    table.update(key, THRESHOLD, JitHint::forget);
                }
                _ => {
                    table.find(key);
                }
            }
            if table.sets.is_some() {
                assert!(JitHintTable::ages_are_order_of_use(set_of_keys_in_set(&table)));
            }
        }
    }

    #[test]
    fn a_written_hint_is_found() {
        let mut table = JitHintTable::new();
        assert_eq!(table.find(5), None);
        assert!(table.sets.is_none(), "a table without hints takes no memory");
        assert!(table.update(5, THRESHOLD, |hint| {
            hint.note_compiled(25);
            hint.add_exit_site(12, 7);
        }));
        let hint = table.find(5).expect("the hint is there");
        assert!(hint.compiled());
        assert!(!hint.refused());
        assert_eq!(hint.stable_count(), 25);
        assert_eq!(hint.exit_sites().collect::<Vec<_>>(), [(12, 7)]);
        assert_eq!(table.find(6), None);
        assert_eq!(table.in_use(), 1);
        table.clear();
        assert_eq!(table.find(5), None);
        assert!(table.sets.is_none());
        assert_eq!(table.in_use(), 0);
    }

    #[test]
    fn a_full_set_forgets_hints_of_functions_without_code_first_then_the_least_recently_used() {
        let mut table = JitHintTable::new();
        for index in 0..WAYS as u64 {
            table.update(key_in_set(index), THRESHOLD, compiled);
        }
        for index in [3, 0, 5, 1, 7, 2, 6, 4] {
            assert!(table.find(key_in_set(index)).is_some());
        }
        for (new, gone) in [(8, 3), (9, 0), (10, 5)] {
            table.update(key_in_set(new), THRESHOLD, compiled);
            assert_eq!(table.find(key_in_set(gone)), None);
        }
        assert_eq!(table.evictions(), 3);
        assert_eq!(table.in_use(), WAYS);

        // NB: The hint of the refused function was used last, and goes anyway.
        table.update(key_in_set(11), THRESHOLD, JitHint::set_refused);
        assert!(table.find(key_in_set(11)).is_some());
        table.update(key_in_set(12), THRESHOLD, compiled);
        assert_eq!(table.find(key_in_set(11)), None);
        assert!(table.find(key_in_set(7)).is_some());
    }

    #[test]
    fn replacing_a_hint_of_a_function_without_code_keeps_the_order_of_the_others() {
        let mut table = JitHintTable::new();
        for index in 0..WAYS as u64 {
            if index == 3 {
                table.update(key_in_set(index), THRESHOLD, |hint| hint.add_exit_site(1, 1));
            } else {
                table.update(key_in_set(index), THRESHOLD, compiled);
            }
        }
        assert!(table.find(key_in_set(3)).is_some());
        table.update(key_in_set(8), THRESHOLD, compiled);
        assert_eq!(table.find(key_in_set(3)), None, "the hint without code goes first");
        let set = &table.sets.as_ref().expect("the table has memory")[set_index(key_in_set(0))].ways;
        let mut ages = set.iter().map(StoredHint::age).collect::<Vec<_>>();
        ages.sort_unstable();
        assert_eq!(
            ages,
            (0..=MAX_AGE).collect::<Vec<_>>(),
            "the ages are the order of last use"
        );
    }

    #[test]
    fn sharing_the_older_sites_keeps_the_latest_exits_of_each_function() {
        let mut table = JitHintTable::new();
        let a = key_in_set(0);
        let b = key_in_set(1);
        table.update(a, THRESHOLD, |hint| {
            for pc in 1..=4 {
                hint.add_exit_site(pc, 1);
            }
            hint.set_seen(1, 1, 42);
            hint.set_seen(4, 1, 7);
        });
        table.update(b, THRESHOLD, |hint| hint.add_exit_site(5, 2));
        assert_eq!(table.find(a).unwrap().seen(1, 1), 42);
        table.update(b, THRESHOLD, |hint| {
            hint.add_exit_site(6, 2);
            hint.add_exit_site(7, 2);
        });
        let first = table.find(a).unwrap();
        assert_eq!(first.exit_sites().collect::<Vec<_>>(), [(3, 1), (4, 1)]);
        assert_eq!(first.seen(4, 1), 7);
        assert_eq!(
            table.find(b).unwrap().exit_sites().collect::<Vec<_>>(),
            [(5, 2), (6, 2), (7, 2)]
        );
        table.update(b, THRESHOLD, JitHint::forget);
        table.update(b, THRESHOLD, compiled);
        assert_eq!(table.find(b).unwrap().exit_sites().count(), 0);
    }

    #[test]
    fn replacing_a_way_drops_its_older_sites() {
        let mut table = JitHintTable::new();
        table.update(key_in_set(0), THRESHOLD, |hint| {
            for pc in 1..=4 {
                hint.add_exit_site(pc, 1);
            }
        });
        for i in 1..=WAYS {
            table.update(key_in_set(i as u64), THRESHOLD, compiled);
        }
        assert_eq!(table.evictions(), 1);
        assert!(table.find(key_in_set(0)).is_none());
        assert_eq!(table.find(key_in_set(WAYS as u64)).unwrap().exit_sites().count(), 0);
    }

    #[test]
    fn exit_sites_keep_the_ones_last_added() {
        let mut hint = JitHint::new(1);
        let count = MAX_EXIT_SITES as u32;
        for pc in 0..count {
            hint.add_exit_site(pc, 1);
        }
        hint.add_exit_site(0, 1);
        hint.add_exit_site(count, 1);
        let expected = (1..=count).map(|pc| (pc, 1)).collect::<Vec<_>>();
        assert_eq!(hint.exit_sites().collect::<Vec<_>>(), expected);
        hint.add_exit_site(MAX_EXIT_SITE_PC + 1, 1);
        hint.add_exit_site(1, 31);
        assert_eq!(
            hint.exit_sites().collect::<Vec<_>>(),
            expected,
            "a hint keeps no site past its offsets or kinds"
        );
    }

    #[test]
    fn what_an_exit_site_saw_moves_with_it() {
        let mut hint = JitHint::new(1);
        hint.add_exit_site(12, 7);
        hint.add_exit_site(MAX_EXIT_SITE_PC, 16);
        hint.set_seen(12, 7, 0xa5);
        hint.set_seen(MAX_EXIT_SITE_PC, 16, 0xff);
        assert_eq!(hint.seen(12, 7), 0xa5);
        assert_eq!(hint.seen(12, 3), 0, "a site is the offset and the kind");
        assert_eq!(hint.exit_sites().collect::<Vec<_>>(), [(12, 7), (MAX_EXIT_SITE_PC, 16)]);
        for pc in 0..(MAX_EXIT_SITES as u32 - 1) {
            hint.add_exit_site(pc, 1);
        }
        assert_eq!(hint.seen(12, 7), 0, "the oldest site goes");
        assert_eq!(hint.seen(MAX_EXIT_SITE_PC, 16), 0xff);
    }

    #[test]
    fn keys_tell_partitions_content_rows_and_bytecode_apart() {
        let script = script_key(b"https://a.example", &[1; 32]);
        assert_eq!(script, script_key(b"https://a.example", &[1; 32]));
        assert_ne!(script, script_key(b"https://b.example", &[1; 32]));
        assert_ne!(script, script_key(b"https://a.example", &[2; 32]));
        let function = function_key(script, FunctionRow(3), 40);
        assert_eq!(function, function_key(script, FunctionRow(3), 40));
        assert_ne!(function, function_key(script, FunctionRow(4), 40));
        assert_ne!(function, function_key(script, FunctionRow(3), 41));
    }

    #[test]
    fn a_hint_that_compiles_too_early_corrects_itself() {
        let mut hint = JitHint::new(1);
        hint.note_compiled(20);
        assert_eq!(hint.first_compile_after(8, THRESHOLD), 30);
        assert_eq!(hint.first_compile_after(50, THRESHOLD), 50, "not before the warm-up");

        // NB: The floor is kept in steps of `COMPILE_FLOOR_UNIT` invocations, rounded up.
        hint.note_discard_of_early_code(30, THRESHOLD);
        assert_eq!(hint.first_compile_after(8, THRESHOLD), 132);
        assert_eq!(hint.stable_count(), 20, "the floor is kept apart from the stable count");

        for _ in 0..10 {
            hint.note_discard_of_early_code(hint.first_compile_after(WARMUP, THRESHOLD), THRESHOLD);
        }
        assert_eq!(
            hint.first_compile_after(8, THRESHOLD),
            THRESHOLD,
            "never later than the threshold"
        );

        let mut hint = JitHint::new(1);
        hint.note_compiled(5000);
        assert_eq!(hint.stable_count(), MAX_STABLE_COUNT, "the count saturates");
        assert_eq!(hint.first_compile_after(8, 4000), 4000);
        assert!(!hint.changes_something(4000));
    }

    #[test]
    fn a_discard_moves_the_compile_point_the_code_used() {
        let mut hint = JitHint::new(1);
        hint.note_compiled(20);
        assert_eq!(
            hint.first_compile_after(250, THRESHOLD),
            250,
            "the warm-up holds the compile"
        );
        hint.note_discard_of_early_code(250, THRESHOLD);
        assert_eq!(hint.first_compile_after(250, THRESHOLD), 352);

        let mut hint = JitHint::new(1);
        hint.note_compiled(20);
        hint.note_discard_of_early_code(30, THRESHOLD);
        hint.note_discard_of_early_code(30, THRESHOLD);
        assert_eq!(
            hint.first_compile_after(WARMUP, THRESHOLD),
            132,
            "two executables that compiled at the same point move the hint once"
        );
        hint.note_discard_of_early_code(132, THRESHOLD);
        assert_eq!(hint.first_compile_after(WARMUP, THRESHOLD), 232);
    }

    #[test]
    fn a_compile_that_started_without_the_hint_keeps_its_floor() {
        let mut hint = JitHint::new(1);
        hint.note_compiled(20);
        hint.note_discard_of_early_code(30, THRESHOLD);
        hint.note_compiled(20);
        assert_eq!(hint.first_compile_after(WARMUP, THRESHOLD), 132);
        hint.note_compiled(200);
        assert_eq!(
            hint.first_compile_after(WARMUP, THRESHOLD),
            210,
            "feedback that settled later moves the compile past the floor"
        );
    }

    #[test]
    fn a_floor_that_does_not_fit_stops_early_compiles() {
        const COST: i32 = 100;
        const LARGE_THRESHOLD: u32 = 4000;
        let regular = LARGE_THRESHOLD as i32 * COST;
        let mut hint = JitHint::new(1);
        hint.note_compiled(20);
        hint.note_discard_of_early_code(MAX_COMPILE_FLOOR - 100, LARGE_THRESHOLD);
        assert_eq!(hint.compile_floor(), MAX_COMPILE_FLOOR, "the largest floor that fits");
        hint.note_discard_of_early_code(MAX_COMPILE_FLOOR, LARGE_THRESHOLD);
        assert_eq!(hint.compile_floor(), u32::MAX, "a floor that does not fit saturates");
        assert_eq!(hint.first_compile_after(WARMUP, LARGE_THRESHOLD), LARGE_THRESHOLD);
        assert_eq!(
            hint.profiling_budget(WARMUP, 16, LARGE_THRESHOLD, regular, COST),
            regular
        );
        assert_eq!(
            hint.profiling_budget(WARMUP, 16, LARGE_THRESHOLD, 25 * COST, COST),
            25 * COST,
            "also a random part of the threshold"
        );

        hint.note_compiled(20);
        hint.note_discard_of_early_code(30, LARGE_THRESHOLD);
        assert_eq!(hint.compile_floor(), u32::MAX, "and stays");
        assert_eq!(
            hint.profiling_budget(WARMUP, 16, LARGE_THRESHOLD, regular, COST),
            regular
        );
        let mut table = JitHintTable::new();
        assert!(table.update(5, LARGE_THRESHOLD, |stored| *stored = hint));
        assert_eq!(table.find(5).map(|stored| stored.compile_floor()), Some(u32::MAX));
    }

    #[test]
    fn a_floor_at_the_threshold_is_kept() {
        let mut table = JitHintTable::new();
        assert!(table.update(5, THRESHOLD, |hint| {
            hint.note_compiled(20);
            hint.note_discard_of_early_code(THRESHOLD, THRESHOLD);
        }));
        assert!(
            table.update(5, THRESHOLD, |hint| hint.note_compiled(20)),
            "so that a later stable count does not compile early again"
        );
        assert_eq!(
            table.find(5).map(|hint| hint.first_compile_after(WARMUP, THRESHOLD)),
            Some(THRESHOLD)
        );
    }

    #[test]
    fn the_first_code_keeps_a_bad_shape_site_from_a_hint() {
        for cache_size in [0, 1, 4, u8::MAX] {
            assert!(
                keeps_shape_exit(None, 0, cache_size),
                "whatever the cache learned before the first compile"
            );
        }
        assert!(
            keeps_shape_exit(Some(1), 0, 1),
            "later code, while the cache did not grow"
        );
        assert!(keeps_shape_exit(Some(1), 0, 0));
        assert!(!keeps_shape_exit(Some(1), 0, 2), "nor once it grew");
        assert!(
            keeps_shape_exit(Some(u8::MAX), 0, u8::MAX),
            "a megamorphic cache grows no more"
        );
    }

    #[test]
    fn a_shape_check_waits_for_more_shapes_than_the_last_failed_check() {
        assert!(keeps_shape_exit(None, 2, 3));
        assert!(keeps_shape_exit(Some(1), 2, 2));
        assert!(!keeps_shape_exit(Some(1), 2, 3));
        assert!(keeps_shape_exit(Some(3), 2, 3));
        assert!(!keeps_shape_exit(Some(3), 2, 4));
    }

    #[test]
    fn spending_counts_across_a_replaced_budget() {
        const COST: i32 = 100;
        // NB: A hint gave 30 invocations, of which 20 went before the feedback changed.
        assert_eq!(spent_of_budgets(0, Some(30 * COST), 10 * COST), 20 * COST);
        // NB: The budget ran out, and a budget of 400 invocations replaced it, of which 10 went.
        let spent_before = spent_of_budgets(0, Some(30 * COST), 0);
        assert_eq!(spent_of_budgets(spent_before, Some(400 * COST), 390 * COST), 40 * COST);
        assert_eq!(
            spent_of_budgets(spent_before, None, 5 * COST),
            30 * COST,
            "nothing counts while a compile is queued"
        );
        assert_eq!(
            spent_of_budgets(0, Some(30 * COST), -2 * COST),
            32 * COST,
            "a budget can run past 0"
        );
    }

    #[test]
    fn only_refusals_for_what_the_code_is_are_kept() {
        for reason in [
            RefusalReason::NeverCompiled,
            RefusalReason::Unsupported,
            RefusalReason::Hinted,
        ] {
            assert!(reason.persists(), "{reason:?}");
        }
        for reason in [
            RefusalReason::CompileTooLarge,
            RefusalReason::DiscardLimit,
            RefusalReason::NoEntrySlot,
            RefusalReason::TopLevelCodeFinished,
            RefusalReason::RefusedWhileDiscarding,
            RefusalReason::Requested,
        ] {
            assert!(!reason.persists(), "{reason:?}");
        }
    }

    #[test]
    fn a_boosted_call_can_collect_feedback_before_the_hinted_compile() {
        const COST: i32 = 100;
        let regular = THRESHOLD as i32 * COST;
        let mut hint = JitHint::new(1);
        hint.note_compiled(0);
        assert_eq!(hint.profiling_budget(WARMUP, 16, THRESHOLD, regular, COST), 17 * COST);
        assert_eq!(hint.profiling_budget(WARMUP, 1, THRESHOLD, regular, COST), 10 * COST);
        assert_eq!(
            hint.profiling_budget(WARMUP, u32::MAX, THRESHOLD, regular, COST),
            regular
        );
    }

    #[test]
    fn a_hint_only_makes_the_profiling_budget_smaller() {
        const COST: i32 = 100;
        let regular = THRESHOLD as i32 * COST;
        let mut hint = JitHint::new(1);
        hint.note_compiled(20);
        assert_eq!(hint.profiling_budget(WARMUP, 16, THRESHOLD, regular, COST), 30 * COST);
        assert_eq!(
            hint.profiling_budget(WARMUP, 16, THRESHOLD, 25 * COST, COST),
            25 * COST,
            "a random part of the threshold that is smaller stays"
        );
    }

    #[test]
    fn a_compile_is_early_only_before_the_budget_without_the_hint() {
        const COST: i64 = 100;
        let unhinted = Some(THRESHOLD as i32 * COST as i32);
        assert_eq!(early_compile_point(true, 30 * COST, unhinted, COST as i32), Some(30));
        assert_eq!(
            early_compile_point(true, i64::from(THRESHOLD) * COST, unhinted, COST as i32),
            None,
            "a compile at the threshold, like a retry after code that was not installed, is not early"
        );
        assert_eq!(
            early_compile_point(true, 30 * COST, None, COST as i32),
            None,
            "nor is one without a hint"
        );
        assert_eq!(
            early_compile_point(false, 30 * COST, unhinted, COST as i32),
            None,
            "nor is code compiled again after a discard"
        );
    }

    #[test]
    fn only_a_failed_speculation_moves_the_floor() {
        assert_eq!(discarded_early_compile_point(Some(30), true, false), Some(30));
        assert_eq!(
            discarded_early_compile_point(Some(30), false, false),
            None,
            "a discard that learned no exit site"
        );
        assert_eq!(
            discarded_early_compile_point(Some(30), true, true),
            None,
            "a discard while a debugger is attached"
        );
        assert_eq!(
            discarded_early_compile_point(None, true, false),
            None,
            "code that was not compiled early"
        );
    }

    #[test]
    fn a_forgotten_hint_keeps_only_its_entry() {
        let mut table = JitHintTable::new();
        table.update(5, THRESHOLD, |hint| {
            hint.note_compiled(20);
            hint.add_exit_site(12, 7);
        });
        assert!(table.update(5, THRESHOLD, |hint| {
            hint.forget();
            hint.add_exit_site(3, 1);
        }));
        let hint = table.find(5).expect("the entry is kept");
        assert!(!hint.compiled());
        assert_eq!(hint.exit_sites().collect::<Vec<_>>(), [(3, 1)]);
    }

    #[test]
    fn only_hints_that_change_something_are_kept() {
        let mut table = JitHintTable::new();
        assert!(!table.update(5, THRESHOLD, |_| {}), "an empty hint changes nothing");
        assert!(
            !table.update(5, THRESHOLD, |hint| hint.note_compiled(390)),
            "nor does one of a function that compiles at the threshold anyway"
        );
        assert!(table.sets.is_none(), "a hint that is not kept takes no memory");

        assert!(table.update(5, THRESHOLD, |hint| hint.note_compiled(389)));
        assert!(
            !table.update(5, THRESHOLD, |hint| hint.note_compiled(390)),
            "a hint that stops changing anything goes"
        );
        assert_eq!(table.find(5), None);
        assert_eq!(table.in_use(), 0);

        let updates: [fn(&mut JitHint); 4] = [
            JitHint::set_refused,
            |hint| hint.add_exit_site(12, 7),
            |hint| {
                hint.note_compiled(20);
                hint.note_discard_of_early_code(30, THRESHOLD);
            },
            |hint| {
                hint.note_compiled(390);
                hint.note_megamorphic_cache(3);
            },
        ];
        for update in updates {
            assert!(JitHintTable::new().update(5, THRESHOLD, update));
        }
    }

    #[test]
    fn a_hint_of_another_function_does_not_fit() {
        let mut hint = JitHint::new(1);
        hint.add_exit_site(0, 7);
        hint.note_megamorphic_cache(3);
        let known_kind = |kind| kind == 7;
        assert!(hint.fits(&[0], known_kind, 4));
        assert!(!hint.fits(&[], known_kind, 4), "a function without the exit site");
        assert!(!hint.fits(&[0], |_| false, 4), "an unknown exit kind");
        assert!(
            !hint.fits(&[0], known_kind, 3),
            "a function without the megamorphic cache"
        );
    }

    #[test]
    fn megamorphic_caches_are_capped_and_kept_by_a_discard_of_early_code() {
        let mut hint = JitHint::new(1);
        hint.note_megamorphic_cache(0);
        hint.note_megamorphic_cache(MAX_MEGAMORPHIC_CACHES - 1);
        hint.note_megamorphic_cache(MAX_MEGAMORPHIC_CACHES);
        assert_eq!(
            hint.megamorphic_caches().collect::<Vec<_>>(),
            [0, MAX_MEGAMORPHIC_CACHES - 1]
        );
        hint.note_discard_of_early_code(30, THRESHOLD);
        assert_eq!(
            hint.megamorphic_caches().collect::<Vec<_>>(),
            [0, MAX_MEGAMORPHIC_CACHES - 1]
        );
    }
}
