/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::{Cell, UnsafeCell};
use core::hash::BuildHasher;
use core::mem::ManuallyDrop;
use core::ops::ControlFlow;

use ak::{Utf16FlyString, Utf16String, Utf16StringUnits};
use libgc_api::Trace;
use libgc_api::capi;
use smallvec::SmallVec;

use crate::gc::class::{Class, ExternalMemorySize, GcCell, cast_ref, class_of, define_cell, downcast_ref};
use crate::gc::visitor::{EdgeStores, Visitor};
use crate::interpreter::vm::{CHARACTERS_TO_ATOM_CACHE_SIZE, StringToAtomCacheEntry, Vm};
use crate::layout::cell::{CellHeaderTail, Gc};
use crate::layout::member::Member;
use crate::layout::primitive_string::{ACCESSED_WHILE_DEFERRED_FLAG, DEFERRED_KIND_MASK, INTERNED_FLAG};
pub use crate::layout::primitive_string::{DeferredKind, INLINE_STRING_CAPACITY, InlineString, PrimitiveString};
use crate::layout::value::Value;
use crate::runtime::abstract_operations::{checked_js_string_length_sum, max_js_string_length};
use crate::runtime::common_property_names::NAMES;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::property_key::PropertyKey;
use crate::runtime::value::DecimalDigits;
use crate::utf16::{
    Utf16Display, Utf16StringBuilder, Utf16View, concatenate, has_fly_string_storage, to_utf16_fly_string,
    utf16_string_external_memory_size,
};

define_cell!(PrimitiveString, PrimitiveString, external_memory_size: external_memory_size);
define_cell!(RopeString, PrimitiveString, extends: [PrimitiveString]);
define_cell!(Substring, PrimitiveString, extends: [PrimitiveString]);
define_cell!(InlineString, PrimitiveString, extends: [PrimitiveString]);

// PrimitiveString::external_memory_size(): the storage of the string once it has one.
impl ExternalMemorySize for PrimitiveString {
    fn external_memory_size(&self) -> usize {
        self.resolved_utf16_string()
            .map_or(0, utf16_string_external_memory_size)
    }
}

enum CodeUnitAccess {
    First,
    AfterLeadSurrogate,
}

#[repr(C)]
struct RopeParts {
    lhs: Member<PrimitiveString>,
    rhs: Member<PrimitiveString>,
}

#[repr(C)]
struct SubstringParts {
    source: Member<PrimitiveString>,
    code_unit_offset: u32,
}

/// The first word of a string. Resolving a deferred string replaces its parts once, after which callers
/// can borrow the resolved string for the rest of the cell's lifetime.
#[repr(C)]
pub union StringStorage {
    resolved: ManuallyDrop<Utf16String>,
    rope: ManuallyDrop<RopeParts>,
    substring: ManuallyDrop<SubstringParts>,
    repeated: ManuallyDrop<Member<PrimitiveString>>,
    inline: u64,
}

const _: () = {
    assert!(!core::mem::needs_drop::<RopeParts>());
    assert!(!core::mem::needs_drop::<SubstringParts>());
};

enum DeferredString {
    Rope(RopeParts),
    Substring(SubstringParts),
    Repeated(Member<PrimitiveString>),
    Inline(DeferredKind),
}

impl Drop for PrimitiveString {
    fn drop(&mut self) {
        if self.has_deferred_kind(DeferredKind::None) {
            // SAFETY: Only resolved strings hold an owning UTF-16 string. It is never replaced.
            unsafe { ManuallyDrop::drop(&mut self.storage.get_mut().resolved) };
        }
    }
}

// SAFETY: The tag selects the active field. The collector visits the two halves of an unresolved
//         rope, the source of a substring or the repeated pattern. Resolving a string drops its edges.
unsafe impl Trace for PrimitiveString {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        match self.deferred_kind() {
            DeferredKind::Rope => {
                // SAFETY: The marker runs while the mutator is stopped.
                let parts = unsafe { &(*self.storage.get()).rope };
                parts.lhs.trace(visitor);
                parts.rhs.trace(visitor);
            }
            DeferredKind::Substring => {
                // SAFETY: As above, the tag and contents cannot change during marking.
                unsafe { &(*self.storage.get()).substring }.source.trace(visitor);
            }
            DeferredKind::Repeated => {
                // SAFETY: As above, the tag and contents cannot change during marking.
                unsafe { &(*self.storage.get()).repeated }.trace(visitor);
            }
            DeferredKind::None | DeferredKind::Inline | DeferredKind::InlineLatin1 | DeferredKind::InlineUtf16 => {}
        }
    }

    fn edge_stores() -> EdgeStores {
        // SAFETY: A string starts with its edges and only loses them, when it resolves, which dirties it as its external
        //         memory changes.
        unsafe { EdgeStores::assume_recorded() }
    }
}

#[repr(C)]
#[derive(Trace)]
pub struct RopeString {
    base: PrimitiveString,
}

const _: () = assert!(size_of::<RopeString>() == 16);

/// Where a rope string keeps its two halves, for JIT code that creates rope strings itself.
pub const ROPE_STRING_LHS_OFFSET: usize =
    core::mem::offset_of!(RopeString, base.storage) + core::mem::offset_of!(RopeParts, lhs);
pub const ROPE_STRING_RHS_OFFSET: usize =
    core::mem::offset_of!(RopeString, base.storage) + core::mem::offset_of!(RopeParts, rhs);

/// Concatenations of two non-empty strings with at least this many code units together are rope strings: anything
/// shorter may fit in an AK string's storage word.
pub const ROPE_STRING_MIN_LENGTH: u32 = crate::utf16::MAX_SHORT_STRING_BYTE_COUNT as u32 + 1;

#[repr(C)]
#[derive(Trace)]
pub struct Substring {
    base: PrimitiveString,
}

const _: () = assert!(size_of::<Substring>() == 16);

pub(crate) const SUBSTRING_SOURCE_OFFSET: usize =
    core::mem::offset_of!(Substring, base.storage) + core::mem::offset_of!(SubstringParts, source);
pub(crate) const SUBSTRING_START_OFFSET: usize =
    core::mem::offset_of!(Substring, base.storage) + core::mem::offset_of!(SubstringParts, code_unit_offset);

// SAFETY: The characters hold no cells.
libgc_api::trace_fields!(unsafe InlineString { base; untraced: characters });

/// OPTIMIZATION: Copies the at most INLINE_STRING_CAPACITY bytes of `source` to the start of `destination` with two
///               overlapping moves of a fixed size, which is cheaper than a call to memcpy for so few bytes.
#[inline(always)]
fn copy_few_bytes(destination: &mut [u8], source: &[u8]) {
    #[inline(always)]
    fn copy<const N: usize>(destination: &mut [u8], source: &[u8], offset: usize) {
        let bytes: [u8; N] = source[offset..offset + N].try_into().expect("the source has the bytes");
        destination[offset..offset + N].copy_from_slice(&bytes);
    }
    let length = source.len();
    assert!(length <= INLINE_STRING_CAPACITY && length <= destination.len());
    match length {
        0 => {}
        1..=3 => {
            destination[0] = source[0];
            destination[length / 2] = source[length / 2];
            destination[length - 1] = source[length - 1];
        }
        4..=7 => {
            copy::<4>(destination, source, 0);
            copy::<4>(destination, source, length - 4);
        }
        8..=16 => {
            copy::<8>(destination, source, 0);
            copy::<8>(destination, source, length - 8);
        }
        _ => {
            copy::<16>(destination, source, 0);
            copy::<16>(destination, source, length - 16);
        }
    }
}

/// Mirrors AK::u64_hash, the MurmurHash3 64-bit finalizer.
pub(crate) fn u64_hash(mut key: u64) -> u32 {
    key ^= key >> 33;
    key = key.wrapping_mul(0xff51_afd7_ed55_8ccd);
    key ^= key >> 33;
    key = key.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    key ^= key >> 33;
    key as u32
}

/// The most ASCII characters of a string that the VM remembers the fly string of by its characters, see
/// Vm::characters_to_atom_cache().
pub const KEY_STRING_MAX_LENGTH: usize = 128;

/// The least storage of a string that counts towards the next collection when it is made. Collections see the storage of
/// every string they reach, so this only leaves out what is too short to matter, and keeps making short strings fast.
const MIN_COUNTED_STORAGE_SIZE: usize = 1024;

/// Share unmodified text of this length or more on either side of a replacement.
pub(super) const MIN_SHARED_REPLACEMENT_LENGTH: usize = 1024;

/// The storage that a string brings to the heap. Storage that something else has as well, as a text node has that of its
/// data, is not new: counting it each time a script reads the data would start collections that free none of it.
fn size_of_new_storage(string: &Utf16String) -> usize {
    // Skip inspecting the allocation if even two bytes per code unit
    // would be below the threshold used by both callers.
    let may_count = string.length_in_code_units() >= MIN_COUNTED_STORAGE_SIZE / size_of::<u16>();
    if may_count && string.is_only_owner_of_storage() {
        utf16_string_external_memory_size(string)
    } else {
        0
    }
}

