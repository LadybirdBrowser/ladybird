/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Interpreter feedback consumed by the optimizing JIT.
//!
//! Every instruction that collects feedback carries one slot index per feedback kind it records, and each kind has
//! its own index space in `ExecutableFeedback`. Instructions with a property lookup cache record their value feedback
//! in the slot of their cache instead, which spares them an index.
//!
//! Slot indices are encoded as u16. An executable with more sites of one kind than there are slots shares the last slot
//! between the remaining sites, which only merges their feedback (see `operand::UNCACHED_SITE`).

use core::cell::{Cell, OnceCell};
use core::ops::Deref;

use crate::gc::primitive_storage::{OwnedPrimitiveStorage, ZeroFillNewBytes};
use crate::gc::sweep::Sweep;
use crate::gc::weak::SweptAfterCollection;
use crate::layout::cell::{CellHeader, Gc};
use crate::layout::executable::{CALL_CACHE_EMPTY_CALLEE, CallCache};
pub use crate::layout::feedback::*;
use crate::layout::object::Object;
use crate::layout::shape::Shape;
use crate::layout::value::Value;
use crate::runtime::ecmascript_function_object::as_ecmascript_function_object;

/// How many feedback slots of each kind an executable's bytecode indexes into.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct FeedbackSlotCounts {
    pub arith: u16,
    pub value: u16,
    pub call: u16,
    pub keyed: u16,
}

/// The `count` elements of type T at `offset` in `storage`.
fn array_in<T>(storage: Option<&OwnedPrimitiveStorage>, offset: usize, count: usize) -> &[T] {
    let Some(storage) = storage else {
        return &[];
    };
    // SAFETY: The feedback laid out `count` initialized elements of type T, aligned for T, at `offset` in the storage,
    //         which lives as long as the feedback. Its elements are cells, which allow shared mutation.
    unsafe { ak::slice_from_raw_parts(storage.data().add(offset).cast::<T>(), count) }
}

/// Where in the cage the interpreter finds the array at `offset` in `storage`, or 0 if there is none.
fn cage_offset_in(storage: Option<&OwnedPrimitiveStorage>, offset: usize) -> u64 {
    storage.map_or(0, |storage| (storage.offset() + offset) as u64)
}

fn allocate_feedback_storage(size: usize) -> Option<OwnedPrimitiveStorage> {
    // NB: No arith feedback, no call targets, no keyed feedback and no value feedback are all zero bytes.
    (size != 0).then(|| {
        OwnedPrimitiveStorage::allocate(size, ZeroFillNewBytes::Yes)
            .expect("there is memory for the feedback of an executable")
    })
}

/// The feedback of one executable, one array per kind, indexed by the slot indices of its instructions. The arrays
/// live in primitive storage, outside the GC heap, and hold no pointers: anything may overwrite what is there.
///
/// Executables that warm up or that the JIT never compiles only run the profiling handlers of calls, returns and loop
/// back edges, which write arith and call feedback, and slow paths record keyed and value feedback for them. The value
/// buckets, which only the profiling tier writes, are made when the executable moves to it (see
/// `ensure_value_buckets()`), as most executables never get that warm. Until then, slow paths record values right into
/// the value feedback.
pub struct ExecutableFeedback {
    /// The arith feedback, the call feedback, the keyed feedback, the value feedback, then the value feedback of the
    /// sites of the property lookup caches.
    storage: Option<OwnedPrimitiveStorage>,
    counts: FeedbackSlotCounts,
    property_lookup_cache_count: u32,
    /// The value buckets of the sites of the property lookup caches, the last one first, then the other value buckets,
    /// once the profiling tier needs them. The interpreter finds both kinds from the start of the others.
    value_bucket_storage: OnceCell<OwnedPrimitiveStorage>,
    /// The call cache of each call site, which `ExecutableHead::call_caches` points at. They hold pointers that the
    /// interpreter and the runtime trust, so they are not in the primitive storage.
    call_caches: Box<[CallCache]>,
    /// The last string or symbol key seen at each site with keyed feedback, which is not in the primitive storage
    /// either. Weak: cleared when the key dies.
    last_keys: Box<[LastKey]>,
}

const _: () = assert!(size_of::<ExecutableFeedback>() == 128);

/// The last string or symbol key seen at a site, if it is still alive.
struct LastKey(Cell<Option<Gc<CellHeader>>>);

// SAFETY: ExecutableFeedback::remove_dead_cells() clears the references to dead cells after each collection.
unsafe impl SweptAfterCollection for LastKey {}

// SAFETY: ExecutableFeedback::remove_dead_cells() clears the references to dead cells after each collection.
unsafe impl SweptAfterCollection for CallCache {}

impl ExecutableFeedback {
    /// Where the call feedback starts in the storage.
    fn call_offset(&self) -> usize {
        const _: () = assert!(align_of::<CallFeedback>() <= 8);
        (self.counts.arith as usize).next_multiple_of(8)
    }

