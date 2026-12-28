/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The single table of interned UTF-16 strings, shared across libraries.

// Bundle the process heap's entry points into the same archive as the table.
use allocator_ffi as _;

use ak::static_fly_strings::{STATIC_STRING_LENGTHS, STATIC_STRING_LOOKUP};
use ak::{IS_FLY_STRING, Utf16FlyString, Utf16String, Utf16StringDataHeader, Utf16View};
use hashbrown::{HashTable, hash_table::Entry};
use std::hash::BuildHasher;
use std::sync::{LazyLock, Mutex, atomic::Ordering};

// Sample the same six code units in either storage width. Only equality can
// confirm a match. Keep in sync with lookup_signature() in
// Meta/Generators/generate_utf16_static_strings.py.

#[inline]
fn signature<T: Copy + Into<u16>>(units: &[T]) -> u32 {
    let len = units.len();
    let pack = |group: &[T; 2]| u32::from(group[0].into()) | u32::from(group[1].into()) << 16;
    let Some(first) = units.first_chunk() else {
        return u32::from(units[0].into()).wrapping_mul(0x9e37_79b9);
    };
    let middle = pack(units[len / 2 - 1..].first_chunk().unwrap());
    let last = pack(units.last_chunk().unwrap());
    let value = (pack(first) ^ (len as u32)).wrapping_mul(0x9e37_79b9).rotate_right(16) ^ last;
    let hash = value.wrapping_mul(0x85eb_ca6b) ^ middle.wrapping_mul(0xc2b2_ae35);
    hash ^ (hash >> 16)
}

#[inline(always)]
fn lookup_static(view: Utf16View<'_>, signature: u32) -> Option<usize> {
    if !STATIC_STRING_LENGTHS.contains(&view.len()) {
        return None;
    }
    let mask = STATIC_STRING_LOOKUP.len() - 1;
    let mut index = signature as usize & mask;
    loop {
        let entry = STATIC_STRING_LOOKUP[index];
        if entry == 0 {
            return None;
        }
        if (signature ^ entry) & 0xff00_0000 == 0 {
            // SAFETY: The generator only emits offsets of static strings.
            let candidate = unsafe { Utf16FlyString::from_static_string_offset((entry & 0xffffff) - 1) };
            if Utf16View::from(candidate.as_units()) == view {
                return Some(candidate.into_raw());
            }
        }
        index = (index + 1) & mask;
    }
}

// Keep the locks on separate cache lines. Each entry is one weak pointer.
// After the count reaches zero, the allocation stays valid until its
// entry is removed or replaced while holding the same lock.
#[repr(align(64))]
struct Shard(Mutex<Contents>);

// At most one string per signature goes into the primary table. In particular,
// many strings with identical prefixes, middles and suffixes do not cause a
// linear search. Their overflow entries are hashed over all code units.
struct Contents {
    primary: HashTable<WeakString>,
    overflow: HashTable<WeakString>,
}

static SHARDS: [Shard; 64] = [const {
    Shard(Mutex::new(Contents {
        primary: HashTable::new(),
        overflow: HashTable::new(),
    }))
}; 64];
static HASHER: LazyLock<foldhash::fast::RandomState> = LazyLock::new(Default::default);

#[inline]
fn shard(hash: u64) -> &'static Mutex<Contents> {
    &SHARDS[((hash >> 32) as usize) & (SHARDS.len() - 1)].0
}

#[inline]
fn view_signature(view: Utf16View<'_>) -> u32 {
    match view {
        Utf16View::Latin1(bytes) => signature(bytes),
        Utf16View::Utf16(units) => signature(units),
    }
}

// The word of a long string, borrowed from a live owner or protected by the
// shard lock. A final release removes this exact pointer before freeing it.
struct WeakString(usize);

impl WeakString {
    #[inline]
    fn header(&self) -> &Utf16StringDataHeader {
        // SAFETY: Only live long allocations are inserted, and the shard
        // lock prevents deallocation for as long as an entry is borrowed.
        unsafe { &*std::ptr::with_exposed_provenance(self.0) }
    }

    #[inline(always)]
    fn view(&self) -> Utf16View<'_> {
        let header = self.header();
        let length = header.length_in_code_units as usize;
        let flags = header.flags.load(Ordering::Acquire);
        // SAFETY: The allocation holds exactly length initialized units of
        // the width indicated by its immutable storage flag.
        unsafe {
            let storage = std::ptr::with_exposed_provenance::<Utf16StringDataHeader>(self.0).add(1);
            if flags & ak::HAS_UTF16_STORAGE != 0 {
                Utf16View::Utf16(ak::slice_from_raw_parts(storage.cast(), length))
            } else {
                Utf16View::Latin1(ak::slice_from_raw_parts(storage.cast(), length))
            }
        }
    }

    #[inline]
    fn primary_hash(&self) -> u64 {
        HASHER.hash_one(view_signature(self.view()))
    }

    #[inline]
    fn full_hash(&self) -> u64 {
        HASHER.hash_one(self.view())
    }

    #[inline]
    fn try_retain(&self) -> bool {
        let count = &self.header().reference_count;
        let mut current = count.load(Ordering::Relaxed);
        loop {
            if current == 0 {
                return false;
            }
            assert!(current <= i32::MAX as u32);
            match count.compare_exchange_weak(current, current + 1, Ordering::Acquire, Ordering::Relaxed) {
                Ok(_) => return true,
                Err(observed) => current = observed,
            }
        }
    }
}