/// How deep the ropes in a rope that becomes a property key are remembered as concatenations: enough for the ropes
/// that a template literal with a few substitutions makes on the way to its string.
const REMEMBERED_KEY_CONCATENATION_DEPTH: usize = 3;

// Multiply by XXH64 prime 1 and take the high bits so that both the first and last bytes
// of a short string contribute to the index. The JIT emits the same lookup.
pub(crate) const FLY_STRING_HASH_MULTIPLIER: u64 = 0x9e37_79b1_85eb_ca87;
pub(crate) const FLY_STRING_HASH_SHIFT: u8 = 64 - crate::interpreter::vm::FLY_STRING_CACHE_SIZE.ilog2() as u8;

impl Value {
    /// A new string value of the characters of `string`.
    #[inline]
    pub fn from_utf8(vm: &Vm, string: &str) -> Value {
        Value::from_string(PrimitiveString::create_from_utf8(vm, string))
    }

    /// A new string value that holds `string`.
    #[inline]
    pub fn from_utf16_string(vm: &Vm, string: Utf16String) -> Value {
        Value::from_string(PrimitiveString::create(vm, string))
    }
}

impl PrimitiveString {
    fn fly_string_cache_slot<'a>(vm: &'a Vm, string: &Utf16FlyString) -> &'a Cell<Option<Gc<Self>>> {
        let hash = (string.raw_identity() as u64).wrapping_mul(FLY_STRING_HASH_MULTIPLIER);
        &vm.fly_string_cache()[(hash >> FLY_STRING_HASH_SHIFT) as usize]
    }

    /// Get the same inline word for equal keys, including strings whose
    /// code units are still in a substring or a wider backing store.
    #[inline]
    pub(crate) fn short_string_word(&self) -> Option<u64> {
        if self.length_in_utf16_code_units() >= size_of::<usize>() {
            return None;
        }
        if let Some(string) = self.resolved_utf16_string()
            && ak::has_short_storage(string.raw_identity())
        {
            return Some(string.raw_identity() as u64);
        }
        let string = Utf16String::try_from_short_view(self.utf16_string_view().as_ak_view())?;
        ak::has_short_storage(string.raw_identity()).then_some(string.raw_identity() as u64)
    }

    fn try_create_short_flat_concatenated_string(
        vm: &Vm,
        lhs: &PrimitiveString,
        rhs: &PrimitiveString,
    ) -> Option<Gc<PrimitiveString>> {
        let string = lhs
            .resolved_utf16_string()?
            .try_concatenate_short(rhs.resolved_utf16_string()?)?;
        // Both operands are non-empty, so the result has at least two characters.
        Some(Self::create_from_nontrivial_fly_string(
            vm,
            &to_utf16_fly_string(&string),
        ))
    }

    // Check the tag and byte directly on short strings. Taking a view of
    // the word here makes the caller spill and reassemble its bytes even
    // when the string is longer than one character.
    #[inline]
    fn trivial_string(vm: &Vm, length: usize, raw: usize, first: impl FnOnce() -> u16) -> Option<Gc<PrimitiveString>> {
        if length == 0 {
            return Some(vm.empty_string());
        }
        if length != 1 {
            return None;
        }
        if ak::has_short_ascii_storage(raw) {
            return Some(vm.single_latin1_character_string(ak::first_byte_of_short_ascii_storage(raw)));
        }
        u8::try_from(first())
            .ok()
            .map(|unit| vm.single_latin1_character_string(unit))
    }

    /// Map directly into the inline storage of a new cell, reusing the
    /// original if the letters already have the requested case.
    #[inline]
    pub(crate) fn try_map_inline_case<const UPPERCASE: bool>(&self, vm: &Vm) -> Option<Gc<PrimitiveString>> {
        let length = self.length_in_utf16_code_units();
        if !(size_of::<usize>()..=INLINE_STRING_CAPACITY).contains(&length) {
            return None;
        }
        let characters = self.flat_latin1_characters()?;
        let mut original = [0; INLINE_STRING_CAPACITY];
        copy_few_bytes(&mut original, characters);
        let mut mapped = original;
        if original.is_ascii() {
            if UPPERCASE {
                mapped.make_ascii_uppercase();
            } else {
                mapped.make_ascii_lowercase();
            }
        } else {
            mapped = ak::try_map_latin1_case::<UPPERCASE, _>(original)?;
        }
        if mapped == original {
            return Some(Gc::from_ref(self));
        }
        Some(Self::create_from_latin1(vm, &mapped[..length]))
    }

    pub fn create(vm: &Vm, string: Utf16String) -> Gc<PrimitiveString> {
        if let Some(trivial) = Self::trivial_string(vm, string.length_in_code_units(), string.raw_identity(), || {
            string.as_units().code_unit_at(0)
        }) {
            return trivial;
        }

        if ak::has_short_storage(string.raw_identity()) {
            return Self::create_from_nontrivial_fly_string(vm, &to_utf16_fly_string(&string));
        }

        Self::allocate_with_storage(vm, string)
    }

    /// Count new storage towards the next collection before sharing it with another owner.
    /// Once the string is shared, create() treats its storage as already accounted for.
    pub fn account_new_storage(vm: &Vm, string: &Utf16String) {
        // NB: Without this, a page could make long strings by the gigabyte before its cells started a collection.
        let storage_size = size_of_new_storage(string);
        if storage_size >= MIN_COUNTED_STORAGE_SIZE {
            vm.heap().did_allocate_external_memory(storage_size);
        }
    }

    fn allocate_with_storage(vm: &Vm, string: Utf16String) -> Gc<PrimitiveString> {
        Self::account_new_storage(vm, &string);
        vm.heap().allocate(|_| Self::new(string))
    }

    /// The string, or a RangeError if it is longer than a string can be.
    pub fn try_create(vm: &Vm, string: Utf16String) -> ThrowCompletionOr<Gc<PrimitiveString>> {
        if string.length_in_code_units() > max_js_string_length() {
            return vm.throw_completion(ErrorKind::RangeError, ErrorType::InvalidLength, &[&"string"]);
        }
        Ok(Self::create(vm, string))
    }

    #[inline]
    pub(crate) fn create_from_code_unit(vm: &Vm, unit: u16) -> Gc<PrimitiveString> {
        if let Ok(byte) = u8::try_from(unit) {
            return vm.single_latin1_character_string(byte);
        }
        Self::create_from_nontrivial_fly_string(vm, &Utf16FlyString::from_utf16(&[unit]))
    }

    /// Creates a string of ASCII characters.
    pub fn create_from_ascii(vm: &Vm, characters: &[u8]) -> Gc<PrimitiveString> {
        debug_assert!(characters.is_ascii());
        if let &[character] = characters {
            return vm.single_latin1_character_string(character);
        }
        if characters.len() < size_of::<usize>() || characters.len() > INLINE_STRING_CAPACITY {
            return Self::create(vm, Utf16String::from_ascii(characters));
        }
        InlineString::create(vm, Utf16View::Ascii(characters))
    }

    #[inline(always)]
    pub(super) fn try_create_from_short_ascii(
        vm: &Vm,
        characters: &[u8],
        length: usize,
    ) -> Option<Gc<PrimitiveString>> {
        debug_assert!((2..size_of::<usize>()).contains(&length));
        let string = Utf16FlyString::try_from_short_ascii_prefix(characters, length)?;
        Some(Self::create_from_nontrivial_fly_string(vm, &string))
    }

    pub fn create_from_latin1(vm: &Vm, characters: &[u8]) -> Gc<PrimitiveString> {
        if !(size_of::<usize>()..=INLINE_STRING_CAPACITY).contains(&characters.len()) {
            return Self::create(vm, Utf16String::from_latin1(characters));
        }
        let view = if characters.is_ascii() {
            Utf16View::Ascii(characters)
        } else {
            Utf16View::Latin1(characters)
        };
        InlineString::create(vm, view)
    }

    /// Keep a small Latin-1 result in the new cell. Larger buffers
    /// can pass directly from the builder to the string.
    pub(crate) fn create_from_builder(vm: &Vm, builder: Utf16StringBuilder) -> Gc<PrimitiveString> {
        if builder.len() <= INLINE_STRING_CAPACITY
            && let ak::Utf16View::Latin1(bytes) = builder.as_view()
        {
            return Self::create_from_latin1(vm, bytes);
        }
        Self::create(vm, builder.into_utf16_string())
    }

    pub fn create_from_utf16_view(vm: &Vm, string: Utf16View<'_>) -> Gc<PrimitiveString> {
        match string {
            Utf16View::Ascii(bytes) => Self::create_from_ascii(vm, bytes),
            Utf16View::Latin1(bytes) => Self::create_from_latin1(vm, bytes),
            Utf16View::Utf16(_) => Self::create(vm, string.to_utf16_string()),
        }
    }

    /// Create a string directly from concatenated views, keeping
    /// Latin-1 bytes inline whenever they fit.
    pub fn create_from_views(vm: &Vm, views: &[Utf16View<'_>]) -> Gc<PrimitiveString> {
        let mut total_length = 0usize;
        let mut all_ascii = true;
        for view in views {
            total_length += view.length_in_code_units();
            match view {
                Utf16View::Ascii(_) => {}
                Utf16View::Latin1(_) => all_ascii = false,
                Utf16View::Utf16(_) => return Self::create(vm, concatenate(views)),
            }
        }
        if total_length == 0 {
            return vm.empty_string();
        }
        let pieces = views.iter().map(|view| match view {
            Utf16View::Ascii(bytes) | Utf16View::Latin1(bytes) => *bytes,
            Utf16View::Utf16(_) => unreachable!("all views are one byte per code unit"),
        });
        if total_length <= INLINE_STRING_CAPACITY {
            let mut inline_characters = [0u8; INLINE_STRING_CAPACITY];
            let mut offset = 0usize;
            for bytes in pieces {
                copy_few_bytes(&mut inline_characters[offset..], bytes);
                offset += bytes.len();
            }
            return Self::create_from_latin1(vm, &inline_characters[..total_length]);
        }
        if all_ascii {
            let string = Utf16String::from_latin1_concatenation(total_length, true, pieces);
            return Self::allocate_with_storage(vm, string);
        }
        Self::create(vm, concatenate(views))
    }

    pub fn create_from_utf8(vm: &Vm, string: &str) -> Gc<PrimitiveString> {
        Self::create(vm, Utf16String::from_utf8(string))
    }

    pub fn create_from_fly_string(vm: &Vm, string: &Utf16FlyString) -> Gc<PrimitiveString> {
        if let Some(trivial) = Self::trivial_string(vm, string.length_in_code_units(), string.raw_identity(), || {
            string.as_units().code_unit_at(0)
        }) {
            return trivial;
        }

        Self::create_from_nontrivial_fly_string(vm, string)
    }

    /// The caller has already handled the empty string and single Latin-1 characters.
    #[inline]
    fn create_from_nontrivial_fly_string(vm: &Vm, string: &Utf16FlyString) -> Gc<PrimitiveString> {
        let cache_slot = Self::fly_string_cache_slot(vm, string);
        if let Some(cached_string) = cache_slot.get()
            && cached_string
                .resolved_utf16_string()
                .is_some_and(|cached| cached.raw_identity() == string.raw_identity())
        {
            return cached_string;
        }
        Self::create_from_uncached_fly_string(vm, string, cache_slot)
    }

    /// JIT code has already checked the fly string cache for this word.
    pub(crate) fn create_after_short_string_cache_miss(vm: &Vm, string: &Utf16FlyString) -> Gc<PrimitiveString> {
        Self::create_from_uncached_fly_string(vm, string, Self::fly_string_cache_slot(vm, string))
    }

    #[inline(never)]
    fn create_from_uncached_fly_string(
        vm: &Vm,
        string: &Utf16FlyString,
        cache_slot: &Cell<Option<Gc<PrimitiveString>>>,
    ) -> Gc<PrimitiveString> {
        // Prefer the interned string, so that comparisons with constants are pointer comparisons.
        let interned_string = vm.interned_strings().borrow().get(&string.raw_identity()).copied();
        if let Some(interned_string) = interned_string {
            cache_slot.set(Some(interned_string));
            return interned_string;
        }

        let new_string = vm.heap().allocate(|_| Self::new(Utf16String::from(string)));
        cache_slot.set(Some(new_string));
        new_string
    }

    /// The string of `string`, or a RangeError if it is longer than a string can be.
    pub fn try_create_from_fly_string(vm: &Vm, string: &Utf16FlyString) -> ThrowCompletionOr<Gc<PrimitiveString>> {
        if string.length_in_code_units() > max_js_string_length() {
            return vm.throw_completion(ErrorKind::RangeError, ErrorType::InvalidLength, &[&"string"]);
        }
        Ok(Self::create_from_fly_string(vm, string))
    }

    /// The interned string with these contents, see is_interned().
    pub fn create_interned(vm: &Vm, string: &Utf16FlyString) -> Gc<PrimitiveString> {
        if let Some(trivial) = Self::trivial_string(vm, string.length_in_code_units(), string.raw_identity(), || {
            string.as_units().code_unit_at(0)
        }) {
            return trivial;
        }

        let cache_slot = Self::fly_string_cache_slot(vm, string);

        let interned_string = vm.interned_strings().borrow().get(&string.raw_identity()).copied();
        if let Some(interned_string) = interned_string {
            cache_slot.set(Some(interned_string));
            return interned_string;
        }

        // NB: There is no interned string with these contents yet, so a cached one can become it.
        let interned_string = match cache_slot.get() {
            Some(cached_string)
                if cached_string
                    .resolved_utf16_string()
                    .is_some_and(|cached| cached.raw_identity() == string.raw_identity()) =>
            {
                cached_string
            }
            _ => vm.heap().allocate(|_| Self::new(Utf16String::from(string))),
        };
        interned_string.set_interned();
        vm.interned_strings()
            .borrow_mut()
            .insert(string.raw_identity(), interned_string);
        cache_slot.set(Some(interned_string));
        interned_string
    }

    pub fn create_from_unsigned_integer(vm: &Vm, number: u64) -> Gc<PrimitiveString> {
        let numeric_string_cache = vm.numeric_string_cache();
        if number < numeric_string_cache.len() as u64 {
            let cache_slot = &numeric_string_cache[number as usize];
            if cache_slot.get().is_none() {
                let string = Utf16FlyString::from_utf8(DecimalDigits::new(number).as_str());
                cache_slot.set(Some(Self::create_from_fly_string(vm, &string)));
            }
            return cache_slot.get().expect("the numeric string was just cached");
        }

        let large_cache = vm.large_numeric_string_cache();
        let cache_entry = &large_cache[(number & (large_cache.len() as u64 - 1)) as usize];
        if cache_entry.string.get().is_none() || cache_entry.number.get() != number {
            cache_entry.number.set(number);
            let string = Utf16FlyString::from_utf8(DecimalDigits::new(number).as_str());
            cache_entry.string.set(Some(Self::create_from_fly_string(vm, &string)));
        }
        cache_entry.string.get().expect("the numeric string was just cached")
    }

    fn try_create_inline_concatenated_string(
        vm: &Vm,
        lhs: &PrimitiveString,
        rhs: &PrimitiveString,
    ) -> Option<Gc<PrimitiveString>> {
        let length = lhs.length_in_utf16_code_units() + rhs.length_in_utf16_code_units();
        if length > INLINE_STRING_CAPACITY {
            return None;
        }
        let (Some(lhs_characters), Some(rhs_characters)) = (lhs.flat_latin1_characters(), rhs.flat_latin1_characters())
        else {
            return None;
        };
        let mut characters = [0; INLINE_STRING_CAPACITY];
        copy_few_bytes(&mut characters, lhs_characters);
        copy_few_bytes(&mut characters[lhs_characters.len()..], rhs_characters);
        Some(Self::create_from_latin1(vm, &characters[..length]))
    }

    pub fn create_from_concatenation(
        vm: &Vm,
        lhs: Gc<PrimitiveString>,
        rhs: Gc<PrimitiveString>,
    ) -> ThrowCompletionOr<Gc<PrimitiveString>> {
        if lhs.length_in_utf16_code_units() + rhs.length_in_utf16_code_units() > max_js_string_length() {
            return vm.throw_completion(ErrorKind::RangeError, ErrorType::InvalidLength, &[&"string"]);
        }

        // We're here to concatenate two strings into a new rope string. However, if any of them are empty, no rope is required.
        let lhs_empty = lhs.is_empty();
        let rhs_empty = rhs.is_empty();

        if lhs_empty && rhs_empty {
            return Ok(vm.empty_string());
        }

        if lhs_empty {
            return Ok(rhs);
        }

        if rhs_empty {
            return Ok(lhs);
        }

        Ok(Self::concatenate_non_empty(vm, lhs, rhs))
    }

    /// The concatenation of non-empty strings whose lengths add up to at most `MAX_JS_STRING_LENGTH`.
    pub(crate) fn concatenate_non_empty(
        vm: &Vm,
        lhs: Gc<PrimitiveString>,
        rhs: Gc<PrimitiveString>,
    ) -> Gc<PrimitiveString> {
        if let Some(short_flat_string) = Self::try_create_short_flat_concatenated_string(vm, &lhs, &rhs) {
            return short_flat_string;
        }

        // OPTIMIZATION: Copying a few bytes is cheaper than making a rope and resolving it later.
        if let Some(inline_string) = Self::try_create_inline_concatenated_string(vm, &lhs, &rhs) {
            return inline_string;
        }

        vm.heap().allocate(|_| RopeString::new(lhs, rhs)).upcast()
    }

    /// Repeating a non-empty string at least twice, with the total length already checked.
    pub(crate) fn create_repeated(vm: &Vm, pattern: Gc<PrimitiveString>, count: usize) -> Gc<PrimitiveString> {
        let length = pattern.length_in_utf16_code_units() * count;
        // OPTIMIZATION: Defer a large allocation until a contiguous view is needed. A length
        //               check or an indexed read needs only the pattern and the total length.
        if length < MIN_COUNTED_STORAGE_SIZE {
            return Self::create(vm, pattern.utf16_string_in_place().repeat(count));
        }

        // NB: Keep the pattern flat so alternating concatenation and repetition cannot
        //     build a chain that would have to be resolved recursively.
        let pattern = match pattern.deferred_kind() {
            DeferredKind::Repeated => pattern.repeated_pattern().expect("a repetition has a pattern"),
            DeferredKind::Rope | DeferredKind::Substring => {
                pattern.resolve();
                pattern
            }
            _ => pattern,
        };
        vm.heap()
            .allocate(|_| Self::new_deferred(Self::CLASS, DeferredString::Repeated(Member::new(pattern)), length))
    }

    #[inline]
    pub(super) fn repeated_pattern(&self) -> Option<Gc<PrimitiveString>> {
        if !self.has_deferred_kind(DeferredKind::Repeated) {
            return None;
        }
        // SAFETY: The tag selects the repeated pattern. Copy it before the storage can change.
        Some(unsafe { &(*self.storage.get()).repeated }.get())
    }

    fn materialize_repetition(&self) -> Utf16String {
        let pattern = self.repeated_pattern().expect("a repetition has a pattern");
        let count = self.length_in_utf16_code_units() / pattern.length_in_utf16_code_units();
        pattern.utf16_string_in_place().repeat(count)
    }

    /// The concatenation of the text before and after a match with its
    /// replacement in between. The replacement is already a literal string.
    #[inline]
    pub(super) fn create_with_replacement(
        vm: &Vm,
        string: Gc<Self>,
        start: usize,
        end: usize,
        replacement: Gc<Self>,
    ) -> ThrowCompletionOr<Gc<Self>> {
        let length = string.length_in_utf16_code_units();
        let preserved = length - (end - start);
        checked_js_string_length_sum(
            vm,
            preserved,
            replacement.length_in_utf16_code_units(),
            ErrorType::StringSizeMustNotOverflow,
        )?;

        // OPTIMIZATION: Avoid copying at least a kilobyte of unchanged text.
        //               Copy when the result would keep a much larger source alive.
        if preserved >= MIN_SHARED_REPLACEMENT_LENGTH && preserved >= end - start {
            if !string.has_deferred_kind(DeferredKind::Rope) {
                return Self::replace_in_piece(vm, None, string, start, end, replacement);
            }
            // Keep a shallow rope's unaffected half intact. Never introduce
            // a chain of substrings of ropes by slicing across the boundary.
            if let Some((left, right)) = string.halves_without_ropes() {
                let boundary = left.length_in_utf16_code_units();
                if end <= boundary {
                    let left = Self::replace_in_piece(vm, None, left, start, end, replacement)?;
                    return Self::create_from_concatenation(vm, left, right);
                }
                // NB: A multi-unit search can match across the join.
                //     Keep just the unaffected prefix of the left piece.
                let prefix = if start < boundary {
                    Self::create_from_substring(vm, left, 0, start)
                } else {
                    left
                };
                return Self::replace_in_piece(
                    vm,
                    Some(prefix),
                    right,
                    start.saturating_sub(boundary),
                    end - boundary,
                    replacement,
                );
            }
        }

        let view = string.utf16_string_view();
        let preceding = view.substring_view(0, start);
        let following = view.substring_view(end, length - end);
        Ok(Self::create_from_views(
            vm,
            &[preceding, replacement.utf16_string_view(), following],
        ))
    }

    fn replace_in_piece(
        vm: &Vm,
        left: Option<Gc<Self>>,
        string: Gc<Self>,
        start: usize,
        end: usize,
        replacement: Gc<Self>,
    ) -> ThrowCompletionOr<Gc<Self>> {
        debug_assert!(!string.has_deferred_kind(DeferredKind::Rope));
        let remaining = string.length_in_utf16_code_units() - end;
        let following = Self::create_from_substring(vm, string, end, remaining);

        // OPTIMIZATION: When editing a suffix, keep the prefix in one piece as
        //               long as it is the smaller side. The next search can
        //               then read both sides directly. Don't expand a repetition.
        let preceding_length = left.as_ref().map_or(0, |left| left.length_in_utf16_code_units()) + start;
        let prefix_length = preceding_length + replacement.length_in_utf16_code_units();
        if preceding_length != 0
            && remaining >= MIN_SHARED_REPLACEMENT_LENGTH
            && (prefix_length < MIN_SHARED_REPLACEMENT_LENGTH || (left.is_some() && prefix_length < remaining))
            && string.repeated_pattern().is_none()
            && left.is_none_or(|left| left.repeated_pattern().is_none())
            && replacement.repeated_pattern().is_none()
        {
            let prefix = Self::create_from_views(
                vm,
                &[
                    left.as_ref()
                        .map_or(Utf16View::Ascii(&[]), |left| left.utf16_string_view()),
                    string.utf16_string_view().substring_view(0, start),
                    replacement.utf16_string_view(),
                ],
            );
            return Self::create_from_concatenation(vm, prefix, following);
        }

        let preceding = Self::create_from_substring(vm, string, 0, start);
        let prefix = Self::create_from_concatenation(vm, preceding, replacement)?;
        let result = Self::create_from_concatenation(vm, prefix, following)?;
        match left {
            Some(left) => Self::create_from_concatenation(vm, left, result),
            None => Ok(result),
        }
    }

    pub fn create_from_substring(
        vm: &Vm,
        string: Gc<PrimitiveString>,
        code_unit_offset: usize,
        code_unit_length: usize,
    ) -> Gc<PrimitiveString> {
        let string_length = string.length_in_utf16_code_units();
        assert!(code_unit_offset <= string_length);
        assert!(code_unit_length <= string_length - code_unit_offset);

        if code_unit_length == 0 {
            return vm.empty_string();
        }

        if code_unit_offset == 0 && code_unit_length == string_length {
            return string;
        }

        if code_unit_length == 1 {
            return Self::create_from_code_unit(vm, string.code_unit_at(code_unit_offset));
        }

        // OPTIMIZATION: Copy a few Latin-1 bytes now so a substring does not have to keep the source alive.
        if code_unit_length <= INLINE_STRING_CAPACITY
            && let Some(characters) = string.flat_latin1_characters()
        {
            let characters = &characters[code_unit_offset..];
            if code_unit_length < size_of::<usize>() {
                return Self::create(vm, Utf16String::from_latin1_prefix(characters, code_unit_length));
            }
            return Self::create_from_latin1(vm, &characters[..code_unit_length]);
        }

        Self::create_from_part_of_string(vm, string, code_unit_offset, code_unit_length)
    }

    /// Return the part that contains this entire range, if there is one.
    #[inline(never)]
    fn containing_piece(&self, offset: usize, length: usize) -> Option<(Gc<Self>, usize)> {
        if let Some(pattern) = self.repeated_pattern() {
            let period = pattern.length_in_utf16_code_units();
            let start = offset % period;
            return (length <= period - start).then_some((pattern, start));
        }
        let (left, right) = self.halves_without_ropes()?;
        let boundary = left.length_in_utf16_code_units();
        if offset >= boundary {
            return Some((right, offset - boundary));
        }
        (length <= boundary - offset).then_some((left, offset))
    }

    #[inline]
    pub(super) fn substring_equals(&self, offset: usize, other: &Self) -> bool {
        let length = other.length_in_utf16_code_units();
        let piece;
        let (source, offset) = if self.is_rope_or_repetition()
            && let Some((part, start)) = self.containing_piece(offset, length)
        {
            piece = part;
            (&*piece, start)
        } else {
            (self, offset)
        };
        core::ptr::eq(source, other)
            || source.utf16_string_view().substring_view(offset, length) == other.utf16_string_view()
    }

    /// The part of `string` that create_from_substring() did not copy out of it. It is neither empty nor all of it.
    #[inline(never)]
    fn create_from_part_of_string(
        vm: &Vm,
        string: Gc<PrimitiveString>,
        code_unit_offset: usize,
        code_unit_length: usize,
    ) -> Gc<PrimitiveString> {
        // A Latin-1 or UTF-16 fragment can fit inline too. Copying these
        // units lets the entire source die without flattening a rope.
        if code_unit_length < size_of::<usize>()
            && let Some(source) = string.resolved_utf16_string()
            && let Some(short) = Utf16String::try_from_short_view(
                ak::Utf16View::from(source.as_units()).slice(code_unit_offset..code_unit_offset + code_unit_length),
            )
        {
            return Self::create(vm, short);
        }
        if string.has_deferred_kind(DeferredKind::Substring) {
            let (source, offset) = string.as_substring().source_and_offset();
            return Self::create_from_substring(vm, source, offset + code_unit_offset, code_unit_length);
        }

        // OPTIMIZATION: Reuse the containing part rather than keeping a whole concatenation
        //               or repetition alive. Don't follow chains of substrings and ropes.
        if string.is_rope_or_repetition()
            && let Some((part, offset)) = string.containing_piece(code_unit_offset, code_unit_length)
            && !part.has_deferred_kind(DeferredKind::Substring)
        {
            return Self::create_from_substring(vm, part, offset, code_unit_length);
        }
        // NB: Large substrings share the source storage, including when a
        //     later operation needs a contiguous view of the repetition.
        if code_unit_length <= INLINE_STRING_CAPACITY
            && let Some(pattern) = string.repeated_pattern()
        {
            let period = pattern.length_in_utf16_code_units();
            let start = code_unit_offset % period;
            let first_length = period - start;
            let remainder = code_unit_length - first_length;
            let pattern = pattern.utf16_string_view();
            let mut builder = Utf16StringBuilder::with_capacity(code_unit_length);
            builder.append(pattern.substring_view(start, first_length));
            builder.append_repeated(pattern, remainder / period);
            builder.append(pattern.substring_view(0, remainder % period));
            return Self::create_from_builder(vm, builder);
        }

        vm.heap()
            .allocate(|_| Substring::new(string, code_unit_offset, code_unit_length))
            .upcast()
    }

    fn new_deferred(class: &'static Class, contents: DeferredString, length_in_utf16_code_units: usize) -> Self {
        assert!(length_in_utf16_code_units <= max_js_string_length());
        let (kind, storage) = match contents {
            DeferredString::Rope(parts) => (
                DeferredKind::Rope,
                StringStorage {
                    rope: ManuallyDrop::new(parts),
                },
            ),
            DeferredString::Substring(parts) => (
                DeferredKind::Substring,
                StringStorage {
                    substring: ManuallyDrop::new(parts),
                },
            ),
            DeferredString::Repeated(pattern) => (
                DeferredKind::Repeated,
                StringStorage {
                    repeated: ManuallyDrop::new(pattern),
                },
            ),
            DeferredString::Inline(kind) => {
                assert!(matches!(
                    kind,
                    DeferredKind::Inline | DeferredKind::InlineLatin1 | DeferredKind::InlineUtf16
                ));
                (kind, StringStorage { inline: 0 })
            }
        };
        Self {
            storage: UnsafeCell::new(storage),
            header: CellHeaderTail::for_class(class),
            deferred_kind_and_flags: Cell::new(kind as u8),
            length_in_utf16_code_units: Cell::new(length_in_utf16_code_units as u32),
        }
    }

    pub(crate) fn new(string: Utf16String) -> Self {
        let length_in_utf16_code_units = string.length_in_code_units();
        // NB: Callers that need to throw a RangeError must check the length before reaching this constructor.
        assert!(length_in_utf16_code_units <= max_js_string_length());
        let length_in_utf16_code_units = length_in_utf16_code_units as u32;
        Self {
            storage: UnsafeCell::new(StringStorage {
                resolved: ManuallyDrop::new(string),
            }),
            header: CellHeaderTail::for_class(Self::CLASS),
            deferred_kind_and_flags: Cell::new(DeferredKind::None as u8),
            length_in_utf16_code_units: Cell::new(length_in_utf16_code_units),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.length_in_utf16_code_units.get() == 0
    }

    pub fn utf16_string(&self) -> Utf16String {
        self.utf16_string_in_place().clone()
    }

    /// The string's own UTF-16 string, resolving a deferred string first. It stays where it is, unchanged, for as long
    /// as the string lives, since a resolved string never changes.
    pub fn utf16_string_in_place(&self) -> &Utf16String {
        self.resolve_if_needed();

        self.resolved_utf16_string()
            .expect("a resolved string has its UTF-16 string")
    }

    pub fn property_key(&self, vm: &Vm) -> PropertyKey {
        PropertyKey::from(self.fly_string(vm))
    }

    /// The fly string of the contents of this string.
    pub fn fly_string(&self, vm: &Vm) -> Utf16FlyString {
        // OPTIMIZATION: A string that is not resolved yet resolves into the fly string of its key, so that every later
        //               key of it is its own storage. The keyed access caches of the JIT tell keys apart by that storage.
        if !self.has_deferred_kind(DeferredKind::None) {
            return self.resolve_into_fly_string(vm);
        }
        let string = self
            .resolved_utf16_string()
            .expect("a resolved string has its UTF-16 string");
        if has_fly_string_storage(string) {
            return to_utf16_fly_string(string);
        }

        let this = core::ptr::from_ref(self);
        let mut string_to_atom_cache = vm.string_to_atom_cache().borrow_mut();
        let index = (u64_hash(this.addr() as u64) as usize) & (string_to_atom_cache.len() - 1);
        let entry = &mut string_to_atom_cache[index];
        if entry.string.is_some_and(|cached| core::ptr::eq(cached.as_ptr(), this)) {
            return entry.atom.clone().expect("a cached string has its atom");
        }

        let fly_string = to_utf16_fly_string(string);
        // NB: A string whose own storage became the fly string is its own key from now on.
        if has_fly_string_storage(string) {
            return fly_string;
        }
        *entry = StringToAtomCacheEntry {
            string: Some(Gc::from_ref(self)),
            atom: Some(fly_string.clone()),
        };
        fly_string
    }

    pub fn length_in_utf16_code_units(&self) -> usize {
        self.length_in_utf16_code_units.get() as usize
    }

    #[inline]
    pub(crate) fn compare_code_units(&self, other: &Self) -> core::cmp::Ordering {
        if core::ptr::eq(self, other) {
            return core::cmp::Ordering::Equal;
        }
        match (self.deferred_kind(), other.deferred_kind()) {
            (DeferredKind::None, DeferredKind::None) => self
                .resolved_utf16_string()
                .unwrap()
                .cmp(other.resolved_utf16_string().unwrap()),
            (DeferredKind::Inline | DeferredKind::InlineLatin1, DeferredKind::Inline | DeferredKind::InlineLatin1) => {
                InlineString::bytes(self).cmp(InlineString::bytes(other))
            }
            _ => self.compare_views(other),
        }
    }

    #[inline(never)]
    fn compare_views(&self, other: &Self) -> core::cmp::Ordering {
        self.utf16_string_view()
            .as_ak_view()
            .cmp(&other.utf16_string_view().as_ak_view())
    }

    #[inline]
    pub fn code_unit_at(&self, index: usize) -> u16 {
        self.read_code_unit(index, CodeUnitAccess::First)
    }

    /// The second unit of a code point belongs to the same read. It can
    /// be in a different leaf or the next copy of a repeated pattern.
    #[inline]
    pub(super) fn code_unit_after_lead_surrogate(&self, index: usize) -> u16 {
        self.read_code_unit(index, CodeUnitAccess::AfterLeadSurrogate)
    }

    #[inline]
    fn read_code_unit(&self, index: usize, access: CodeUnitAccess) -> u16 {
        // OPTIMIZATION: A substring of a flat string stays a substring even
        //               when scanned. Adjust the index before the flat read
        //               so the whole scan can use that path.
        let source;
        let (string, index) = if self.has_deferred_kind(DeferredKind::Substring) {
            let (parent, offset) = self.as_substring().source_and_offset();
            source = parent;
            (&*source, index + offset)
        } else {
            (self, index)
        };
        if let Some(flat) = string.resolved_utf16_string() {
            return Utf16View::of_string(flat).code_unit_at(index);
        }
        string.unresolved_code_unit_at(index, access)
    }

    fn unresolved_code_unit_at(&self, mut index: usize, access: CodeUnitAccess) -> u16 {
        // OPTIMIZATION: A single read only needs one leaf. Descend iteratively, so a deep
        //               rope cannot overflow the stack. Resolve on repeated access so scans
        //               can read the remaining code units from flat storage.
        let can_descend =
            |string: &Self| matches!(access, CodeUnitAccess::AfterLeadSurrogate) || string.note_deferred_access();
        debug_assert!(index < self.length_in_utf16_code_units());
        let mut string = Gc::from_ref(self);
        loop {
            if string.has_deferred_kind(DeferredKind::Substring) {
                let (source, offset) = string.as_substring().source_and_offset();
                index += offset;
                string = source;
                continue;
            }
            if !string.has_deferred_kind(DeferredKind::Rope) || !can_descend(&string) {
                break;
            }
            let (left, right) = string.as_rope_string().halves();
            let left_length = left.length_in_utf16_code_units();
            if index < left_length {
                string = left;
            } else {
                string = right;
                index -= left_length;
            }
        }
        if let Some(pattern) = string.repeated_pattern()
            && can_descend(&string)
        {
            return pattern
                .utf16_string_view()
                .code_unit_at(index % pattern.length_in_utf16_code_units());
        }
        string.utf16_string_view().code_unit_at(index)
    }

    /// Converts to UTF-8, replacing unpaired surrogates with U+FFFD.
    pub fn to_utf8(&self) -> String {
        self.utf16_string_view().to_utf8()
    }

    pub fn get(&self, vm: &Vm, property_key: &PropertyKey) -> ThrowCompletionOr<Option<Value>> {
        if property_key.is_symbol() {
            return Ok(None);
        }

        if property_key.is_string() && property_key.as_string() == NAMES.length.as_string() {
            return Ok(Some(Value::from_f64(self.length_in_utf16_code_units() as f64)));
        }

        // CanonicalNumericIndexString in CanonicalIndexMode::IgnoreNumericRoundtrip only treats number keys as indices.
        if !property_key.is_number() {
            return Ok(None);
        }
        let index = property_key.as_number() as usize;

        let string = self.utf16_string_view();
        if string.length_in_code_units() <= index {
            return Ok(None);
        }

        let this = Gc::from_ref(self);
        Ok(Some(Value::from_string(Self::create_from_substring(
            vm, this, index, 1,
        ))))
    }

    /// A view of the string's code units. A substring that is not resolved yet is viewed in the string it was taken
    /// from, so the view must not be held across anything that can collect garbage.
    #[inline]
    pub fn utf16_string_view(&self) -> Utf16View<'_> {
        if let Some(string) = self.resolved_utf16_string() {
            return Utf16View::of_string(string);
        }
        if let Some(view) = self.inline_string_view() {
            return view;
        }
        self.unresolved_utf16_string_view()
    }

    #[inline]
    fn inline_string_view(&self) -> Option<Utf16View<'_>> {
        match self.deferred_kind() {
            DeferredKind::Inline | DeferredKind::InlineLatin1 | DeferredKind::InlineUtf16 => {
                Some(InlineString::view(self))
            }
            _ => None,
        }
    }

    fn unresolved_utf16_string_view(&self) -> Utf16View<'_> {
        if self.has_deferred_kind(DeferredKind::Substring) {
            let (source_string, offset) = self.as_substring().source_and_offset();
            // SAFETY: This substring keeps its source alive until it resolves, and resolving cannot collect
            // garbage, so the source outlives every view a caller may hold without collecting.
            let source_string = unsafe { source_string.as_non_null().as_ref() };
            return source_string
                .utf16_string_view()
                .substring_view(offset, self.length_in_utf16_code_units());
        }
        self.resolve_if_needed();
        Utf16View::of_string(
            self.resolved_utf16_string()
                .expect("a resolved string has its UTF-16 string"),
        )
    }

    /// A view of the string's own code units, resolving a rope or a substring first. Unlike utf16_string_view(), the
    /// view stays valid for as long as the string lives, since a resolved string never changes.
    pub fn resolved_utf16_string_view(&self) -> Utf16View<'_> {
        if let Some(view) = self.inline_string_view() {
            return view;
        }
        self.resolve_if_needed();
        Utf16View::of_string(
            self.resolved_utf16_string()
                .expect("a resolved string has its UTF-16 string"),
        )
    }

    fn resolved_utf16_string(&self) -> Option<&Utf16String> {
        if !self.has_deferred_kind(DeferredKind::None) {
            return None;
        }
        // SAFETY: The tag selects the resolved string, which is never replaced.
        Some(unsafe { &(*self.storage.get()).resolved })
    }

    fn set_resolved_utf16_string(&self, string: Utf16String) {
        assert!(!self.has_deferred_kind(DeferredKind::None));
        self.count_storage(size_of_new_storage(&string));
        // SAFETY: No reference to the parts escapes a read of a deferred string. They need no destructor.
        //         This is the only change to a string's external memory. Remember it for the next collection.
        unsafe {
            self.storage.get().write(StringStorage {
                resolved: ManuallyDrop::new(string),
            });
            self.set_deferred_kind(DeferredKind::None);
            libgc_api::member::remember(self);
        }
    }

    /// Counts storage that this string is about to get towards the next collection.
    fn count_storage(&self, storage_size: usize) {
        if storage_size >= MIN_COUNTED_STORAGE_SIZE {
            // NB: The callers may hold views of other strings, so this must not collect.
            // SAFETY: This is a live cell, whose heap outlives it.
            let heap = unsafe { &*capi::gc_cell_heap(core::ptr::from_ref(self).cast()) };
            capi::gc_heap_did_allocate_external_memory_without_collecting(heap, storage_size);
        }
    }

    #[inline]
    fn resolve_if_needed(&self) {
        if !self.has_deferred_kind(DeferredKind::None) {
            self.resolve();
        }
    }

    #[inline(never)]
    fn resolve(&self) {
        match self.deferred_kind() {
            DeferredKind::None => {}
            DeferredKind::Rope => self.as_rope_string().resolve(),
            DeferredKind::Substring => self.as_substring().resolve(),
            DeferredKind::Repeated => self.set_resolved_utf16_string(self.materialize_repetition()),
            DeferredKind::Inline | DeferredKind::InlineLatin1 | DeferredKind::InlineUtf16 => {
                self.set_resolved_utf16_string(InlineString::view(self).to_utf16_string());
            }
        }
    }

    /// Resolves a deferred string into the fly string of its contents rather than into storage of its own, and
    /// returns that fly string.
    #[inline(never)]
    fn resolve_into_fly_string(&self, vm: &Vm) -> Utf16FlyString {
        if self.has_deferred_kind(DeferredKind::Rope) {
            self.as_rope_string()
                .remember_key_concatenations(vm, REMEMBERED_KEY_CONCATENATION_DEPTH);
        }
        // NB: Only the pieces of a rope have to be put together to look at its characters.
        let mut rope_characters = [0; KEY_STRING_MAX_LENGTH];
        let length = self.length_in_utf16_code_units();
        let few_ascii_characters = if length > KEY_STRING_MAX_LENGTH {
            None
        } else if self.has_deferred_kind(DeferredKind::Rope) {
            self.append_ascii_characters(&mut rope_characters, &mut 0)
                .then(|| &rope_characters[..length])
        } else {
            match self.utf16_string_view() {
                Utf16View::Ascii(characters) => Some(characters),
                Utf16View::Latin1(_) | Utf16View::Utf16(_) => None,
            }
        };
        let fly_string = match few_ascii_characters {
            Some(characters) => Self::fly_string_of_few_ascii_characters(vm, characters),
            None => match self.deferred_kind() {
                DeferredKind::None => unreachable!("only deferred strings are resolved"),
                DeferredKind::Rope => to_utf16_fly_string(&self.as_rope_string().concatenation()),
                DeferredKind::Repeated => to_utf16_fly_string(&self.materialize_repetition()),
                DeferredKind::Substring => to_utf16_fly_string(&self.utf16_string_view().to_utf16_string()),
                DeferredKind::Inline | DeferredKind::InlineLatin1 | DeferredKind::InlineUtf16 => {
                    self.utf16_string_view().to_utf16_fly_string()
                }
            },
        };
        // NB: The storage is new unless something else has the fly string as well. From here on, this string does.
        let has_new_storage = fly_string.is_only_owner_of_storage();
        let string = Utf16String::from(&fly_string);
        if has_new_storage {
            self.count_storage(utf16_string_external_memory_size(&string));
        }
        self.set_resolved_utf16_string(string);
        fly_string
    }

    /// Copies the characters of this string of at most KEY_STRING_MAX_LENGTH code units into `characters` from
    /// `offset` on, and moves `offset` past them. Returns false, with some of them copied, if the string or a piece of
    /// it is not kept as ASCII.
    fn append_ascii_characters(&self, characters: &mut [u8; KEY_STRING_MAX_LENGTH], offset: &mut usize) -> bool {
        if self.has_deferred_kind(DeferredKind::Rope) {
            // NB: The halves of a rope are not empty, so a rope this short is not deep either.
            let (lhs, rhs) = self.as_rope_string().halves();
            return lhs.append_ascii_characters(characters, offset) && rhs.append_ascii_characters(characters, offset);
        }
        let Utf16View::Ascii(own_characters) = self.utf16_string_view() else {
            return false;
        };
        let destination = &mut characters[*offset..];
        if own_characters.len() <= INLINE_STRING_CAPACITY {
            copy_few_bytes(destination, own_characters);
        } else {
            destination[..own_characters.len()].copy_from_slice(own_characters);
        }
        *offset += own_characters.len();
        true
    }

    /// The fly string of the at most KEY_STRING_MAX_LENGTH ASCII `characters`.
    ///
    /// OPTIMIZATION: Programs put the same few keys together again and again, like "on" + type, and each time the key
    ///               is a new string. The VM remembers the fly strings of such keys by their characters, so finding
    ///               one again takes no storage for the characters and no lookup in AK's fly string table.
    fn fly_string_of_few_ascii_characters(vm: &Vm, characters: &[u8]) -> Utf16FlyString {
        let hash = foldhash::fast::FixedState::default().hash_one(characters);
        let index = hash as usize & (CHARACTERS_TO_ATOM_CACHE_SIZE - 1);
        let missed_before = {
            let mut cache = vm.characters_to_atom_cache().borrow_mut();
            let entry = &mut cache[index];
            if let Some(fly_string) = &entry.fly_string
                && matches!(fly_string.as_units(), Utf16StringUnits::Ascii(remembered) if remembered == characters)
            {
                entry.missed_hash = 0;
                return fly_string.clone();
            }
            core::mem::replace(&mut entry.missed_hash, hash) == hash
        };
        // NB: The few characters are looked up in AK's fly string table before they are copied into storage.
        let fly_string = Utf16View::Ascii(characters).to_utf16_fly_string();
        // NB: Keys that are only used once leave the entry to the key that is used again and again.
        if missed_before {
            vm.characters_to_atom_cache().borrow_mut()[index].fly_string = Some(fly_string.clone());
        }
        fly_string
    }

    /// The bytes of a flat string with one code unit per byte.
    #[inline(always)]
    fn flat_latin1_characters(&self) -> Option<&[u8]> {
        match self.deferred_kind() {
            DeferredKind::Inline | DeferredKind::InlineLatin1 => Some(InlineString::bytes(self)),
            DeferredKind::None => match Utf16View::of_string(self.resolved_utf16_string()?) {
                Utf16View::Ascii(characters) | Utf16View::Latin1(characters) => Some(characters),
                Utf16View::Utf16(_) => None,
            },
            DeferredKind::Rope | DeferredKind::Substring | DeferredKind::Repeated | DeferredKind::InlineUtf16 => None,
        }
    }

    fn as_rope_string(&self) -> &RopeString {
        debug_assert!(self.header_class().is_subclass_of(RopeString::CLASS));
        // SAFETY: Only RopeString creates strings that are deferred as ropes, and it starts with its PrimitiveString.
        unsafe { &*core::ptr::from_ref(self).cast::<RopeString>() }
    }

    fn as_substring(&self) -> &Substring {
        debug_assert!(self.header_class().is_subclass_of(Substring::CLASS));
        // SAFETY: Only Substring creates strings that are deferred as substrings, and it starts with its
        // PrimitiveString.
        unsafe { &*core::ptr::from_ref(self).cast::<Substring>() }
    }

    fn header_class(&self) -> &'static Class {
        class_of(Gc::from_ref(self))
    }

    // OPTIMIZATION: Testing the bits directly for one kind saves checking the range of the discriminant.
    #[inline]
    fn has_deferred_kind(&self, kind: DeferredKind) -> bool {
        self.deferred_kind_and_flags.get() & DEFERRED_KIND_MASK == kind as u8
    }

    pub fn deferred_kind(&self) -> DeferredKind {
        match self.deferred_kind_and_flags.get() & DEFERRED_KIND_MASK {
            0 => DeferredKind::None,
            1 => DeferredKind::Rope,
            2 => DeferredKind::Substring,
            3 => DeferredKind::Repeated,
            4 => DeferredKind::Inline,
            5 => DeferredKind::InlineLatin1,
            6 => DeferredKind::InlineUtf16,
            _ => unreachable!("a string has a valid deferred kind"),
        }
    }

    fn set_deferred_kind(&self, deferred_kind: DeferredKind) {
        let flags = self.deferred_kind_and_flags.get() & !DEFERRED_KIND_MASK;
        self.deferred_kind_and_flags.set(flags | deferred_kind as u8);
    }

    /// An interned string is the only interned PrimitiveString with its contents, so two interned strings are equal if
    /// and only if they are the same string. The string constants of executables and the strings typeof produces are
    /// interned; create_from_fly_string() returns the interned string if there is one.
    pub fn is_interned(&self) -> bool {
        self.deferred_kind_and_flags.get() & INTERNED_FLAG != 0
    }

    pub(crate) fn set_interned(&self) {
        assert!(self.has_deferred_kind(DeferredKind::None));
        self.deferred_kind_and_flags
            .set(self.deferred_kind_and_flags.get() | INTERNED_FLAG);
    }

    #[inline]
    pub(super) fn is_rope_or_repetition(&self) -> bool {
        self.has_deferred_kind(DeferredKind::Rope) || self.has_deferred_kind(DeferredKind::Repeated)
    }

    /// Search the whole string for a single unit. A match cannot cross a piece boundary.
    #[inline(never)]
    pub(super) fn find_unit_in_pieces<const REVERSE: bool>(&self, needle: Utf16View<'_>) -> Option<usize> {
        debug_assert_eq!(needle.length_in_code_units(), 1);
        let find = |string: &Self| {
            // OPTIMIZATION: Only the first or last copy of a repeated pattern can supply the result.
            let pattern = string.repeated_pattern();
            let source = pattern.as_deref().unwrap_or(string);
            let view = source.utf16_string_view().as_ak_view();
            if REVERSE {
                let offset = string.length_in_utf16_code_units() - view.len();
                view.rfind(needle.as_ak_view()).map(|index| offset + index)
            } else {
                view.find(needle.as_ak_view())
            }
        };

        if !self.has_deferred_kind(DeferredKind::Rope) {
            return find(self);
        }
        let (left, right) = self.as_rope_string().halves();
        // OPTIMIZATION: A search following a replacement can resolve just
        //               the edited prefix or suffix. If the longer half is
        //               still a rope, flatten the whole string in one pass.
        let longer = if left.length_in_utf16_code_units() > right.length_in_utf16_code_units() {
            left
        } else {
            right
        };
        if longer.has_deferred_kind(DeferredKind::Rope) {
            return find(self);
        }
        let find_right = || find(&right).map(|index| left.length_in_utf16_code_units() + index);
        if REVERSE {
            find_right().or_else(|| find(&left))
        } else {
            find(&left).or_else(find_right)
        }
    }

    /// The halves of this string if it is a rope and neither half is one.
    pub(super) fn halves_without_ropes(&self) -> Option<(Gc<PrimitiveString>, Gc<PrimitiveString>)> {
        if !self.has_deferred_kind(DeferredKind::Rope) {
            return None;
        }
        let (lhs, rhs) = self.as_rope_string().halves();
        let has_rope = lhs.has_deferred_kind(DeferredKind::Rope) || rhs.has_deferred_kind(DeferredKind::Rope);
        (!has_rope).then_some((lhs, rhs))
    }

    /// Returns whether this is the first read or comparison of this deferred string.
    fn note_deferred_access(&self) -> bool {
        let flags = self.deferred_kind_and_flags.get();
        self.deferred_kind_and_flags.set(flags | ACCESSED_WHILE_DEFERRED_FLAG);
        flags & ACCESSED_WHILE_DEFERRED_FLAG == 0
    }

    /// Whether this string equals `other`, which is as long as it, if one of them is a rope.
    // NB: This is not inlined, so that comparisons without ropes cost no more for it.
    #[inline(never)]
    fn equals_with_rope(&self, other: &PrimitiveString) -> bool {
        let (halves, other_halves) = (self.halves_without_ropes(), other.halves_without_ropes());
        // OPTIMIZATION: Names that programs put together from the same kinds of parts, like "name:change", have equal
        //               halves if they are equal, and the halves are often the same strings.
        if let (Some((lhs, rhs)), Some((other_lhs, other_rhs))) = (halves, other_halves)
            && lhs.length_in_utf16_code_units() == other_lhs.length_in_utf16_code_units()
        {
            return *lhs == *other_lhs && *rhs == *other_rhs;
        }
        // OPTIMIZATION: Programs put strings together only to compare them once. Compare the halves of a rope then,
        //               instead of building the string. A rope that is compared again becomes one string, which is
        //               cheaper to compare.
        if let Some(halves) = halves
            && self.note_deferred_access()
        {
            return other.is_concatenation_of(halves);
        }
        if let Some(halves) = other_halves
            && other.note_deferred_access()
        {
            return self.is_concatenation_of(halves);
        }
        self.utf16_string_view() == other.utf16_string_view()
    }

    /// Whether this string is the concatenation of `lhs` and `rhs`, which together are as long as it.
    fn is_concatenation_of(&self, (lhs, rhs): (Gc<PrimitiveString>, Gc<PrimitiveString>)) -> bool {
        let view = self.utf16_string_view();
        let (lhs, rhs) = (lhs.utf16_string_view(), rhs.utf16_string_view());
        let start = view.substring_view(0, lhs.length_in_code_units());
        let end = view.substring_view(lhs.length_in_code_units(), rhs.length_in_code_units());
        // NB: Strings that differ often have the same start, like "item-1" and "item-2".
        end == rhs && start == lhs
    }

    fn equal_contents(&self, other: &Self) -> bool {
        if self.has_deferred_kind(DeferredKind::Inline) && other.has_deferred_kind(DeferredKind::Inline) {
            return InlineString::bytes(self) == InlineString::bytes(other);
        }
        if let (Some(string), Some(other_string)) = (self.resolved_utf16_string(), other.resolved_utf16_string()) {
            return string == other_string;
        }
        if self.has_deferred_kind(DeferredKind::Rope) || other.has_deferred_kind(DeferredKind::Rope) {
            return self.equals_with_rope(other);
        }
        self.utf16_string_view() == other.utf16_string_view()
    }
}