    /// Where the value buckets of the sites without a property lookup cache start in their storage.
    fn value_buckets_offset(&self) -> usize {
        size_of::<Cell<u64>>() * self.property_lookup_cache_count as usize
    }

    /// Where the keyed feedback starts in the storage.
    fn keyed_offset(&self) -> usize {
        const _: () = assert!(align_of::<KeyedFeedback>() <= 8);
        self.call_offset() + size_of::<CallFeedback>() * self.counts.call as usize
    }

    /// Where the value feedback starts in the storage.
    fn value_offset(&self) -> usize {
        self.keyed_offset() + size_of::<KeyedFeedback>() * self.counts.keyed as usize
    }

    /// Where the value feedback of the sites of the property lookup caches starts in the storage.
    fn cache_value_offset(&self) -> usize {
        self.value_offset() + size_of::<Cell<u16>>() * self.counts.value as usize
    }

    fn value_buckets_storage(&self) -> Option<&OwnedPrimitiveStorage> {
        self.value_bucket_storage.get()
    }

    fn value_bucket_count(&self) -> usize {
        self.counts.value as usize + self.property_lookup_cache_count as usize
    }

    pub fn arith(&self) -> &[Cell<u8>] {
        array_in(self.storage.as_ref(), 0, self.counts.arith as usize)
    }

    pub fn call(&self) -> &[CallFeedback] {
        array_in(self.storage.as_ref(), self.call_offset(), self.counts.call as usize)
    }