#[inline(always)]
fn intern(view: Utf16View<'_>, source: Option<&WeakString>) -> usize {
    if view.len() < size_of::<usize>()
        && match view {
            Utf16View::Latin1(bytes) => bytes.is_ascii(),
            Utf16View::Utf16(units) => units.iter().all(|&unit| unit < 0x80),
        }
    {
        return Utf16String::from(view).into_raw();
    }
    let signature = view_signature(view);
    if let Some(raw) = lookup_static(view, signature) {
        return raw;
    }
    let hash = HASHER.hash_one(signature);
    let mut contents = shard(hash).lock().unwrap();
    let item = contents.primary.find_mut(hash, |item| item.view() == view);
    if let Some(item) = item {
        if item.try_retain() {
            return item.0;
        }
        // The last owner is waiting for this lock to remove its entry.
        // Its final release will skip our replacement.
        *item = make_entry(view, source);
        return item.0;
    }
    intern_miss(&mut contents, view, source, hash, signature)
}

#[inline(never)]
fn intern_miss(
    contents: &mut Contents,
    view: Utf16View<'_>,
    source: Option<&WeakString>,
    primary_hash: u64,
    signature: u32,
) -> usize {
    let collision = contents
        .primary
        .find(primary_hash, |item| view_signature(item.view()) == signature)
        .is_some();
    // Even when the primary slot is vacant, a previous occupant may
    // have sent this string to the overflow table.
    if collision || !contents.overflow.is_empty() {
        let hash = HASHER.hash_one(view);
        let entry = contents
            .overflow
            .entry(hash, |item| item.view() == view, WeakString::full_hash);
        if let Entry::Occupied(occupied) = &entry {
            if occupied.get().try_retain() {
                return occupied.get().0;
            }
            return entry.insert(make_entry(view, source)).get().0;
        } else if collision {
            return entry.insert(make_entry(view, source)).get().0;
        }
    }
    contents
        .primary
        .insert_unique(primary_hash, make_entry(view, source), WeakString::primary_hash)
        .get()
        .0
}

#[inline(never)]
fn make_entry(view: Utf16View<'_>, source: Option<&WeakString>) -> WeakString {
    let raw = match source {
        Some(source) => {
            let raw = source.0;
            // SAFETY: The caller provided a live string with these contents.
            unsafe { ak::reference_utf16_string(raw) };
            raw
        }
        None => Utf16String::from(view).into_raw(),
    };
    let item = WeakString(raw);
    item.header().flags.fetch_or(IS_FLY_STRING, Ordering::Release);
    item
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ak_intern_string(raw: usize) -> usize {
    assert_ne!(raw, 0);
    if raw & ak::SHORT_STRING_FLAG != 0 {
        return raw;
    }
    // SAFETY: The caller keeps this string alive for this call.
    let string = WeakString(raw);
    if string.header().flags.load(Ordering::Acquire) & IS_FLY_STRING != 0 {
        // SAFETY: The caller keeps this string alive.
        unsafe { ak::reference_utf16_string(raw) };
        return raw;
    }
    intern(string.view(), Some(&string))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ak_intern_latin1(data: *const u8, length: usize) -> usize {
    // SAFETY: The caller supplies length readable code units.
    let bytes = unsafe { ak::slice_from_raw_parts(data, length) };
    intern(Utf16View::Latin1(bytes), None)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ak_intern_utf16(data: *const u16, length: usize) -> usize {
    // SAFETY: The caller supplies length readable code units.
    let units = unsafe { ak::slice_from_raw_parts(data, length) };
    intern(Utf16View::Utf16(units), None)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ak_remove_fly_string(raw: usize) {
    // SAFETY: The final release keeps the allocation live until this returns.
    let candidate = WeakString(raw);
    let hash = candidate.primary_hash();
    let mut contents = shard(hash).lock().unwrap();
    if let Ok(entry) = contents.primary.find_entry(hash, |entry| entry.0 == raw) {
        entry.remove();
    } else if !contents.overflow.is_empty()
        && let Ok(entry) = contents
            .overflow
            .find_entry(candidate.full_hash(), |entry| entry.0 == raw)
    {
        entry.remove();
    }
}

#[unsafe(no_mangle)]
extern "C" fn ak_fly_string_count() -> usize {
    SHARDS
        .iter()
        .map(|shard| {
            let contents = shard.0.lock().unwrap();
            contents.primary.len() + contents.overflow.len()
        })
        .sum()
}