impl PartialEq for PrimitiveString {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        core::ptr::eq(self, other)
            || (self.length_in_utf16_code_units() == other.length_in_utf16_code_units()
                && !(self.is_interned() && other.is_interned())
                && self.equal_contents(other))
    }
}

impl Eq for PrimitiveString {}

impl Utf16Display for Gc<PrimitiveString> {
    fn fmt_utf16(&self, builder: &mut Utf16StringBuilder) {
        builder.append(self.utf16_string_view());
    }
}

impl RopeString {
    pub(crate) fn new(lhs: Gc<PrimitiveString>, rhs: Gc<PrimitiveString>) -> Self {
        let parts = RopeParts {
            lhs: Member::new(lhs),
            rhs: Member::new(rhs),
        };
        let base = PrimitiveString::new_deferred(
            Self::CLASS,
            DeferredString::Rope(parts),
            lhs.length_in_utf16_code_units() + rhs.length_in_utf16_code_units(),
        );
        Self { base }
    }

    fn halves(&self) -> (Gc<PrimitiveString>, Gc<PrimitiveString>) {
        assert_eq!(self.base.deferred_kind(), DeferredKind::Rope);
        // SAFETY: An unresolved rope holds both halves. Copy the pointers before the storage can change.
        let parts = unsafe { &(*self.base.storage.get()).rope };
        (parts.lhs.get(), parts.rhs.get())
    }