    /// The call site with call feedback slot `slot`.
    pub fn call_site(&self, slot: u16) -> CallSite<'_> {
        CallSite {
            feedback: &self.call()[usize::from(slot)],
            cache: &self.call_caches[usize::from(slot)],
        }
    }

    pub fn call_sites(&self) -> impl ExactSizeIterator<Item = CallSite<'_>> {
        self.call()
            .iter()
            .zip(&self.call_caches)
            .map(|(feedback, cache)| CallSite { feedback, cache })
    }

    /// Whether the value buckets exist, which the profiling tier writes. Executables without value feedback slots and
    /// property lookup caches need none, so they count as having them.
    pub fn has_value_buckets(&self) -> bool {
        self.value_bucket_count() == 0 || self.value_bucket_storage.get().is_some()
    }

    /// One bucket per value feedback slot, see `value_feedback`. Empty while there are none.
    pub fn value_buckets(&self) -> &[Cell<u64>] {
        if !self.has_value_buckets() {
            return &[];
        }
        array_in(
            self.value_buckets_storage(),
            self.value_buckets_offset(),
            self.counts.value as usize,
        )
    }

    /// The value bucket of the site of property lookup cache `cache`. There have to be value buckets.
    pub fn cache_value_bucket(&self, cache: u32) -> &Cell<u64> {
        let buckets = self.cache_value_buckets();
        &buckets[buckets.len() - 1 - cache as usize]
    }

    /// One value bucket per property lookup cache, the last one first. Empty while there are none.
    fn cache_value_buckets(&self) -> &[Cell<u64>] {
        if !self.has_value_buckets() {
            return &[];
        }
        array_in(
            self.value_buckets_storage(),
            0,
            self.property_lookup_cache_count as usize,
        )
    }

    pub fn keyed(&self) -> &[KeyedFeedback] {
        array_in(self.storage.as_ref(), self.keyed_offset(), self.counts.keyed as usize)
    }

    /// The property access with keyed feedback slot `slot`.
    pub fn keyed_site(&self, slot: u16) -> KeyedSite<'_> {
        KeyedSite {
            feedback: &self.keyed()[usize::from(slot)],
            last_key: &self.last_keys[usize::from(slot)].0,
        }
    }

    pub fn keyed_sites(&self) -> impl ExactSizeIterator<Item = KeyedSite<'_>> {
        self.keyed()
            .iter()
            .zip(&self.last_keys)
            .map(|(feedback, last_key)| KeyedSite {
                feedback,
                last_key: &last_key.0,
            })
    }

    /// The value feedback, one per value feedback slot.
    pub fn value(&self) -> &[Cell<u16>] {
        array_in(self.storage.as_ref(), self.value_offset(), self.counts.value as usize)
    }

    /// The value feedback of the sites of the property lookup caches, indexed like the caches.
    pub fn cache_value(&self) -> &[Cell<u16>] {
        array_in(
            self.storage.as_ref(),
            self.cache_value_offset(),
            self.property_lookup_cache_count as usize,
        )
    }

    /// Records `value` for value feedback slot `slot`: in its bucket once there are buckets, and right into its value
    /// feedback before.
    pub fn record_value(&self, slot: usize, value: u64) {
        if self.has_value_buckets() {
            self.value_buckets()[slot].set(value);
        } else {
            let bits = &self.value()[slot];
            bits.set(bits.get() | value_feedback::for_bits(value));
        }
    }

    /// record_value() for the site of property lookup cache `cache`.
    pub fn record_cache_value(&self, cache: u32, value: u64) {
        if self.has_value_buckets() {
            self.cache_value_bucket(cache).set(value);
        } else {
            let bits = &self.cache_value()[cache as usize];
            bits.set(bits.get() | value_feedback::for_bits(value));
        }
    }

    /// Forgets the call targets and keys that died in this collection, which the feedback holds weakly. The value
    /// buckets are not references, but they are folded into the value feedback here as well.
    pub fn remove_dead_cells(&self, sweep: &Sweep<'_>) {
        self.update_value_feedback();
        let clear_if_dead = |cell: &Cell<Option<Gc<CellHeader>>>| {
            if cell.get().is_some_and(|cell| sweep.is_dead_or_moving(cell)) {
                cell.set(None);
                return true;
            }
            false
        };
        for cache in &self.call_caches {
            // NB: Feedback tracks the first callee and the cache tracks the last. Cache hits bypass feedback,
            //     so invalidate the cache when the first callee dies to let the next call repopulate it.
            if clear_if_dead(&cache.first_callee) || cache.has_dead_cell(sweep) {
                cache.clear();
            }
            clear_if_dead(&cache.callee_feedback);
        }
        for last_key in &self.last_keys {
            clear_if_dead(&last_key.0);
        }
    }

    /// Folds the value buckets, the call sites' too, into the value feedback bits. The buckets are not references, so
    /// this runs when the feedback is about to be used and at every garbage collection.
    pub fn update_value_feedback(&self) {
        let buckets = self.value_buckets().iter().zip(self.value());
        let cache_buckets = self.cache_value_buckets().iter().rev().zip(self.cache_value());
        for (bucket, value) in buckets.chain(cache_buckets) {
            let bits = bucket.get();
            if bits != value_feedback::EMPTY_VALUE_BUCKET {
                value.set(value.get() | value_feedback::for_bits(bits));
            }
        }
        for call in self.call() {
            let tag = call.value_bucket.get();
            if tag != value_feedback::EMPTY_VALUE_BUCKET_TAG {
                call.value
                    .set(call.value.get() | value_feedback::for_bits(u64::from(tag) << 48));
            }
        }
    }

    /// The feedback of an executable, without the value buckets.
    pub fn new(counts: FeedbackSlotCounts, property_lookup_cache_count: u32) -> Self {
        let mut feedback = Self {
            storage: None,
            counts,
            property_lookup_cache_count,
            value_bucket_storage: OnceCell::new(),
            call_caches: (0..counts.call).map(|_| CallCache::default()).collect(),
            last_keys: (0..counts.keyed).map(|_| LastKey(Cell::new(None))).collect(),
        };
        feedback.storage = allocate_feedback_storage(
            feedback.cache_value_offset() + size_of::<Cell<u16>>() * property_lookup_cache_count as usize,
        );
        const _: () = assert!(libjs_abi::feedback::arith_feedback::NONE == 0 && value_feedback::NONE == 0);
        for call in feedback.call() {
            call.value_bucket.set(value_feedback::EMPTY_VALUE_BUCKET_TAG);
        }
        feedback
    }

    /// The memory of the references that are not in the primitive storage.
    pub fn external_memory_size(&self) -> usize {
        size_of_val(&*self.call_caches) + size_of_val(&*self.last_keys)
    }

    pub fn call_caches(&self) -> &[CallCache] {
        &self.call_caches
    }

    /// Makes the value buckets, if they are not there yet. The interpreter has to be pointed at them.
    pub fn ensure_value_buckets(&self) {
        if self.has_value_buckets() {
            return;
        }
        let Some(storage) = allocate_feedback_storage(size_of::<Cell<u64>>() * self.value_bucket_count()) else {
            unreachable!("has_value_buckets() is true for executables without value buckets");
        };
        if self.value_bucket_storage.set(storage).is_err() {
            unreachable!("the value buckets are made once");
        }
        for bucket in self.value_buckets().iter().chain(self.cache_value_buckets()) {
            bucket.set(value_feedback::EMPTY_VALUE_BUCKET);
        }
    }

    /// Where the arith feedback, the value buckets, the call feedback and the keyed feedback start, as offsets into
    /// the primitive storage cage, for the interpreter, or 0 if there are none.
    pub fn array_offsets(&self) -> [u64; 4] {
        let value_buckets_storage = self.value_buckets_storage();
        [
            cage_offset_in(self.storage.as_ref(), 0),
            cage_offset_in(value_buckets_storage, self.value_buckets_offset()),
            cage_offset_in(self.storage.as_ref(), self.call_offset()),
            cage_offset_in(self.storage.as_ref(), self.keyed_offset()),
        ]
    }
}