    fn resolve(&self) {
        self.base.set_resolved_utf16_string(self.concatenation());
    }

    fn concatenation(&self) -> Utf16String {
        let (lhs, rhs) = self.halves();
        let string = if !lhs.has_deferred_kind(DeferredKind::Rope) && !rhs.has_deferred_kind(DeferredKind::Rope) {
            Utf16String::from_units_concatenation([
                lhs.utf16_string_view().as_units(),
                rhs.utf16_string_view().as_units(),
            ])
        } else {
            self.concatenate_pieces()
        };
        debug_assert_eq!(
            Utf16View::of_string(&string).length_in_code_units(),
            self.base.length_in_utf16_code_units()
        );
        string
    }

    /// Remembers this rope, which is about to become a property key, as the concatenation of its halves, and the
    /// ropes among its halves as the concatenations of theirs, `depth` ropes deep.
    ///
    /// OPTIMIZATION: Programs put the same key together for every access, like "on" + type, and each time the key is
    ///               a new rope that has to be resolved. JIT code looks up the two strings of a concatenation that is
    ///               a key in the VM's cache of these concatenations, and takes the string that was the key before,
    ///               which the caches of keyed accesses know by now.
    fn remember_key_concatenations(&self, vm: &Vm, depth: usize) {
        let (lhs, rhs) = self.halves();
        vm.remember_key_concatenation(lhs, rhs, Gc::from_ref(&self.base));
        if depth == 0 {
            return;
        }
        for half in [lhs, rhs] {
            if half.has_deferred_kind(DeferredKind::Rope) {
                half.as_rope_string().remember_key_concatenations(vm, depth - 1);
            }
        }
    }