/// The feedback of a call site, with the callees it is about.
#[derive(Clone, Copy)]
pub struct CallSite<'a> {
    feedback: &'a CallFeedback,
    cache: &'a CallCache,
}

impl Deref for CallSite<'_> {
    type Target = CallFeedback;

    fn deref(&self) -> &CallFeedback {
        self.feedback
    }
}

impl CallSite<'_> {
    /// The first callee seen at this site, if it is still alive.
    pub fn target(&self) -> Option<Gc<CellHeader>> {
        self.cache.first_callee.get()
    }

    /// Takes an object, as the interpreter reads the first callee as one.
    pub fn set_target(&self, target: Gc<Object>) {
        self.cache.first_callee.set(Some(Value::from_object(target).as_cell()));
    }

    /// The callee the site's call cache was linked to last, if it is linked: the last function the site called that
    /// the interpreter calls without the help of the runtime (see `CallCache`).
    pub fn last_linked_callee(&self) -> Option<Gc<CellHeader>> {
        let callee = self.cache.callee.get();
        (callee != CALL_CACHE_EMPTY_CALLEE).then(|| Value::from_bits(callee).as_cell())
    }

    /// The function the first callee forwarded the first call through it to, if it is still alive.
    pub fn forwarded_target(&self) -> Option<Gc<CellHeader>> {
        self.cache
            .callee_feedback
            .get()
            .filter(|cell| cell.downcast::<Object>().is_some())
    }

    /// The shape of a property test or enumeration argument, or the initial shape determined
    /// by the prototype argument to Object.create.
    /// Such a builtin never forwards its calls, so it can use the same
    /// weak slot in the call cache.
    pub fn argument_shape(&self) -> Option<Gc<Shape>> {
        self.cache.callee_feedback.get()?.downcast::<Shape>()
    }

    pub fn record_argument_shape(&self, shape: Option<Gc<Shape>>) {
        if let Some(shape) = shape {
            match self.cache.callee_feedback.get() {
                None => return self.cache.callee_feedback.set(Some(shape.upcast())),
                Some(first) if first == shape.upcast() => return,
                _ => {}
            }
        }
        self.flags
            .set(self.flags.get() | call_feedback_flags::NO_SINGLE_ARGUMENT_SHAPE);
    }

    /// Records that the first callee forwarded a call to `target`.
    pub fn record_forwarded_call(
        &self,
        target: Gc<CellHeader>,
        forwarding: CallFeedbackForwarding,
        argument_count: usize,
    ) {
        let argument_count = u16::try_from(argument_count).unwrap_or(u16::MAX);
        let Some(forwarded_target) = self.forwarded_target() else {
            self.cache.callee_feedback.set(Some(target));
            self.forwarding.set(forwarding as u8);
            self.forwarded_argument_count.set(argument_count);
            return;
        };
        // OPTIMIZATION: No later call changes what the JIT makes of a site that is polymorphic already.
        if self.flags.get() & call_feedback_flags::FORWARDED_POLYMORPHIC != 0 {
            return;
        }
        let flag = if self.forwarding.get() != forwarding as u8 || self.forwarded_argument_count.get() != argument_count
        {
            call_feedback_flags::FORWARDED_POLYMORPHIC
        } else if forwarded_target != target {
            if are_closures_of_one_function(forwarded_target, target) {
                call_feedback_flags::FORWARDED_CLOSURES
            } else {
                call_feedback_flags::FORWARDED_POLYMORPHIC
            }
        } else {
            return;
        };
        self.flags.set(self.flags.get() | flag);
    }
}

/// Whether two cells are closures of one ECMAScript function.
pub fn are_closures_of_one_function(first: Gc<CellHeader>, second: Gc<CellHeader>) -> bool {
    let function_of = |cell: Gc<CellHeader>| as_ecmascript_function_object(cell.downcast::<Object>()?);
    match (function_of(first), function_of(second)) {
        (Some(first), Some(second)) => first.shared_data() == second.shared_data(),
        _ => false,
    }
}

/// The feedback of a property access, with the last key it is about.
#[derive(Clone, Copy)]
pub struct KeyedSite<'a> {
    feedback: &'a KeyedFeedback,
    last_key: &'a Cell<Option<Gc<CellHeader>>>,
}

impl Deref for KeyedSite<'_> {
    type Target = KeyedFeedback;

    fn deref(&self) -> &KeyedFeedback {
        self.feedback
    }
}

impl KeyedSite<'_> {
    /// The last string or symbol key seen at this site, if it is still alive.
    pub fn last_key(&self) -> Option<Gc<CellHeader>> {
        self.last_key.get()
    }

    pub fn set_last_key(&self, key: Gc<CellHeader>) {
        self.last_key.set(Some(key));
    }
}