    fn concatenate_pieces(&self) -> Utf16String {
        // OPTIMIZATION: The length of the string is known, so ASCII pieces go straight to their places as we find them.
        //               Only a string with other pieces has to see them all first, to choose its storage.
        if let Some(mut writer) = Utf16String::write_ascii_in_reverse(self.base.length_in_utf16_code_units()) {
            let walk = self.for_each_piece_in_reverse(|piece| {
                let Utf16StringUnits::Ascii(units) = piece else {
                    return ControlFlow::Break(());
                };
                writer.prepend(units);
                ControlFlow::Continue(())
            });
            if walk.is_continue() {
                return writer.finish();
            }
        }

        let mut pieces = SmallVec::<[Utf16StringUnits<'_>; 16]>::new();
        let _ = self.for_each_piece_in_reverse(|piece| {
            pieces.push(piece);
            ControlFlow::Continue(())
        });
        Utf16String::from_units_concatenation(pieces.iter().rev().copied())
    }

    /// Calls `visit` with the strings this rope is made of, from the last one to the first, until it breaks.
    #[cfg_attr(
        ladybird_gc_lints,
        expect(
            gc_container_on_stack,
            reason = "nothing here allocates a cell, and this rope keeps its pieces alive"
        )
    )]
    fn for_each_piece_in_reverse<'a>(
        &'a self,
        mut visit: impl FnMut(Utf16StringUnits<'a>) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        // SAFETY: The rope keeps its pieces alive until it resolves, and getting a view of one of them cannot collect
        //         garbage.
        let units_of =
            |piece: Gc<PrimitiveString>| unsafe { piece.as_non_null().as_ref() }.utf16_string_view().as_units();

        // NB: Only a rope on the right side of another one leaves a left side to come back to. A chain of appends like
        //     a + b + c has none.
        let mut pending = SmallVec::<[Gc<PrimitiveString>; 8]>::new();
        let mut current = Gc::from_ref(&self.base);
        loop {
            while current.has_deferred_kind(DeferredKind::Rope) {
                let (lhs, rhs) = current.as_rope_string().halves();
                if rhs.has_deferred_kind(DeferredKind::Rope) {
                    pending.push(lhs);
                    current = rhs;
                } else {
                    visit(units_of(rhs))?;
                    current = lhs;
                }
            }
            visit(units_of(current))?;
            let Some(left) = pending.pop() else {
                return ControlFlow::Continue(());
            };
            current = left;
        }
    }
}

impl Substring {
    pub(crate) fn new(source_string: Gc<PrimitiveString>, code_unit_offset: usize, code_unit_length: usize) -> Self {
        let parts = SubstringParts {
            source: Member::new(source_string),
            code_unit_offset: u32::try_from(code_unit_offset).expect("strings are shorter than 2^32 code units"),
        };
        let base = PrimitiveString::new_deferred(Self::CLASS, DeferredString::Substring(parts), code_unit_length);
        Self { base }
    }

    fn source_and_offset(&self) -> (Gc<PrimitiveString>, usize) {
        assert_eq!(self.base.deferred_kind(), DeferredKind::Substring);
        // SAFETY: An unresolved substring holds its source and offset. Copy both before the storage can change.
        let parts = unsafe { &(*self.base.storage.get()).substring };
        (parts.source.get(), parts.code_unit_offset as usize)
    }

    fn resolve(&self) {
        let (source_string, offset) = self.source_and_offset();
        let source_view = source_string
            .utf16_string_view()
            .substring_view(offset, self.base.length_in_utf16_code_units());

        self.base.set_resolved_utf16_string(source_view.to_utf16_string());
    }
}

// NB: Each capacity has a distinct GC cell type. The interpreter and JIT read the characters
//     at a common offset. Arrays of u16 give us the alignment needed for either encoding.
macro_rules! define_inline_string {
    ($name:ident, $size:literal) => {
        #[repr(C)]
        #[derive(Trace)]
        struct $name {
            base: PrimitiveString,
            characters: [u16; $size / 2],
        }

        const _: () = assert!(core::mem::offset_of!($name, characters) == core::mem::offset_of!(InlineString, characters));
        define_cell!($name, PrimitiveString, extends: [PrimitiveString]);
    };
}

define_inline_string!(InlineString16, 16);
define_inline_string!(InlineString48, 48);
define_inline_string!(InlineString64, 64);
define_inline_string!(InlineString128, 128);

impl InlineString {
    pub(super) const MAX_BYTE_LENGTH: usize = 128;

    /// Store the code units in the smallest inline string class that holds them.
    pub(super) fn create(vm: &Vm, view: Utf16View<'_>) -> Gc<PrimitiveString> {
        let length = view.length_in_code_units();
        let (kind, bytes) = match view {
            Utf16View::Ascii(bytes) => (DeferredKind::Inline, bytes),
            Utf16View::Latin1(bytes) => (DeferredKind::InlineLatin1, bytes),
            Utf16View::Utf16(units) => (DeferredKind::InlineUtf16, bytemuck::cast_slice(units)),
        };
        macro_rules! allocate {
            ($name:ident, $size:literal) => {{
                const _: () = assert!(!$name::CLASS.shares_allocator());
                let base = PrimitiveString::new_deferred($name::CLASS, DeferredString::Inline(kind), length);
                let mut characters = [0u16; $size / 2];
                if $size <= INLINE_STRING_CAPACITY {
                    copy_few_bytes(bytemuck::cast_slice_mut(&mut characters), bytes);
                } else {
                    bytemuck::cast_slice_mut(&mut characters)[..bytes.len()].copy_from_slice(bytes);
                }
                vm.heap().allocate(|_| $name { base, characters }).upcast()
            }};
        }
        match bytes.len() {
            0..=16 => allocate!(InlineString16, 16),
            17..=32 => allocate!(InlineString, 32),
            33..=48 => allocate!(InlineString48, 48),
            49..=64 => allocate!(InlineString64, 64),
            65..=128 => allocate!(InlineString128, 128),
            _ => unreachable!(),
        }
    }

    #[inline(always)]
    fn storage(string: &PrimitiveString) -> &[u16] {
        if let Some(inline) = downcast_ref::<_, InlineString16>(string) {
            &inline.characters
        } else if let Some(inline) = downcast_ref::<_, InlineString>(string) {
            &inline.characters
        } else if let Some(inline) = downcast_ref::<_, InlineString48>(string) {
            &inline.characters
        } else if let Some(inline) = downcast_ref::<_, InlineString64>(string) {
            &inline.characters
        } else {
            &cast_ref::<_, InlineString128>(string).characters
        }
    }

    #[inline]
    fn bytes(string: &PrimitiveString) -> &[u8] {
        let length = string.length_in_utf16_code_units();
        &bytemuck::cast_slice(Self::storage(string))[..length]
    }

    #[inline(always)]
    fn view(string: &PrimitiveString) -> Utf16View<'_> {
        let length = string.length_in_utf16_code_units();
        let kind = string.deferred_kind();
        let storage = Self::storage(string);
        match kind {
            DeferredKind::Inline => Utf16View::Ascii(&bytemuck::cast_slice(storage)[..length]),
            DeferredKind::InlineLatin1 => Utf16View::Latin1(&bytemuck::cast_slice(storage)[..length]),
            DeferredKind::InlineUtf16 => Utf16View::Utf16(&storage[..length]),
            _ => unreachable!(),
        }
    }
}
