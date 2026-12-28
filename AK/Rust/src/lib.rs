/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Rust views of shared AK data structures.

pub mod character_types;
mod column;
pub mod error;
mod fast_hash;
pub mod float_format;
pub mod format;
mod generic_lexer;
pub mod math;
pub mod perf_map;
mod region;
mod row_block;
mod scope_guard;
#[cfg(any(
    all(
        any(target_os = "linux", target_os = "macos"),
        any(target_arch = "x86_64", target_arch = "aarch64"),
        target_pointer_width = "64",
        not(miri)
    ),
    all(windows, target_arch = "x86_64", not(miri))
))]
pub mod secondary_stack;
pub mod seq_lock;
pub mod shared_memory_value;
mod slice;
pub mod stack;
mod string_conversions;
pub mod tearable_atomic;
pub mod thread_qos;
pub mod time;
pub mod unicode_utils;
mod utf16_builder;
mod utf16_case;
mod utf16_copy;
#[cfg(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_endian = "little", target_feature = "neon")
))]
mod utf16_pack;
mod utf16_search;
mod utf16_storage;
mod utf16_utf8;
mod utf16_view;
pub mod waiter_list;
#[cfg(all(windows, target_arch = "x86_64"))]
pub mod windows_code_memory;
mod word_chunk;
mod zone;
mod zone_bit_set;
mod zone_map;

pub use column::{Column, ColumnFull};
pub use fast_hash::FastHasher;
pub use generic_lexer::GenericLexer;
pub use region::{ZeroedMemory, address_space_size};
pub use row_block::{RowBlock, RowBlockFull, RowList};
pub use scope_guard::ScopeGuard;
pub use slice::{Span, SpanMut, slice_from_raw_parts, slice_from_raw_parts_mut};
pub use string_conversions::{UnsignedInteger, parse_ascii_digits};
pub use utf16_builder::Utf16StringBuilder;
pub use utf16_case::{ascii_lowercase_short_raw, try_map_latin1_case};
pub use utf16_copy::convert_latin1_to_utf16;
pub use utf16_storage::is_ascii;
pub use utf16_utf8::decode::checked::{utf16_from_wtf8, validate_utf8, validate_wtf8};
pub use utf16_utf8::decode::utf16_from_utf8;
pub use utf16_utf8::{
    append_utf16_as_utf8_up_to_unpaired_surrogate, convert_latin1_to_utf8, convert_valid_utf16_to_utf8,
    utf8_length_from_latin1, utf8_length_from_valid_utf16, validate_utf16,
};
pub use utf16_view::Utf16View;
pub use word_chunk::WordChunk;
pub use zone::{Zone, ZoneVec, ZoneVecIntoIter};
pub use zone_bit_set::ZoneBitSet;
pub use zone_map::{ZoneMap, ZoneSet};

use core::mem::MaybeUninit;
use core::ops::Range;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicU32, Ordering};
use utf16_copy::convert_utf16_to_latin1;
use utf16_storage::StorageKind;

/// Set in the raw word of a string that is not a pointer to reference-counted data: a short string, whose bytes are
/// stored inline in the word itself, or a static string, whose lowest byte is `STATIC_STRING_TAG`.
pub const SHORT_STRING_FLAG: usize = 1;
/// The lowest byte of the raw word of a static string: a string that is known when the engine is built. The word
/// holds the offset of the string's data in the table of static strings above it, in 8-byte words. A static
/// string is a fly string, and a `Utf16String` made from one shares its word. Mirrors `AK::Detail::Utf16StringBase::STATIC_STRING_TAG`.
pub const STATIC_STRING_TAG: usize = 0x81;
pub const STATIC_STRING_OFFSET_SHIFT: u32 = 8;
/// The code unit count of a short string starts immediately above the two tag bits.
pub const SHORT_STRING_LENGTH_SHIFT: u32 = 2;
/// Bits 2..4 hold the number of code units. The low two bits must
/// remain 01 so a short string can be a JavaScript property key.
pub const SHORT_STRING_LENGTH_MASK: usize = 0x1c;
pub const SHORT_LATIN1_FLAG: usize = 0x20;
pub const SHORT_UTF16_FLAG: usize = 0x40;
const MAX_SHORT_UTF16_LENGTH: usize = size_of::<usize>() / size_of::<u16>() - 1;
/// Set in `Utf16StringDataHeader::flags` when the storage holds UTF-16 code units rather than Latin-1 bytes.
pub const HAS_UTF16_STORAGE: u32 = 1;
/// Set in `Utf16StringDataHeader::flags` once `Utf16StringDataHeader::hash` holds the hash of the string.
pub const HAS_HASH: u32 = 1 << 1;
/// Set when the data has been interned in the fly-string table.
pub const IS_FLY_STRING: u32 = 1 << 2;
/// Set in `Utf16StringDataHeader::flags` when Latin-1 storage holds a byte above 0x7F. Without it, Latin-1 storage is
/// ASCII.
pub const CONTAINS_NON_ASCII: u32 = 1 << 3;
// UTF-16 storage does not use CONTAINS_NON_ASCII. Starting at that bit,
// cache the number of surrogate pairs plus one, with zero for unknown.
const PAIR_COUNT_SHIFT: u32 = 3;
/// The most code units a string can have. Unicode libraries measure text with a signed 32-bit integer.
pub const MAX_LENGTH_IN_CODE_UNITS: usize = i32::MAX as usize;

/// Mirrors `AK::Detail::Utf16StringDataHeader`. The string's storage follows it directly.
#[repr(C, align(8))]
pub struct Utf16StringDataHeader {
    pub reference_count: AtomicU32,
    pub length_in_code_units: u32,
    pub hash: AtomicU32,
    pub flags: AtomicU32,
}

const _: () = assert!(size_of::<Utf16StringDataHeader>() == 16);
const _: () = assert!(align_of::<Utf16StringDataHeader>() == 8);
const _: () = assert!(std::mem::offset_of!(Utf16StringDataHeader, reference_count) == 0);
const _: () = assert!(std::mem::offset_of!(Utf16StringDataHeader, length_in_code_units) == 4);
const _: () = assert!(std::mem::offset_of!(Utf16StringDataHeader, hash) == 8);
const _: () = assert!(std::mem::offset_of!(Utf16StringDataHeader, flags) == 12);

/// A borrowed view of an `AK::Utf16String` or `AK::Utf16FlyString`.
#[derive(Clone, Copy)]
pub enum Utf16StringUnits<'a> {
    /// One byte per code unit, all of them ASCII.
    Ascii(&'a [u8]),
    /// One byte per code unit, at least one of them above U+007F.
    Latin1(&'a [u8]),
    Utf16(&'a [u16]),
}

impl<'a> Utf16StringUnits<'a> {
    #[inline]
    pub fn len(self) -> usize {
        match self {
            Self::Ascii(units) | Self::Latin1(units) => units.len(),
            Self::Utf16(units) => units.len(),
        }
    }

    #[inline]
    pub fn is_empty(self) -> bool {
        self.len() == 0
    }

    #[inline]
    pub fn code_unit_at(self, index: usize) -> u16 {
        match self {
            Self::Ascii(units) | Self::Latin1(units) => u16::from(units[index]),
            Self::Utf16(units) => units[index],
        }
    }

    pub fn substring(self, range: Range<usize>) -> Utf16StringUnits<'a> {
        match self {
            Self::Ascii(units) => Self::Ascii(&units[range]),
            Self::Latin1(units) => {
                let units = &units[range];
                if is_ascii(units) {
                    Self::Ascii(units)
                } else {
                    Self::Latin1(units)
                }
            }
            Self::Utf16(units) => Self::Utf16(&units[range]),
        }
    }

    /// `other` must be ASCII.
    #[inline]
    pub fn eq_ignore_ascii_case(self, other: &str) -> bool {
        Utf16View::from(self).eq_ignore_ascii_case(other)
    }
}

unsafe extern "C" {
    fn ladybird_utf16_string_create_uninitialized(length: usize, has_latin1_storage: bool) -> usize;
    fn ladybird_utf16_fly_string_from_latin1(data: *const u8, length: usize) -> usize;
    fn ladybird_utf16_fly_string_from_utf16(data: *const u16, length: usize) -> usize;
    fn ladybird_utf16_fly_string_from_utf16_string(raw: usize) -> usize;
    fn ladybird_utf16_string_unref(raw: usize);
    fn ladybird_size_required_to_decode_base64(data: *const u8, length: usize, has_latin1_storage: bool) -> usize;
    fn ladybird_decode_base64_into(
        data: *const u8,
        length: usize,
        has_latin1_storage: bool,
        url: bool,
        last_chunk_handling: u8,
        output: *mut u8,
        output_length: *mut usize,
        read: *mut usize,
    ) -> u8;
    fn ladybird_encode_base64_to_utf16(data: *const u8, length: usize, url: bool, omit_padding: bool) -> usize;
    fn ladybird_release_unused_allocator_memory();
    fn ladybird_add_idle_thread_memory_release(release: extern "C" fn());
    fn ladybird_release_idle_thread_memory();
    fn ladybird_convert_to_decimal_exponential_form(
        value: f64,
        sign: *mut bool,
        fraction: *mut u64,
        exponent: *mut i32,
    );
    fn ladybird_convert_to_decimal_exponential_form_with_trailing_zeroes(
        value: f64,
        sign: *mut bool,
        fraction: *mut u64,
        exponent: *mut i32,
    );
}

// AK string data is immutable, and its reference count and cached metadata are atomic.
// The fly-string table synchronizes interning and destruction across threads.
// A raw string is never zero, which is what lets `Option` of an owner stay one word, the same as
// `AK::Optional<AK::Utf16String>`.
#[repr(transparent)]
#[derive(Debug, PartialEq, Eq)]
struct OwnedUtf16String {
    raw: NonZeroUsize,
}

impl OwnedUtf16String {
    #[inline]
    const fn empty() -> Self {
        Self {
            raw: NonZeroUsize::new(SHORT_STRING_FLAG).unwrap(),
        }
    }

    #[inline]
    unsafe fn from_raw(raw: usize) -> Self {
        Self {
            raw: NonZeroUsize::new(raw).expect("raw AK strings are never zero"),
        }
    }

    #[inline]
    fn into_raw(self) -> usize {
        let this = std::mem::ManuallyDrop::new(self);
        this.raw.get()
    }

    #[inline]
    fn compare(&self, other: &Self) -> core::cmp::Ordering {
        let left = self.raw.get();
        let right = other.raw.get();
        if left == right {
            return core::cmp::Ordering::Equal;
        }
        if (left | right) & SHORT_STRING_FLAG == 0 {
            // SAFETY: Both owners point directly to live string allocations.
            unsafe {
                return Self::compare_heap(
                    &*std::ptr::with_exposed_provenance(left),
                    &*std::ptr::with_exposed_provenance(right),
                );
            }
        } else if left & right & SHORT_STRING_FLAG != 0 {
            const WIDE_OR_STATIC: usize = (STATIC_STRING_TAG ^ SHORT_STRING_FLAG) | SHORT_UTF16_FLAG;
            if (left | right) & WIDE_OR_STATIC == 0 {
                // Place the first unit in the most significant byte. Unused
                // bytes are zero, so a final length field breaks ties for a
                // prefix followed by one or more trailing U+0000s.
                let key = |word: usize| {
                    #[cfg(target_endian = "little")]
                    let word = word.swap_bytes().rotate_left(8);
                    word & !SHORT_LATIN1_FLAG
                };
                return key(left).cmp(&key(right));
            }
            if left & right & SHORT_UTF16_FLAG != 0 {
                // Inline UTF-16 holds at most three units, with the first
                // in bits 16..32 on little-endian 64-bit targets. Swapping
                // the first and third leaves the length below all units.
                let key = |word: usize| {
                    #[cfg(all(target_endian = "little", target_pointer_width = "64"))]
                    let word = (word & 0x0000_ffff_0000_ffff) | (word.rotate_left(32) & 0xffff_0000_ffff_0000);
                    word
                };
                return key(left).cmp(&key(right));
            }
        }
        self.compare_by_units(other)
    }

    #[inline(never)]
    fn compare_by_units(&self, other: &Self) -> core::cmp::Ordering {
        Utf16View::from(self.as_units()).cmp(&Utf16View::from(other.as_units()))
    }

    #[inline(never)]
    unsafe fn compare_heap(left: &Utf16StringDataHeader, right: &Utf16StringDataHeader) -> core::cmp::Ordering {
        // SAFETY: Each header belongs to a string that stays live for this comparison.
        let (a, b) = unsafe { (units_from_header(left), units_from_header(right)) };
        Utf16View::from(a).cmp(&Utf16View::from(b))
    }

    #[inline]
    fn raw_word(&self) -> &usize {
        // SAFETY: NonZeroUsize has the same layout as usize.
        unsafe { &*std::ptr::from_ref(&self.raw).cast::<usize>() }
    }

    #[inline]
    fn as_units(&self) -> Utf16StringUnits<'_> {
        // SAFETY: This owner keeps the raw string alive for the returned lifetime.
        unsafe { nonzero_utf16_string_units(self.raw_word()) }
    }
}

impl Clone for OwnedUtf16String {
    #[inline]
    fn clone(&self) -> Self {
        // SAFETY: This owner keeps the raw string alive while adding a reference.
        unsafe { reference_utf16_string(self.raw.get()) };
        // SAFETY: The new reference is transferred to the returned owner.
        unsafe { Self::from_raw(self.raw.get()) }
    }
}

impl Drop for OwnedUtf16String {
    #[inline]
    fn drop(&mut self) {
        // SAFETY: This object owns one reference to its raw string.
        unsafe {
            release_utf16_string_with(self.raw.get(), |raw| ladybird_utf16_string_unref(raw));
        }
    }
}

/// A one-word Rust owner for the same storage as `AK::Utf16String`.
#[repr(transparent)]
pub struct Utf16String(OwnedUtf16String);

/// A one-word Rust owner for the same interned storage as `AK::Utf16FlyString`.
///
/// Two fly strings are equal exactly when their words are, which the derived comparison tells. That lets a constant
/// fly string be a pattern: see `fly_string!`.
#[repr(transparent)]
#[derive(Debug, PartialEq, Eq)]
pub struct Utf16FlyString(OwnedUtf16String);

/// The static strings, and a constant for every string that a list in Meta/static-fly-string-sources.txt has.
pub mod static_fly_strings {
    use super::{Utf16FlyString, Utf16View};

    include!(concat!(env!("OUT_DIR"), "/utf16_static_fly_strings.rs"));

    // Sample the same six code units in either storage width. Only equality can
    // confirm a match. Keep in sync with lookup_signature() in
    // Meta/Generators/generate_utf16_static_strings.py.

    #[inline]
    fn signature<T: Copy + Into<u16>>(units: &[T]) -> u32 {
        let len = units.len();
        let pack = |group: &[T; 2]| u32::from(group[0].into()) | u32::from(group[1].into()) << 16;
        let Some(first) = units.first_chunk() else {
            return u32::from(units.first().copied().map_or(0, Into::into)).wrapping_mul(0x9e37_79b9);
        };
        let middle = pack(units[len / 2 - 1..].first_chunk().unwrap());
        let last = pack(units.last_chunk().unwrap());
        let value = (pack(first) ^ (len as u32)).wrapping_mul(0x9e37_79b9).rotate_right(16) ^ last;
        let hash = value.wrapping_mul(0x85eb_ca6b) ^ middle.wrapping_mul(0xc2b2_ae35);
        hash ^ (hash >> 16)
    }

    #[inline(always)]
    #[doc(hidden)]
    pub fn lookup_static(view: Utf16View<'_>, signature: u32) -> Option<usize> {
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

    #[inline]
    #[doc(hidden)]
    pub fn view_signature(view: Utf16View<'_>) -> u32 {
        match view {
            Utf16View::Latin1(bytes) => signature(bytes),
            Utf16View::Utf16(units) => signature(units),
        }
    }
}

const _: () = assert!(size_of::<OwnedUtf16String>() == size_of::<usize>());
const _: () = assert!(align_of::<OwnedUtf16String>() == align_of::<usize>());
const _: () = assert!(size_of::<Utf16String>() == size_of::<usize>());
const _: () = assert!(align_of::<Utf16String>() == align_of::<usize>());
const _: () = assert!(size_of::<Utf16FlyString>() == size_of::<usize>());
const _: () = assert!(align_of::<Utf16FlyString>() == align_of::<usize>());
const _: () = assert!(size_of::<Option<Utf16String>>() == size_of::<usize>());
const _: () = assert!(size_of::<Option<Utf16FlyString>>() == size_of::<usize>());

const _: fn() = || {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Utf16String>();
    assert_send_sync::<Utf16FlyString>();
};

macro_rules! impl_utf16_string_owner {
    ($name:ident) => {
        impl $name {
            /// Adopts an existing C++ ownership reference without changing its count.
            ///
            /// # Safety
            ///
            /// `raw` must be a valid `AK::Utf16String` raw representation for which
            /// the caller owns one reference. The reference must not be released
            /// separately after this call.
            #[inline]
            pub unsafe fn from_raw_owned(raw: usize) -> Self {
                // SAFETY: The caller transfers a valid ownership reference.
                unsafe { Self::adopt_raw(raw) }
            }

            /// Retains a borrowed raw `AK::Utf16String` reference.
            ///
            /// # Safety
            ///
            /// `raw` must be a valid, nonzero raw representation that remains live for this call.
            #[inline]
            pub unsafe fn from_raw_borrowed(raw: usize) -> Self {
                // SAFETY: The caller keeps the string alive while adding a reference.
                unsafe { reference_utf16_string(raw) };
                // SAFETY: The new reference is transferred to the returned owner.
                unsafe { Self::from_raw_owned(raw) }
            }

            /// Whether this owner has storage outside its word that no other owner shares, at the time of the call.
            pub fn is_only_owner_of_storage(&self) -> bool {
                if !has_long_storage(self.raw_identity()) {
                    return false;
                }
                // SAFETY: A string with long storage is the address of its data, which starts with this header.
                let header =
                    unsafe { &*std::ptr::with_exposed_provenance::<Utf16StringDataHeader>(self.raw_identity()) };
                header.reference_count.load(Ordering::Relaxed) == 1
            }

            /// Transfers this owner's existing reference to the caller.
            #[inline]
            pub fn into_raw(self) -> usize {
                self.0.into_raw()
            }

            /// Returns the shared one-word identity without transferring ownership.
            #[inline]
            pub const fn raw_identity(&self) -> usize {
                self.0.raw.get()
            }

            /// The deterministic 32-bit hash used by AK's hash tables.
            #[inline]
            pub fn string_hash(&self) -> u32 {
                // SAFETY: This owner keeps the storage live during the call.
                unsafe { utf16_string_hash(self.raw_identity()) }
            }

            /// Borrows the shared Latin-1 or UTF-16 character storage directly.
            #[inline]
            pub fn as_units(&self) -> Utf16StringUnits<'_> {
                self.0.as_units()
            }

            /// Borrows UTF-16 storage, widening Latin-1 only when a UTF-16 slice is needed.
            #[inline]
            pub fn to_utf16(&self) -> std::borrow::Cow<'_, [u16]> {
                match self.as_units() {
                    Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => {
                        std::borrow::Cow::Owned(Utf16View::Latin1(units).to_utf16())
                    }
                    Utf16StringUnits::Utf16(units) => std::borrow::Cow::Borrowed(units),
                }
            }

            /// Count each surrogate pair once and each unpaired surrogate once.
            #[inline]
            pub fn length_in_code_points(&self) -> usize {
                if has_short_storage(self.raw_identity()) {
                    let raw = self.raw_identity();
                    let length = short_length(raw);
                    if raw & SHORT_UTF16_FLAG == 0 {
                        return length;
                    }
                    // At most three units can fit. Check both potential pairs
                    // in the word. Zero padding cannot contain a surrogate.
                    let pattern = if cfg!(target_endian = "little") {
                        0xdc00_d800
                    } else {
                        0xd800_dc00
                    };
                    let pair = |units: u32| units & 0xfc00_fc00 == pattern;
                    let raw = raw as u64;
                    return length - usize::from(pair((raw >> 16) as u32) | pair((raw >> 32) as u32));
                }
                // SAFETY: The owner keeps the long or static string alive.
                let header = unsafe { string_header(self.0.raw_word()) };
                let length = header.length_in_code_units as usize;
                let flags = header.flags.load(Ordering::Relaxed);
                if flags & HAS_UTF16_STORAGE == 0 {
                    return length;
                }
                let cached = flags >> PAIR_COUNT_SHIFT;
                if cached != 0 {
                    return length - (cached - 1) as usize;
                }
                // SAFETY: The UTF-16 allocation is live and initialized for its full length.
                let units = unsafe { crate::slice_from_raw_parts(header_data(header).cast(), length) };
                let pairs = utf16_utf8::count_surrogate_pairs(units);
                // All readers compute the same count from immutable storage.
                // Static strings always have their count in the generated table.
                if pairs < (u32::MAX >> PAIR_COUNT_SHIFT) as usize {
                    header
                        .flags
                        .fetch_or(((pairs as u32) + 1) << PAIR_COUNT_SHIFT, Ordering::Relaxed);
                }
                length - pairs
            }

            /// Returns whether the string has no code units.
            #[inline]
            pub fn is_empty(&self) -> bool {
                self.length_in_code_units() == 0
            }

            /// Returns the number of UTF-16 code units, which is the number of bytes of Latin-1 storage.
            #[inline]
            pub fn length_in_code_units(&self) -> usize {
                // SAFETY: The owner keeps the string alive.
                unsafe { utf16_string_length(self.raw_identity()) }
            }
        }

        impl Ord for $name {
            #[inline]
            fn cmp(&self, other: &Self) -> core::cmp::Ordering {
                self.0.compare(&other.0)
            }
        }

        impl PartialOrd for $name {
            #[inline]
            fn partial_cmp(&self, other: &Self) -> Option<core::cmp::Ordering> {
                Some(self.cmp(other))
            }
        }

        impl Default for $name {
            #[inline]
            fn default() -> Self {
                Self(OwnedUtf16String::empty())
            }
        }

        impl Clone for $name {
            #[inline]
            fn clone(&self) -> Self {
                Self(self.0.clone())
            }
        }
    };
}

impl_utf16_string_owner!(Utf16String);
impl_utf16_string_owner!(Utf16FlyString);

impl Utf16FlyString {
    #[inline]
    unsafe fn adopt_raw(raw: usize) -> Self {
        // SAFETY: The caller transfers a valid ownership reference.
        Self(unsafe { OwnedUtf16String::from_raw(raw) })
    }
}

impl Utf16String {
    #[inline]
    unsafe fn adopt_raw(raw: usize) -> Self {
        // SAFETY: The caller transfers a valid ownership reference.
        Self(unsafe { OwnedUtf16String::from_raw(raw) })
    }
}

impl Utf16String {
    /// Short and static strings are always fly strings. Long strings may have been interned since construction.
    #[inline]
    pub fn has_fly_string_storage(&self) -> bool {
        if self.raw_identity() & SHORT_STRING_FLAG != 0 {
            return true;
        }
        // SAFETY: The owner keeps the long string alive.
        let header = unsafe { string_header(self.0.raw_word()) };
        header.flags.load(Ordering::Acquire) & IS_FLY_STRING != 0
    }

    /// Creates a string in AK's native representation and initializes its storage from UTF-8.
    #[inline]
    pub fn from_utf8(string: &str) -> Self {
        if let Some(string) = Self::try_from_ascii(string.as_bytes()) {
            return string;
        }

        utf16_utf8::decode::from_non_ascii(string)
    }

    /// Creates a string in AK's native representation and initializes its storage from UTF-16, with one byte per
    /// code unit if none is above U+00FF.
    #[inline]
    pub fn from_utf16(string: &[u16]) -> Self {
        if string.len() < size_of::<usize>() {
            if let Some(short) = Self::try_short_utf16(string) {
                return short;
            }
            return Self::from_utf16_with_kind(string, StorageKind::Utf16);
        }
        Self::from_utf16_with_kind(string, StorageKind::for_utf16(string))
    }

    /// Read native-endian code units, including unaligned serialized data.
    pub fn from_utf16_ne_bytes(string: &[[u8; 2]]) -> Self {
        if string.len() < size_of::<usize>() {
            let mut units = [0; size_of::<usize>() - 1];
            for (unit, &bytes) in units.iter_mut().zip(string) {
                *unit = u16::from_ne_bytes(bytes);
            }
            return Self::from_utf16(&units[..string.len()]);
        }
        Self::from_utf16_ne_bytes_with_kind(string, StorageKind::for_utf16_ne_bytes(string))
    }

    #[inline]
    fn from_utf16_with_kind(string: &[u16], kind: StorageKind) -> Self {
        Self::from_utf16_ne_bytes_with_kind(utf16_copy::native_bytes(string), kind)
    }

    fn from_utf16_ne_bytes_with_kind(string: &[[u8; 2]], kind: StorageKind) -> Self {
        if kind != StorageKind::Utf16 {
            let result = Self::create_uninitialized(string.len(), kind);
            // SAFETY: The fresh allocation has room for one byte per unit.
            let output = unsafe { crate::slice_from_raw_parts_mut(result.long_storage().cast(), string.len()) };
            utf16_copy::convert_utf16_ne_bytes_to_latin1(string, output);
            return result;
        }

        let result = Self::create_uninitialized(string.len(), StorageKind::Utf16);
        // SAFETY: The source and destination are non-overlapping and the allocation has space for
        // exactly `string.len()` UTF-16 code units.
        unsafe { std::ptr::copy_nonoverlapping(string.as_ptr(), result.long_storage().cast(), string.len()) };
        result
    }

    /// Pack a view into a single word if it fits, without allocating or
    /// consulting the table of heap-allocated fly strings.
    #[inline]
    pub fn try_from_short_view(view: Utf16View<'_>) -> Option<Self> {
        if view.len() >= size_of::<usize>() {
            return None;
        }
        match view {
            Utf16View::Latin1(bytes) => Some(Self::from_latin1(bytes)),
            Utf16View::Utf16(units) => Self::try_short_utf16(units),
        }
    }

    /// Join two inline strings if the result still fits in one word.
    #[inline]
    pub fn try_concatenate_short(&self, other: &Self) -> Option<Self> {
        let (left, right) = (self.raw_identity(), other.raw_identity());
        if !has_short_storage(left) || !has_short_storage(right) {
            return None;
        }
        let offset = short_length(left);
        let length = offset + short_length(right);
        if (left | right) & SHORT_UTF16_FLAG != 0 {
            if length > MAX_SHORT_UTF16_LENGTH {
                return None;
            }
            let mut units = [0; MAX_SHORT_UTF16_LENGTH];
            for (piece, dest) in [(self, 0), (other, offset)] {
                let piece = piece.as_units();
                for index in 0..piece.len() {
                    units[dest + index] = piece.code_unit_at(index);
                }
            }
            return Some(Self::from_short_wide(&units[..length]));
        }
        if length >= size_of::<usize>() {
            return None;
        }
        // Unused bytes are zero. Shift the second payload past the first
        // and combine the Latin-1 flags separately from the lengths.
        let tag = SHORT_STRING_FLAG | ((left | right) & SHORT_LATIN1_FLAG) | (length << SHORT_STRING_LENGTH_SHIFT);
        #[cfg(target_endian = "little")]
        let suffix = (right & !0xff) << (offset * 8);
        #[cfg(target_endian = "big")]
        let suffix = (right & !0xff) >> (offset * 8);
        // SAFETY: Both payloads fit and the tag describes the combined bytes.
        Some(unsafe { Self::from_short_word((left & !0xff) | suffix | tag) })
    }

    /// Creates a string in AK's native representation from ASCII bytes.
    #[inline]
    pub fn from_ascii(string: &[u8]) -> Self {
        Self::try_from_ascii(string).expect("an ASCII string holds ASCII bytes")
    }

    /// Creates a string from the first `length` Latin-1 bytes of `string`.
    #[inline]
    pub fn from_latin1_prefix(string: &[u8], length: usize) -> Self {
        // OPTIMIZATION: If a whole word can be read, mask out the bytes after the prefix instead of
        //               copying a variable number of bytes into a zero-filled word.
        if length < size_of::<usize>()
            && let Some(&word) = string.first_chunk()
        {
            return Self::from_short_latin1(first_bytes_of_word(word, length), length);
        }
        Self::from_latin1(&string[..length])
    }

    /// Creates a string in AK's native representation from bytes that are known to be ASCII, without looking at them.
    ///
    /// # Safety
    ///
    /// Every byte of `string` must be ASCII.
    #[inline]
    pub unsafe fn from_ascii_unchecked(string: &[u8]) -> Self {
        debug_assert!(string.is_ascii(), "an ASCII string holds ASCII bytes");
        Self::from_ascii_without_validation(string)
    }

    /// Creates a string in AK's native representation from Latin-1 bytes, one per code unit.
    #[inline]
    pub fn from_latin1(string: &[u8]) -> Self {
        if string.len() < size_of::<usize>() {
            return Self::from_short_latin1(Self::short_string_bytes(string), string.len());
        }

        let result = Self::create_uninitialized(string.len(), StorageKind::one_byte(is_ascii(string)));
        // SAFETY: The source and destination are non-overlapping and the allocation has space for
        // exactly `string.len()` Latin-1 bytes.
        unsafe { std::ptr::copy_nonoverlapping(string.as_ptr(), result.long_storage(), string.len()) };
        result
    }

    /// Repeat the code units in their existing storage width, including any unpaired surrogates.
    pub fn repeat(&self, count: usize) -> Self {
        if count == 1 {
            return self.clone();
        }

        let units = self.as_units();
        if count == 0 || units.is_empty() {
            return Self::default();
        }
        let length = units.len().checked_mul(count).expect("UTF-16 string length overflow");
        match units {
            Utf16StringUnits::Ascii(bytes) | Utf16StringUnits::Latin1(bytes) if length < size_of::<usize>() => {
                let storage = if let [byte] = bytes {
                    first_bytes_of_word([*byte; size_of::<usize>()], length)
                } else {
                    let pattern = usize::from_le_bytes(Self::short_string_bytes(bytes));
                    let mut word = pattern;
                    for _ in 1..count {
                        word = (word << (bytes.len() * 8)) | pattern;
                    }
                    word.to_le_bytes()
                };
                Self::from_short_latin1(storage, length)
            }
            Utf16StringUnits::Ascii(bytes) | Utf16StringUnits::Latin1(bytes) => {
                let kind = StorageKind::one_byte(matches!(units, Utf16StringUnits::Ascii(_)));
                let result = Self::create_uninitialized(length, kind);
                // SAFETY: This new allocation has room for exactly `length` bytes.
                let output = unsafe { crate::slice_from_raw_parts_mut(result.long_storage().cast(), length) };
                write_repeated(output, bytes);
                result
            }
            Utf16StringUnits::Utf16(units) if length <= MAX_SHORT_UTF16_LENGTH => {
                // With count >= 2 only repetitions of a single unit fit inline.
                Self::from_utf16(&[units[0]; MAX_SHORT_UTF16_LENGTH][..length])
            }
            Utf16StringUnits::Utf16(units) => {
                let result = Self::create_uninitialized(length, StorageKind::Utf16);
                // SAFETY: This new allocation has room for exactly `length` aligned UTF-16 code units.
                let output = unsafe { crate::slice_from_raw_parts_mut(result.long_storage().cast(), length) };
                write_repeated(output, units);
                result
            }
        }
    }

    /// Creates a string in AK's native representation from the Latin-1 bytes of `pieces` one after the other, which
    /// add up to `length` bytes, copying each piece into the string's storage directly. `is_ascii` tells whether
    /// every byte is ASCII.
    #[inline]
    pub fn from_latin1_concatenation<'a>(
        length: usize,
        is_ascii: bool,
        pieces: impl IntoIterator<Item = &'a [u8]>,
    ) -> Self {
        if length < size_of::<usize>() {
            let mut bytes = [0; size_of::<usize>()];
            let mut byte_count = 0;
            for piece in pieces {
                bytes[byte_count..byte_count + piece.len()].copy_from_slice(piece);
                byte_count += piece.len();
            }
            assert_eq!(byte_count, length, "the pieces add up to the length of the string");
            assert_eq!(bytes.is_ascii(), is_ascii, "an ASCII string holds ASCII bytes");
            return Self::from_short_latin1(bytes, length);
        }

        let result = Self::create_uninitialized(length, StorageKind::one_byte(is_ascii));
        let storage = result.long_storage();
        let mut byte_count = 0;
        for piece in pieces {
            assert!(
                piece.len() <= length - byte_count,
                "the pieces add up to the length of the string"
            );
            // SAFETY: The allocation has space for `length` Latin-1 bytes, of which `byte_count` are written, and the
            // piece fits in the rest.
            unsafe { std::ptr::copy_nonoverlapping(piece.as_ptr(), storage.add(byte_count), piece.len()) };
            byte_count += piece.len();
        }
        assert_eq!(byte_count, length, "the pieces add up to the length of the string");
        // SAFETY: Every byte of the allocation is written.
        let bytes = unsafe { crate::slice_from_raw_parts(storage.cast_const(), length) };
        assert_eq!(crate::is_ascii(bytes), is_ascii, "an ASCII string holds ASCII bytes");
        result
    }

    /// Starts a string of `length` ASCII code units, whose pieces the writer takes in order from the last one to the
    /// first and copies into the string's storage directly. Returns None for lengths that AK stores without an
    /// allocation.
    pub fn write_ascii_in_reverse(length: usize) -> Option<ReverseAsciiWriter> {
        (length >= size_of::<usize>()).then(|| ReverseAsciiWriter {
            string: Self::create_uninitialized(length, StorageKind::one_byte(true)),
            length,
            start: length,
        })
    }

    /// Creates a string in AK's native representation from `pieces` one after the other, choosing canonical one-byte
    /// storage when every code unit is at most U+00FF and UTF-16 storage otherwise, and writing directly into the
    /// string's storage in a single allocation.
    ///
    /// The pieces are read twice, to measure them and to copy them, so both passes of the iterator must yield the same
    /// ones. If they do not, this panics, or the string is of the pieces of the second pass in the storage that the
    /// first pass chose.
    pub fn from_units_concatenation<'a, I>(pieces: I) -> Self
    where
        I: IntoIterator<Item = Utf16StringUnits<'a>>,
        I::IntoIter: Clone,
    {
        let iter = pieces.into_iter();
        let mut length = 0usize;
        let mut kind = StorageKind::Ascii;
        for piece in iter.clone() {
            length = length.checked_add(piece.len()).expect("UTF-16 string length overflow");
            match piece {
                Utf16StringUnits::Latin1(units) if kind == StorageKind::Ascii => {
                    kind = StorageKind::one_byte(is_ascii(units));
                }
                Utf16StringUnits::Utf16(units) if kind != StorageKind::Utf16 => {
                    let piece_kind = StorageKind::for_utf16(units);
                    if piece_kind != StorageKind::Ascii {
                        kind = piece_kind;
                    }
                }
                _ => {}
            }
        }

        if kind == StorageKind::Utf16 {
            if length <= MAX_SHORT_UTF16_LENGTH {
                let mut units = [0; MAX_SHORT_UTF16_LENGTH];
                let mut offset = 0;
                for piece in iter {
                    for index in 0..piece.len() {
                        units[offset] = piece.code_unit_at(index);
                        offset += 1;
                    }
                }
                assert_eq!(offset, length, "the pieces add up to the length of the string");
                return Self::from_utf16(&units[..length]);
            }
            let result = Self::create_uninitialized(length, StorageKind::Utf16);
            let storage = result.long_storage().cast::<u16>();
            let mut offset = 0usize;
            for piece in iter {
                assert!(
                    piece.len() <= length - offset,
                    "the pieces add up to the length of the string"
                );
                match piece {
                    Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => {
                        // SAFETY: The piece fits in the remaining capacity, and
                        // this allocation has UTF-16 storage.
                        let output =
                            unsafe { crate::slice_from_raw_parts_mut(storage.add(offset).cast(), units.len()) };
                        offset += convert_latin1_to_utf16(units, output);
                    }
                    Utf16StringUnits::Utf16(units) => {
                        // SAFETY: `offset + units.len() <= length`, and source/destination do not overlap.
                        unsafe { std::ptr::copy_nonoverlapping(units.as_ptr(), storage.add(offset), units.len()) };
                        offset += units.len();
                    }
                }
            }
            assert_eq!(offset, length, "the pieces add up to the length of the string");
            return result;
        }

        let is_ascii = kind == StorageKind::Ascii;
        if length < size_of::<usize>() {
            let mut bytes = [0u8; size_of::<usize>()];
            let mut offset = 0usize;
            let mut widest_unit = 0u16;
            for piece in iter {
                match piece {
                    Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => {
                        bytes[offset..offset + units.len()].copy_from_slice(units);
                        offset += units.len();
                    }
                    Utf16StringUnits::Utf16(units) => {
                        for (index, &code_unit) in units.iter().enumerate() {
                            bytes[offset + index] = code_unit as u8;
                            widest_unit |= code_unit;
                        }
                        offset += units.len();
                    }
                }
            }
            assert_eq!(offset, length, "the pieces add up to the length of the string");
            // NB: The pieces are read twice, and nothing makes an iterator yield the same ones both times.
            assert!(
                widest_unit <= 0xff && bytes.is_ascii() == is_ascii,
                "the pieces are the ones that were measured"
            );
            return Self::from_short_latin1(bytes, length);
        }

        let result = Self::create_uninitialized(length, StorageKind::one_byte(is_ascii));
        let storage = result.long_storage();
        let mut offset = 0usize;
        let mut widest_unit = 0u16;
        for piece in iter {
            assert!(
                piece.len() <= length - offset,
                "the pieces add up to the length of the string"
            );
            match piece {
                Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => {
                    // SAFETY: `offset + units.len() <= length`, and source/destination do not overlap.
                    unsafe { std::ptr::copy_nonoverlapping(units.as_ptr(), storage.add(offset), units.len()) };
                    offset += units.len();
                }
                Utf16StringUnits::Utf16(units) => {
                    for (index, &code_unit) in units.iter().enumerate() {
                        // SAFETY: `offset + units.len() <= length`, and every code unit was checked <= 0xff.
                        unsafe { storage.add(offset + index).write(code_unit as u8) };
                        widest_unit |= code_unit;
                    }
                    offset += units.len();
                }
            }
        }
        assert_eq!(offset, length, "the pieces add up to the length of the string");
        // NB: The pieces are read twice, and nothing makes an iterator yield the same ones both times.
        assert!(widest_unit <= 0xff, "the pieces are the ones that were measured");
        if is_ascii {
            // SAFETY: Every byte of the allocation is written.
            let bytes = unsafe { crate::slice_from_raw_parts(storage.cast_const(), length) };
            assert!(crate::is_ascii(bytes), "the pieces are the ones that were measured");
        }
        result
    }

    /// Creates a string in AK's native representation of `length` ASCII bytes, which `fill` writes into the string's
    /// storage directly.
    pub fn from_ascii_with(length: usize, fill: impl FnOnce(&mut [u8])) -> Self {
        if length < size_of::<usize>() {
            let mut bytes = [0; size_of::<usize>()];
            fill(&mut bytes[..length]);
            assert!(bytes.is_ascii(), "an ASCII string holds ASCII bytes");
            return Self::from_short_ascii(bytes, length);
        }

        let result = Self::create_uninitialized(length, StorageKind::Ascii);
        // SAFETY: The allocation has space for exactly `length` ASCII bytes, which are zeroed before they are lent out.
        let storage = unsafe {
            std::ptr::write_bytes(result.long_storage(), 0, length);
            crate::slice_from_raw_parts_mut(result.long_storage(), length)
        };
        fill(storage);
        assert!(is_ascii(storage), "an ASCII string holds ASCII bytes");
        result
    }

    #[inline(always)]
    fn try_short_utf16(string: &[u16]) -> Option<Self> {
        debug_assert!(string.len() < size_of::<usize>());
        let word = if let Some(first) = string.first_chunk::<4>() {
            if StorageKind::for_utf16(string) == StorageKind::Utf16 {
                return None;
            }
            let last = string.last_chunk::<4>().unwrap();
            let (low, high) = pack_latin1_ends(first, last);
            low as usize | ((high as usize) << ((string.len() - 4) * 8))
        } else {
            let (word, bits) = match string {
                [a, b, c] => (*a as usize | (*b as usize) << 8 | (*c as usize) << 16, a | b | c),
                [a, b] => (*a as usize | (*b as usize) << 8, a | b),
                [a] => (*a as usize, *a),
                _ => return Some(Self::default()),
            };
            if bits > 0xff {
                return (string.len() <= MAX_SHORT_UTF16_LENGTH).then(|| Self::from_short_wide(string));
            }
            // Bit 7 is set in the combined units iff some byte is non-ASCII.
            let flag = (bits as usize >> 2) & SHORT_LATIN1_FLAG;
            // SAFETY: All code units fit in one byte and the tag records
            // whether the string contains non-ASCII bytes.
            return Some(unsafe { Self::from_short_word(short_string_word(word.to_le_bytes(), string.len()) | flag) });
        };
        Some(Self::from_short_latin1(word.to_le_bytes(), string.len()))
    }

    #[inline]
    fn try_from_ascii(string: &[u8]) -> Option<Self> {
        if string.len() < size_of::<usize>() {
            // A short string fits in one word. Check all its bytes together, including the zero padding.
            let bytes = Self::short_string_bytes(string);
            return bytes.is_ascii().then(|| Self::from_short_ascii(bytes, string.len()));
        }
        is_ascii(string).then(|| Self::from_ascii_without_validation(string))
    }

    #[inline]
    fn from_ascii_without_validation(string: &[u8]) -> Self {
        if string.len() < size_of::<usize>() {
            return Self::from_short_ascii(Self::short_string_bytes(string), string.len());
        }

        let result = Self::create_uninitialized(string.len(), StorageKind::Ascii);
        // SAFETY: The source and destination are non-overlapping and the allocation has space for
        // exactly `string.len()` ASCII bytes.
        unsafe { std::ptr::copy_nonoverlapping(string.as_ptr(), result.long_storage(), string.len()) };
        result
    }

    #[inline]
    fn short_string_bytes(string: &[u8]) -> [u8; size_of::<usize>()] {
        debug_assert!(string.len() < size_of::<usize>());
        // Read the two ends of the slice with fixed-size loads. Overlapping bytes land at the
        // same position in the word, and no load needs padding beyond the end of the string.
        let word = if let Some(first) = string.first_chunk::<4>() {
            let last = string.last_chunk::<4>().unwrap();
            u32::from_le_bytes(*first) as usize | ((u32::from_le_bytes(*last) as usize) << ((string.len() - 4) * 8))
        } else if let Some(first) = string.first_chunk::<2>() {
            let last = string.last_chunk::<2>().unwrap();
            u16::from_le_bytes(*first) as usize | ((u16::from_le_bytes(*last) as usize) << ((string.len() - 2) * 8))
        } else {
            string.first().copied().unwrap_or_default() as usize
        };
        word.to_le_bytes()
    }

    /// The word is an inline string with canonical width and zero padding.
    #[inline]
    unsafe fn from_short_word(raw: usize) -> Self {
        // SAFETY: The caller constructed a valid inline representation.
        let string = unsafe { Self::from_raw_owned(raw) };
        // Listed non-ASCII literals have a static identity. The check
        // folds away when all listed strings are too long to fit inline.
        if *static_fly_strings::STATIC_STRING_LENGTHS.start() < size_of::<usize>() && !has_short_ascii_storage(raw) {
            let view = Utf16View::from(string.as_units());
            let signature = static_fly_strings::view_signature(view);
            if let Some(raw) = static_fly_strings::lookup_static(view, signature) {
                // SAFETY: The lookup returned an entry of the static table.
                return unsafe { Self::from_raw_owned(raw) };
            }
        }
        string
    }

    #[inline]
    fn from_short_wide(units: &[u16]) -> Self {
        assert!(units.len() <= MAX_SHORT_UTF16_LENGTH);
        let tag = SHORT_STRING_FLAG | SHORT_UTF16_FLAG | (units.len() << SHORT_STRING_LENGTH_SHIFT);
        // Keep the first u16 aligned, leaving one padding byte next to the tag.
        #[cfg(target_endian = "little")]
        let characters = match units {
            [a, b, c] => (*a as u64) << 16 | (*b as u64) << 32 | (*c as u64) << 48,
            [a, b] => (*a as u64) << 16 | (*b as u64) << 32,
            [a] => (*a as u64) << 16,
            _ => unreachable!(),
        } as usize;
        #[cfg(target_endian = "big")]
        let characters = units.iter().enumerate().fold(0, |word, (i, &unit)| {
            word | ((unit as usize) << ((MAX_SHORT_UTF16_LENGTH - i) * 16))
        });
        // SAFETY: All units are stored inline, and the unused lanes are zero.
        unsafe { Self::from_short_word(characters | tag) }
    }

    #[inline]
    fn from_short_latin1(bytes: [u8; size_of::<usize>()], length: usize) -> Self {
        debug_assert!(bytes[length..].iter().all(|&byte| byte == 0));
        let flag = if bytes.is_ascii() { 0 } else { SHORT_LATIN1_FLAG };
        // SAFETY: The tag records whether the inline bytes contain any non-ASCII units.
        unsafe { Self::from_short_word(short_string_word(bytes, length) | flag) }
    }

    /// The first `length` bytes are ASCII and the remaining bytes are zero.
    #[inline]
    fn from_short_ascii(bytes: [u8; size_of::<usize>()], length: usize) -> Self {
        debug_assert!(bytes.is_ascii() && bytes[length..].iter().all(|&byte| byte == 0));
        let raw = short_string_word(bytes, length);
        // SAFETY: The constructed word is AK's short-string representation and owns no allocation.
        unsafe { Self::from_raw_owned(raw) }
    }

    fn create_uninitialized(length: usize, kind: StorageKind) -> Self {
        assert!(length <= MAX_LENGTH_IN_CODE_UNITS);
        let has_latin1_storage = kind != StorageKind::Utf16;
        let unit_size = if has_latin1_storage { 1 } else { size_of::<u16>() };
        assert!(length <= (isize::MAX as usize - size_of::<Utf16StringDataHeader>()) / unit_size);
        // SAFETY: C++ returns a fully initialized native string owner with trailing storage sized
        // for `length` units. The caller initializes that storage before publishing the owner.
        let raw = unsafe { ladybird_utf16_string_create_uninitialized(length, has_latin1_storage) };
        if kind == StorageKind::Latin1 {
            // SAFETY: The new string is the address of its data, which starts with this header and is not shared yet.
            let header = unsafe { &*std::ptr::with_exposed_provenance::<Utf16StringDataHeader>(raw) };
            // Latin-1 allocations start with all flags clear.
            header.flags.store(CONTAINS_NON_ASCII, Ordering::Relaxed);
        }
        // SAFETY: The allocator transfers one ownership reference.
        unsafe { Self::from_raw_owned(raw) }
    }

    #[inline]
    fn long_storage(&self) -> *mut u8 {
        debug_assert!(has_long_storage(self.raw_identity()));
        std::ptr::with_exposed_provenance_mut::<u8>(self.raw_identity())
            .wrapping_add(size_of::<Utf16StringDataHeader>())
    }
}

/// Gives the memory the calling thread freed back to the system. The allocator otherwise keeps it until the thread
/// allocates again, so a thread that made large transient allocations calls this once it goes idle.
pub fn release_unused_allocator_memory() {
    // SAFETY: Takes no arguments, and any thread may call it.
    unsafe { ladybird_release_unused_allocator_memory() }
}

/// Adds a function that a thread pool calls on a thread that goes idle (see `release_idle_thread_memory()`). It gives
/// back the memory that the calling thread keeps outside the allocator for its next jobs, and does nothing on a thread
/// that keeps none. Adding a function a second time does nothing.
pub fn add_idle_thread_memory_release(release: extern "C" fn()) {
    // SAFETY: Any thread may add a function, which stays valid for as long as the process runs.
    unsafe { ladybird_add_idle_thread_memory_release(release) }
}

/// Calls all the functions added with `add_idle_thread_memory_release()` on the calling thread.
pub fn release_idle_thread_memory() {
    // SAFETY: Takes no arguments, and any thread may call it.
    unsafe { ladybird_release_idle_thread_memory() }
}

#[cfg(ladybird_links_ak)]
unsafe extern "C" {
    fn ladybird_report_main_returned_error(message: *const u8, length: usize);
}

/// Records the message in a crash report of the process as the error its main returned, for a process that is about to
/// exit with a non-zero status without returning from main. Does nothing in a build that does not link AK.
pub fn report_main_returned_error(message: &str) {
    // SAFETY: The message is copied before this returns.
    #[cfg(ladybird_links_ak)]
    unsafe {
        ladybird_report_main_returned_error(message.as_ptr(), message.len());
    }
    #[cfg(not(ladybird_links_ak))]
    let _ = message;
}

/// Maps in, in one go, the pages of the room `vector` has past its elements for `additional` more, for writes about to
/// fill it: a vector a large write grows into fresh memory then takes its pages at once rather than a fault at a time.
/// Where the system cannot, the writes map them in as they come.
pub fn populate_room_for_write<T>(vector: &mut Vec<T>, additional: usize) {
    #[cfg(target_os = "linux")]
    {
        unsafe extern "C" {
            fn madvise(address: *mut core::ffi::c_void, length: usize, advice: core::ffi::c_int) -> core::ffi::c_int;
            fn getpagesize() -> core::ffi::c_int;
        }
        const MADV_POPULATE_WRITE: core::ffi::c_int = 23;
        let room = vector.spare_capacity_mut();
        let length = additional.min(room.len());
        let room = &mut room[..length];
        let (start, end) = (
            room.as_mut_ptr() as usize,
            room.as_mut_ptr() as usize + size_of_val(room),
        );
        // SAFETY: Takes no arguments.
        let page_size = unsafe { getpagesize() } as usize;
        let (start, end) = (start.next_multiple_of(page_size), end / page_size * page_size);
        if start < end {
            // SAFETY: The pages lie in unused capacity the vector owns, and mapping them in changes nothing the vector
            //         reads. It only fails where the kernel is too old to know the advice, which leaves the faults to
            //         the first writes.
            unsafe { madvise(start as *mut core::ffi::c_void, end - start, MADV_POPULATE_WRITE) };
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (vector, additional);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecimalExponentialForm {
    pub sign: bool,
    pub fraction: u64,
    pub exponent: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoveTrailingZeroes {
    No,
    Yes,
}

#[inline]
pub fn convert_to_decimal_exponential_form(
    value: f64,
    remove_trailing_zeroes: RemoveTrailingZeroes,
) -> DecimalExponentialForm {
    assert!(value.is_finite());
    let mut form = DecimalExponentialForm {
        sign: false,
        fraction: 0,
        exponent: 0,
    };
    let convert = match remove_trailing_zeroes {
        RemoveTrailingZeroes::Yes => ladybird_convert_to_decimal_exponential_form,
        RemoveTrailingZeroes::No => ladybird_convert_to_decimal_exponential_form_with_trailing_zeroes,
    };
    // SAFETY: The outputs live for the duration of the call.
    unsafe {
        convert(
            value,
            &raw mut form.sign,
            &raw mut form.fraction,
            &raw mut form.exponent,
        );
    }
    form
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Base64Alphabet {
    Base64,
    Base64Url,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum LastChunkHandling {
    Loose,
    Strict,
    StopBeforePartial,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Base64DecodeError {
    ExtraBits,
    InputRemainder,
    InvalidCharacter,
    InvalidData,
}

pub struct Base64DecodeResult {
    pub bytes: Vec<u8>,
    pub read: usize,
    pub error: Option<Base64DecodeError>,
}

fn raw_units(string: Utf16StringUnits<'_>) -> (*const u8, usize, bool) {
    match string {
        Utf16StringUnits::Ascii(bytes) | Utf16StringUnits::Latin1(bytes) => (bytes.as_ptr(), bytes.len(), true),
        Utf16StringUnits::Utf16(units) => (units.as_ptr().cast(), units.len(), false),
    }
}

pub fn decode_base64(
    input: Utf16StringUnits<'_>,
    alphabet: Base64Alphabet,
    last_chunk_handling: LastChunkHandling,
    max_length: Option<usize>,
) -> Base64DecodeResult {
    let (data, length, has_latin1_storage) = raw_units(input);
    let capacity = max_length.unwrap_or_else(|| {
        // SAFETY: The string's storage remains alive for the duration of the call.
        unsafe { ladybird_size_required_to_decode_base64(data, length, has_latin1_storage) }
    });

    let mut bytes = Vec::with_capacity(capacity);
    let mut output_length = capacity;
    let mut read = 0;
    // SAFETY: The string's storage remains alive for the duration of the call, and the output has room for
    // `capacity` bytes, of which the call writes the first `output_length`.
    let error = unsafe {
        ladybird_decode_base64_into(
            data,
            length,
            has_latin1_storage,
            alphabet == Base64Alphabet::Base64Url,
            last_chunk_handling as u8,
            bytes.as_mut_ptr(),
            &raw mut output_length,
            &raw mut read,
        )
    };
    assert!(output_length <= capacity);
    // SAFETY: The call initialized the first `output_length` bytes.
    unsafe { bytes.set_len(output_length) };

    let error = match error {
        0 => None,
        1 => Some(Base64DecodeError::ExtraBits),
        2 => Some(Base64DecodeError::InputRemainder),
        3 => Some(Base64DecodeError::InvalidCharacter),
        _ => Some(Base64DecodeError::InvalidData),
    };
    Base64DecodeResult { bytes, read, error }
}

pub fn encode_base64(input: &[u8], alphabet: Base64Alphabet, omit_padding: bool) -> Utf16String {
    // SAFETY: The slice remains alive for the duration of the call.
    let raw = unsafe {
        ladybird_encode_base64_to_utf16(
            input.as_ptr(),
            input.len(),
            alphabet == Base64Alphabet::Base64Url,
            omit_padding,
        )
    };
    // SAFETY: The constructor transfers one ownership reference.
    unsafe { Utf16String::from_raw_owned(raw) }
}

impl Utf16FlyString {
    /// The static string with its data at the given offset in the table of static strings, in 8-byte words. Only the
    /// code that Meta/Generators/generate_utf16_static_strings.py generates knows the offsets: use `fly_string!`.
    ///
    /// # Safety
    ///
    /// `offset` must be the offset of the data of a static string, not one inside it.
    #[doc(hidden)]
    pub const unsafe fn from_static_string_offset(offset: u32) -> Self {
        assert!((offset as usize) * 2 < static_fly_strings::UTF16_STATIC_STRING_DATA_LENGTH);
        let raw = ((offset as usize) << STATIC_STRING_OFFSET_SHIFT) | STATIC_STRING_TAG;
        Self(OwnedUtf16String {
            raw: NonZeroUsize::new(raw).unwrap(),
        })
    }

    /// The fly string of a literal that fits a short string. Use `fly_string!`.
    #[doc(hidden)]
    pub const fn from_short_ascii_literal(string: &str) -> Self {
        let Some(raw) = utf16_short_string_raw(string) else {
            panic!(
                "The string is not a static string. To make it one, add it to a list that Meta/static-fly-string-sources.txt names."
            );
        };
        Self(OwnedUtf16String {
            raw: NonZeroUsize::new(raw).unwrap(),
        })
    }

    /// Whether this is a static string: one that is known when the engine is built.
    #[inline]
    pub const fn has_static_storage(&self) -> bool {
        is_static_string(self.0.raw.get())
    }

    /// Returns a fly string when the prefix is ASCII and fits in a word.
    #[inline(always)]
    pub fn try_from_short_ascii_prefix(string: &[u8], length: usize) -> Option<Self> {
        if length >= size_of::<usize>() {
            return None;
        }
        // OPTIMIZATION: If a whole word can be read, mask out the bytes after the prefix instead of
        //               copying a variable number of bytes into a zero-filled word.
        let bytes = if let Some(&word) = string.first_chunk() {
            first_bytes_of_word(word, length)
        } else {
            Utf16String::short_string_bytes(string.get(..length)?)
        };
        // NB: Short strings already have the canonical representation of a fly string.
        bytes
            .is_ascii()
            .then(|| Self(Utf16String::from_short_ascii(bytes, length).0))
    }

    /// Interns UTF-8 text without a temporary string for ASCII and short non-ASCII inputs.
    #[inline]
    pub fn from_utf8(string: &str) -> Self {
        if let [byte] = string.as_bytes() {
            let mut bytes = [0; size_of::<usize>()];
            bytes[0] = *byte;
            return Self(Utf16String::from_short_ascii(bytes, 1).0);
        }
        Self::try_from_ascii(string.as_bytes()).unwrap_or_else(|| utf16_utf8::decode::intern_non_ascii(string))
    }

    #[inline]
    fn try_from_ascii(string: &[u8]) -> Option<Self> {
        if string.len() < size_of::<usize>() {
            return Utf16String::try_from_ascii(string).map(|short| Self(short.0));
        }
        is_ascii(string).then(|| Self::intern_latin1(string))
    }

    /// Interns one byte per code unit, including values above U+007F.
    #[inline]
    pub fn from_latin1(string: &[u8]) -> Self {
        if string.len() < size_of::<usize>() {
            return Self(Utf16String::from_latin1(string).0);
        }
        Self::intern_latin1(string)
    }

    #[inline]
    fn intern_latin1(string: &[u8]) -> Self {
        // SAFETY: The slice remains alive for the duration of the call.
        let raw = unsafe { ladybird_utf16_fly_string_from_latin1(string.as_ptr(), string.len()) };
        // SAFETY: The constructor transfers one ownership reference.
        unsafe { Self::from_raw_owned(raw) }
    }

    /// Creates a string through AK's authoritative UTF-16 fly-string table.
    #[inline]
    pub fn from_utf16(string: &[u16]) -> Self {
        if string.len() < size_of::<usize>()
            && let Some(short) = Utf16String::try_short_utf16(string)
        {
            return Self(short.0);
        }

        // SAFETY: The slice remains alive for the duration of the call.
        let raw = unsafe { ladybird_utf16_fly_string_from_utf16(string.as_ptr(), string.len()) };
        // SAFETY: The constructor transfers one ownership reference.
        unsafe { Self::from_raw_owned(raw) }
    }

    /// Mirrors the AK::Utf16FlyString constructor from a Utf16String: the fly string with the contents of `string`,
    /// which is the storage of `string` itself if AK's fly-string table has no equal string yet.
    #[inline]
    pub fn from_utf16_string(string: &Utf16String) -> Self {
        if string.has_fly_string_storage() {
            return Self(string.0.clone());
        }

        // SAFETY: The string keeps its storage alive for the duration of the call, which adds a reference of its own.
        let raw = unsafe { ladybird_utf16_fly_string_from_utf16_string(string.raw_identity()) };
        // SAFETY: The constructor transfers one ownership reference.
        unsafe { Self::from_raw_owned(raw) }
    }
}

// A single code unit becomes a byte fill or a vector broadcast. For longer patterns
// double the initialized prefix with each copy, truncating only the last copy.
fn write_repeated<T: Copy>(output: &mut [MaybeUninit<T>], pattern: &[T]) {
    if let [unit] = pattern {
        output.fill(MaybeUninit::new(*unit));
        return;
    }
    assert!(!pattern.is_empty());
    output[..pattern.len()].write_copy_of_slice(pattern);
    repeat_prefix(output, pattern.len());
}

/// Fill the rest of a buffer by repeating the first `length` elements.
fn repeat_prefix<T: Copy>(output: &mut [T], length: usize) {
    assert!((1..=output.len()).contains(&length));
    if length == 1 {
        output.fill(output[0]);
        return;
    }
    let mut written = length;
    while written < output.len() {
        let (prefix, rest) = output.split_at_mut(written);
        let length = written.min(rest.len());
        rest[..length].copy_from_slice(&prefix[..length]);
        written += length;
    }
}

#[inline]
fn pack_latin1_ends(first: &[u16; 4], last: &[u16; 4]) -> (u32, u32) {
    #[cfg(target_arch = "x86_64")]
    {
        use core::arch::x86_64::*;
        // SAFETY: Each input has exactly four units, all in 0..=255.
        // Each end lands in the low four bytes of one half of the
        // packed vector. x86-64 always has SSE2.
        unsafe {
            let first = _mm_loadl_epi64(first.as_ptr().cast());
            let last = _mm_loadl_epi64(last.as_ptr().cast());
            let bytes = utf16_pack::x86::pack_bytes(first, last);
            (
                _mm_cvtsi128_si32(bytes) as u32,
                _mm_cvtsi128_si32(_mm_srli_si128::<8>(bytes)) as u32,
            )
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let pack = |units: &[u16; 4]| u32::from_le_bytes(units.map(|unit| unit as u8));
        (pack(first), pack(last))
    }
}

#[inline]
fn first_bytes_of_word(bytes: [u8; size_of::<usize>()], length: usize) -> [u8; size_of::<usize>()] {
    debug_assert!(length < size_of::<usize>());
    let mask = (1usize << (length * 8)) - 1;
    (usize::from_le_bytes(bytes) & mask).to_le_bytes()
}

// The tag occupies the low byte. On little-endian machines, move the characters up a
// byte in the word so the compiler can read them all with a single load.
#[inline]
fn short_string_word(bytes: [u8; size_of::<usize>()], length: usize) -> usize {
    assert!(length < size_of::<usize>());
    let tag = (length << SHORT_STRING_LENGTH_SHIFT) | SHORT_STRING_FLAG;
    let characters = usize::from_ne_bytes(bytes);
    #[cfg(target_endian = "little")]
    let characters = characters << 8;
    characters | tag
}

/// The raw word of the fly string of a literal that fits a short string. Use `fly_string_raw!`.
#[doc(hidden)]
pub const fn short_ascii_literal_raw(string: &str) -> usize {
    match utf16_short_string_raw(string) {
        Some(raw) => raw,
        None => panic!("the string is not a static string, and does not fit a short string"),
    }
}

/// Returns the one-word representation of the fly string of `string`, if it is a constant: a short string, or a static
/// string. This is for a string that a constant holds. For a literal, use `fly_string!`.
// NB: This is inline, so that the table of entries is in no binary whose code only calls this at compile time.
#[inline]
pub const fn utf16_constant_fly_string_raw(string: &str) -> Option<usize> {
    if let Some(raw) = utf16_short_string_raw(string) {
        return Some(raw);
    }

    let entries = &static_fly_strings::UTF16_STATIC_STRING_ENTRIES;
    let string = string.as_bytes();
    let (mut low, mut high) = (0, entries.len());
    while low < high {
        let middle = low + (high - low) / 2;
        let entry = entries[middle].0.as_bytes();

        // Compare the bytes, then the lengths, which is the order of the entries.
        let mut order = 0i32;
        let mut index = 0;
        while order == 0 && index < string.len() && index < entry.len() {
            order = string[index] as i32 - entry[index] as i32;
            index += 1;
        }
        if order == 0 {
            if string.len() == entry.len() {
                let offset = entries[middle].1 as usize;
                return Some((offset << STATIC_STRING_OFFSET_SHIFT) | STATIC_STRING_TAG);
            }
            order = if string.len() < entry.len() { -1 } else { 1 };
        }
        if order < 0 {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    None
}

/// Returns AK's one-word representation for a short ASCII string.
pub const fn utf16_short_string_raw(string: &str) -> Option<usize> {
    let bytes = string.as_bytes();
    if bytes.len() >= size_of::<usize>() {
        return None;
    }

    let mut raw = (bytes.len() << SHORT_STRING_LENGTH_SHIFT) | SHORT_STRING_FLAG;
    let mut index = 0;
    while index < bytes.len() {
        if !bytes[index].is_ascii() {
            return None;
        }
        #[cfg(target_endian = "little")]
        {
            raw |= (bytes[index] as usize) << ((index + 1) * 8);
        }
        #[cfg(target_endian = "big")]
        {
            raw |= (bytes[index] as usize) << ((size_of::<usize>() - index - 1) * 8);
        }
        index += 1;
    }
    Some(raw)
}

/// Writes a string of ASCII code units from its end to its start (see `Utf16String::write_ascii_in_reverse()`).
pub struct ReverseAsciiWriter {
    string: Utf16String,
    length: usize,
    /// How many code units are still to be written, all in front of those that are.
    start: usize,
}

impl ReverseAsciiWriter {
    /// Puts `units` in front of what is written so far.
    #[inline]
    pub fn prepend(&mut self, units: &[u8]) {
        self.start = self
            .start
            .checked_sub(units.len())
            .expect("the pieces add up to the length of the string");
        // SAFETY: The allocation has space for `length` bytes, and the units fit in front of those written so far.
        unsafe {
            let place = self.string.long_storage().add(self.start);
            std::ptr::copy_nonoverlapping(units.as_ptr(), place, units.len());
        }
    }

    pub fn finish(self) -> Utf16String {
        assert_eq!(self.start, 0, "the pieces add up to the length of the string");
        // SAFETY: Every byte of the allocation is written.
        let bytes = unsafe { crate::slice_from_raw_parts(self.string.long_storage().cast_const(), self.length) };
        assert!(bytes.is_ascii(), "the ASCII pieces are ASCII");
        self.string
    }
}

impl PartialEq for Utf16String {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        // SAFETY: Both owners keep their strings alive.
        unsafe { utf16_strings_equal(self.raw_identity(), other.raw_identity()) }
    }
}

/// Compares the code units of two raw UTF-16 strings.
///
/// # Safety
///
/// Each word must be zero or a string that stays live for the call.
#[inline(always)]
pub unsafe fn utf16_strings_equal(left: usize, right: usize) -> bool {
    if left == right {
        return true;
    }
    // Two inline or static strings compare by identity alone.
    if left & right & SHORT_STRING_FLAG != 0 {
        return false;
    }
    if !has_long_storage(left) || !has_long_storage(right) {
        // SAFETY: Both words stay live for the comparison.
        return unsafe { utf16_string_length(left) == utf16_string_length(right) && equal_by_units(left, right) };
    }

    // SAFETY: Both words point to live allocations.
    let (a, b) = unsafe { (string_header(&left), string_header(&right)) };
    let length = a.length_in_code_units;
    if length != b.length_in_code_units {
        return false;
    }
    let a_flags = a.flags.load(Ordering::Acquire);
    let b_flags = b.flags.load(Ordering::Acquire);
    // Two different interned allocations cannot have the same contents.
    if a_flags & b_flags & IS_FLY_STRING != 0 {
        return false;
    }

    if (a_flags ^ b_flags) & HAS_UTF16_STORAGE != 0 {
        // SAFETY: Both words stay live for the comparison.
        return unsafe { equal_by_units(left, right) };
    }
    let width = if a_flags & HAS_UTF16_STORAGE == 0 { 1 } else { 2 };
    let bytes = length as usize * width;
    // SAFETY: The strings have the same length and the same storage width.
    unsafe { slice_from_raw_parts(header_data(a), bytes) == slice_from_raw_parts(header_data(b), bytes) }
}

// Short strings can also occur in out-of-line storage.
#[inline(never)]
unsafe fn equal_by_units(left: usize, right: usize) -> bool {
    // SAFETY: Both words stay live for the comparison.
    let (left, right) = unsafe { (utf16_string_units(&left), utf16_string_units(&right)) };
    Utf16View::from(left) == Utf16View::from(right)
}

#[inline]
fn header_data(header: &Utf16StringDataHeader) -> *const u8 {
    // SAFETY: A pointer one past the header is in bounds.
    unsafe { std::ptr::from_ref(header).add(1).cast() }
}

#[inline]
unsafe fn utf16_string_length(raw: usize) -> usize {
    if has_short_storage(raw) || raw == 0 {
        return short_length(raw);
    }
    // SAFETY: The caller keeps this long or static string alive.
    unsafe { string_header(&raw) }.length_in_code_units as usize
}

impl Eq for Utf16String {}

impl PartialEq<str> for Utf16String {
    #[inline(always)]
    fn eq(&self, other: &str) -> bool {
        if has_short_ascii_storage(self.raw_identity()) {
            return other.len() < size_of::<usize>()
                && self.raw_identity() == short_string_word(Self::short_string_bytes(other.as_bytes()), other.len());
        }
        match self.as_units() {
            // NB: The UTF-8 of an ASCII string is its ASCII bytes.
            Utf16StringUnits::Ascii(units) => units == other.as_bytes(),
            Utf16StringUnits::Latin1(units) => Utf16View::Latin1(units) == *other,
            Utf16StringUnits::Utf16(units) => Utf16View::Utf16(units) == *other,
        }
    }
}

impl PartialEq<&str> for Utf16String {
    #[inline]
    fn eq(&self, other: &&str) -> bool {
        *self == **other
    }
}

impl std::fmt::Debug for Utf16String {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let string = Utf16View::from(self.as_units()).to_utf8();
        std::fmt::Debug::fmt(&string, formatter)
    }
}

impl std::hash::Hash for Utf16String {
    #[inline]
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        #[cfg(target_endian = "little")]
        if has_short_storage(self.raw_identity()) {
            let raw = self.raw_identity();
            if raw & SHORT_UTF16_FLAG != 0 {
                state.write_u128((raw & !SHORT_UTF16_FLAG) as u128);
            } else {
                utf16_view::hash_short_bytes(raw & !SHORT_LATIN1_FLAG, state);
            }
            return;
        }
        Utf16View::from(self.as_units()).hash(state);
    }
}

impl std::hash::Hash for Utf16FlyString {
    #[inline]
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.raw_identity().hash(state);
    }
}

impl From<Utf16FlyString> for Utf16String {
    #[inline]
    fn from(string: Utf16FlyString) -> Self {
        // SAFETY: `into_raw` transfers the existing reference to this owner.
        unsafe { Self::from_raw_owned(string.into_raw()) }
    }
}

impl From<&Utf16FlyString> for Utf16String {
    #[inline]
    fn from(string: &Utf16FlyString) -> Self {
        // SAFETY: The source owner keeps the raw string alive while adding a reference.
        unsafe { reference_utf16_string(string.raw_identity()) };
        // SAFETY: The new reference is transferred to this owner.
        unsafe { Self::from_raw_owned(string.raw_identity()) }
    }
}

#[inline]
fn has_long_storage(raw: usize) -> bool {
    raw != 0 && raw & SHORT_STRING_FLAG == 0
}

#[inline]
fn short_length(raw: usize) -> usize {
    (raw & SHORT_STRING_LENGTH_MASK) >> SHORT_STRING_LENGTH_SHIFT
}

/// Whether a string holds all its code units inline in its raw word.
#[inline]
pub const fn has_short_storage(raw: usize) -> bool {
    raw & STATIC_STRING_TAG == SHORT_STRING_FLAG
}

/// Whether a raw string holds its ASCII bytes inline in the word. Mirrors AK::Utf16String::has_short_ascii_storage().
#[inline]
pub const fn has_short_ascii_storage(raw: usize) -> bool {
    raw & (STATIC_STRING_TAG | SHORT_LATIN1_FLAG | SHORT_UTF16_FLAG) == SHORT_STRING_FLAG
}

/// The first ASCII byte of a raw string that holds its bytes inline in the word, or 0 if it is empty.
#[inline]
pub const fn first_byte_of_short_ascii_storage(raw: usize) -> u8 {
    debug_assert!(has_short_ascii_storage(raw));
    if cfg!(target_endian = "little") {
        raw.to_ne_bytes()[1]
    } else {
        raw.to_ne_bytes()[0]
    }
}

/// Whether a raw string is a static string, which has no reference count and has its data in the table of static
/// strings.
#[inline]
pub const fn is_static_string(raw: usize) -> bool {
    raw & 0xff == STATIC_STRING_TAG
}

#[cfg(all(ladybird_links_ak, not(windows)))]
unsafe extern "C" {
    /// AK's table of the data of every static string.
    #[link_name = "g_utf16_static_string_data"]
    static UTF16_STATIC_STRING_DATA_OF_AK: [u32; static_fly_strings::UTF16_STATIC_STRING_DATA_LENGTH];
}

/// The table of the data of every static string: AK's own, where this crate can read it.
#[inline(always)]
fn static_string_data() -> &'static [u32; static_fly_strings::UTF16_STATIC_STRING_DATA_LENGTH] {
    #[cfg(all(ladybird_links_ak, not(windows)))]
    // SAFETY: AK defines the table with this size, and never writes to it.
    return unsafe { &UTF16_STATIC_STRING_DATA_OF_AK };
    #[cfg(any(not(ladybird_links_ak), windows))]
    return &static_fly_strings::UTF16_STATIC_STRING_DATA.0;
}

/// The address of the table of the data of every static string, for code that reads strings by hand. The data of the
/// static string with the raw word `raw` is at this address plus `(raw >> STATIC_STRING_OFFSET_SHIFT) * 8`, and has the
/// layout of the data of a long string.
pub fn static_string_data_address() -> *const u8 {
    static_string_data().as_ptr().cast()
}

/// The header of the data of a static string, which has the layout of the data of a long string.
// NB: This is out of line, so that code that reads a string stays as small as it was without static strings.
#[cold]
#[inline(never)]
fn static_string_header(raw: usize) -> &'static Utf16StringDataHeader {
    const HEADER_SIZE_IN_WORDS: usize = size_of::<Utf16StringDataHeader>() / size_of::<u32>();
    // NB: The indexing here is checked, so the header is inside the table. The generator checks that the code units
    //     after it are too.
    let header = &static_string_data()[(raw >> STATIC_STRING_OFFSET_SHIFT) * 2..][..HEADER_SIZE_IN_WORDS];
    // SAFETY: The table is aligned to 8 bytes, the offset is in 8-byte words, and the words are a header.
    unsafe { &*header.as_ptr().cast::<Utf16StringDataHeader>() }
}

/// Adds an ownership reference to a raw `AK::Utf16String` representation.
///
/// # Safety
///
/// `raw` must be zero, a valid short string, or a live long string allocation.
#[inline]
pub unsafe fn reference_utf16_string(raw: usize) {
    if !has_long_storage(raw) {
        return;
    }

    // SAFETY: The caller guarantees that `raw` points to a live long string allocation.
    let header = unsafe { &*std::ptr::with_exposed_provenance::<Utf16StringDataHeader>(raw) };
    // A live owner keeps the count above zero, so this needs no retry loop.
    // As with Arc, leave headroom for racing increments and never unwind
    // after an invalid increment.
    let old_count = header.reference_count.fetch_add(1, Ordering::Relaxed);
    if old_count == 0 || old_count > i32::MAX as u32 {
        std::process::abort();
    }
}

/// Releases an ownership reference to a raw `AK::Utf16String` representation.
/// Calls `release_last` when C++ must perform the potentially final release.
///
/// # Safety
///
/// `raw` must be zero, a valid short string, or a live long string allocation
/// for which the caller owns one reference. `release_last` must perform the
/// release-ordered decrement and acquire fence required before destruction.
#[inline]
pub unsafe fn release_utf16_string_with(raw: usize, release_last: impl FnOnce(usize)) {
    if !has_long_storage(raw) {
        return;
    }

    // SAFETY: The caller guarantees that `raw` points to a live long string allocation.
    let header = unsafe { &*std::ptr::with_exposed_provenance::<Utf16StringDataHeader>(raw) };
    let mut reference_count = header.reference_count.load(Ordering::Relaxed);
    loop {
        assert!(reference_count != 0, "invalid UTF-16 string reference count");
        if reference_count == 1 {
            // The callback performs the final release decrement and acquire fence.
            release_last(raw);
            return;
        }
        match header.reference_count.compare_exchange_weak(
            reference_count,
            reference_count - 1,
            Ordering::Release,
            Ordering::Relaxed,
        ) {
            Ok(_) => return,
            Err(current) => reference_count = current,
        }
    }
}

/// The raw word must refer to a live long or static string for the returned lifetime.
#[inline]
unsafe fn string_header(raw: &usize) -> &Utf16StringDataHeader {
    if is_static_string(*raw) {
        static_string_header(*raw)
    } else {
        // SAFETY: The caller guarantees that a non-static word points to a live long string.
        unsafe { &*std::ptr::with_exposed_provenance::<Utf16StringDataHeader>(*raw) }
    }
}

/// The same hash as `AK::Utf16String::hash()`, cached in long string storage.
///
/// # Safety
///
/// `raw` must be zero or the word of a string that stays live for this call.
#[inline]
pub unsafe fn utf16_string_hash(raw: usize) -> u32 {
    if raw == 0 || has_short_storage(raw) {
        return utf16_view::hash_inline(raw);
    }
    // SAFETY: The caller keeps this long string live for the call.
    let header = unsafe { string_header(&raw) };
    // NB: The hash can be zero. Static strings always have their hash.
    if header.flags.load(Ordering::Acquire) & HAS_HASH != 0 {
        return header.hash.load(Ordering::Relaxed);
    }

    // SAFETY: The caller keeps the string alive for this call.
    unsafe { cache_string_hash(raw, header) }
}

#[inline(never)]
unsafe fn cache_string_hash(raw: usize, header: &Utf16StringDataHeader) -> u32 {
    // SAFETY: The caller keeps the string alive. Concurrent readers compute
    // the same hash and publish it with the same release operation as AK.
    let hash = Utf16View::from(unsafe { utf16_string_units(&raw) }).string_hash();
    header.hash.store(hash, Ordering::Relaxed);
    header.flags.fetch_or(HAS_HASH, Ordering::Release);
    hash
}

/// Decodes the storage referenced by a raw `AK::Utf16String` representation.
///
/// # Safety
///
/// `raw` must remain at a stable address for the returned lifetime. Its value
/// must be zero, a valid short string, or a live long string allocation that
/// remains alive for the returned lifetime.
#[inline]
pub unsafe fn utf16_string_units(raw: &usize) -> Utf16StringUnits<'_> {
    if *raw == 0 {
        return Utf16StringUnits::Ascii(&[]);
    }

    // SAFETY: The string is nonzero and the caller keeps its storage live.
    unsafe { nonzero_utf16_string_units(raw) }
}

#[inline]
unsafe fn nonzero_utf16_string_units(raw: &usize) -> Utf16StringUnits<'_> {
    if has_short_storage(*raw) {
        let length = short_length(*raw);
        let pointer = std::ptr::from_ref(raw).cast::<u8>();
        if *raw & SHORT_UTF16_FLAG != 0 {
            assert!(length <= MAX_SHORT_UTF16_LENGTH);
            let start = usize::from(cfg!(target_endian = "little"));
            // SAFETY: The u16 array is aligned within the word and follows
            // the padded tag on little-endian systems.
            return Utf16StringUnits::Utf16(unsafe {
                crate::slice_from_raw_parts(pointer.cast::<u16>().add(start), length)
            });
        }
        assert!(length < size_of::<usize>());
        let start = usize::from(cfg!(target_endian = "little"));
        // SAFETY: The bytes are inline and the tag is at the other end of the word.
        let bytes = unsafe { crate::slice_from_raw_parts(pointer.add(start), length) };
        return if *raw & SHORT_LATIN1_FLAG == 0 {
            Utf16StringUnits::Ascii(bytes)
        } else {
            Utf16StringUnits::Latin1(bytes)
        };
    }

    // SAFETY: The caller guarantees that this long or static string stays alive.
    unsafe { units_from_header(string_header(raw)) }
}

// The header and its trailing storage must remain live for the returned lifetime.
#[inline]
unsafe fn units_from_header(header: &Utf16StringDataHeader) -> Utf16StringUnits<'_> {
    let flags = header.flags.load(Ordering::Acquire);
    let length = header.length_in_code_units as usize;
    let storage = header_data(header);
    if flags & HAS_UTF16_STORAGE == 0 {
        // SAFETY: Long Latin-1 storage starts immediately after the header and contains `length` bytes.
        let units = unsafe { crate::slice_from_raw_parts(storage, length) };
        if flags & CONTAINS_NON_ASCII == 0 {
            Utf16StringUnits::Ascii(units)
        } else {
            Utf16StringUnits::Latin1(units)
        }
    } else {
        // SAFETY: Long UTF-16 storage starts immediately after the aligned header and contains
        // `length` u16 code units.
        Utf16StringUnits::Utf16(unsafe { crate::slice_from_raw_parts(storage.cast::<u16>(), length) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tests of this crate link without AK. They only make strings that have no reference count to release.
    #[cfg(not(ladybird_links_ak))]
    #[unsafe(no_mangle)]
    extern "C" fn ladybird_utf16_string_unref(_raw: usize) {
        unreachable!("the tests of the ak crate make no string with a reference count");
    }

    #[cfg(ladybird_links_ak)]
    #[test]
    fn native_bytes_preserve_unaligned_units_and_choose_compact_storage() {
        let mut units = vec![0x41u16; 1050];
        let mut storage = vec![0xcc; 1 + 2 * units.len()];
        for special in [0x7f, 0x80, 0xff, 0x100, 0xd800, 0xdc00, 0xffff] {
            for length in (0usize..=73).chain([127, 128, 129, 255, 256, 257, 511, 512, 513, 1047]) {
                for index in [0, length / 2, length.saturating_sub(1)] {
                    units[index] = special;
                    let input = &units[..length];
                    let bytes = &mut storage[1..1 + 2 * length];
                    for (pair, &unit) in bytes.as_chunks_mut::<2>().0.iter_mut().zip(input) {
                        *pair = unit.to_ne_bytes();
                    }
                    assert_eq!(Utf16View::Utf16(input).as_storage_bytes(), bytes);
                    let string = Utf16String::from_utf16_ne_bytes(bytes.as_chunks::<2>().0);
                    assert_eq!(Utf16View::from(string.as_units()), Utf16View::Utf16(input));
                    match string.as_units() {
                        Utf16StringUnits::Ascii(_) => assert!(length == 0 || special <= 0x7f),
                        Utf16StringUnits::Latin1(_) => assert!((0x80..=0xff).contains(&special)),
                        Utf16StringUnits::Utf16(_) => assert!(special > 0xff),
                    }
                    units[index] = 0x41;
                }
            }
        }
        let bytes = b"\0a\xff";
        assert_eq!(Utf16View::Latin1(bytes).as_storage_bytes(), bytes);
    }

    #[test]
    fn substring_of_latin1_units_without_non_ascii_units_is_ascii() {
        let units = Utf16StringUnits::Latin1(b"caf\xe9s");
        assert!(matches!(units.substring(0..3), Utf16StringUnits::Ascii(b"caf")));
        assert!(matches!(units.substring(3..5), Utf16StringUnits::Latin1(b"\xe9s")));
        assert!(units.substring(5..5).is_empty());
    }

    #[test]
    fn static_fly_strings_are_constants() {
        const BLOCKQUOTE: Utf16FlyString = fly_string!("blockquote");
        assert!(BLOCKQUOTE.has_static_storage());
        assert_eq!(BLOCKQUOTE.to_utf16(), "blockquote".encode_utf16().collect::<Vec<_>>());
        assert_eq!(BLOCKQUOTE.length_in_code_units(), 10);
        assert_eq!(BLOCKQUOTE.clone(), BLOCKQUOTE);
        assert_ne!(BLOCKQUOTE, fly_string!("figcaption"));

        // A short ASCII string is never a static string, listed or not.
        assert!(!fly_string!("div").has_static_storage());
        assert_eq!(
            fly_string!("div").raw_identity(),
            utf16_short_string_raw("div").unwrap()
        );
        assert_eq!(fly_string!("-").raw_identity(), utf16_short_string_raw("-").unwrap());

        // A constant that holds a string gives the same word as the literal.
        const BLOCKQUOTE_NAME: &str = "blockquote";
        const BLOCKQUOTE_RAW: Option<usize> = utf16_constant_fly_string_raw(BLOCKQUOTE_NAME);
        assert_eq!(BLOCKQUOTE_RAW, Some(BLOCKQUOTE.raw_identity()));
        assert_eq!(utf16_constant_fly_string_raw("div"), utf16_short_string_raw("div"));
        assert_eq!(utf16_constant_fly_string_raw("blockquotes"), None);
        for (string, offset) in static_fly_strings::UTF16_STATIC_STRING_ENTRIES {
            let raw = utf16_constant_fly_string_raw(string).unwrap();
            // SAFETY: The offset is that of an entry of the table.
            let fly = unsafe { Utf16FlyString::from_static_string_offset(offset) };
            assert_eq!(raw, fly.raw_identity());
            assert_eq!(fly.length_in_code_points(), string.chars().count());
        }
    }

    #[test]
    fn static_fly_string_raw_words_are_patterns() {
        const BLOCKQUOTE: usize = fly_string_raw!("blockquote");
        fn kind_of(raw: usize) -> u32 {
            match raw {
                fly_string_raw!("div") | fly_string_raw!("span") => 1,
                BLOCKQUOTE => 2,
                fly_string_raw!("figcaption") => 3,
                _ => 0,
            }
        }

        assert_eq!(kind_of(fly_string!("div").raw_identity()), 1);
        assert_eq!(kind_of(fly_string!("span").raw_identity()), 1);
        assert_eq!(kind_of(fly_string!("blockquote").raw_identity()), 2);
        assert_eq!(kind_of(fly_string!("figcaption").raw_identity()), 3);
        assert_eq!(kind_of(fly_string!("table").raw_identity()), 0);
        assert_eq!(fly_string_raw!("-"), fly_string!("-").raw_identity());
    }

    #[test]
    fn static_fly_strings_are_patterns() {
        fn kind_of(name: &Utf16FlyString) -> u32 {
            match *name {
                fly_string!("div") | fly_string!("span") => 1,
                fly_string!("blockquote") => 2,
                fly_string!("figcaption") => 3,
                _ => 0,
            }
        }

        assert_eq!(kind_of(&fly_string!("div")), 1);
        assert_eq!(kind_of(&fly_string!("span")), 1);
        assert_eq!(kind_of(&fly_string!("blockquote")), 2);
        assert_eq!(kind_of(&fly_string!("figcaption")), 3);
        assert_eq!(kind_of(&fly_string!("table")), 0);
        assert_eq!(kind_of(&Utf16FlyString::default()), 0);
    }

    #[test]
    fn every_static_string_has_its_code_units() {
        let table = static_string_data();
        let mut offset = 0;
        let mut count = 0;
        while offset * 2 < table.len() {
            // SAFETY: The offset is that of the first string, or the end of the string before it.
            let string = unsafe { Utf16FlyString::from_static_string_offset(offset as u32) };
            let length = string.length_in_code_units();
            assert!(length > 0);
            assert_eq!(string.string_hash(), Utf16View::from(string.as_units()).string_hash());
            let storage_size = match string.as_units() {
                Utf16StringUnits::Ascii(units) | Utf16StringUnits::Latin1(units) => units.len(),
                Utf16StringUnits::Utf16(units) => size_of_val(units),
            };
            offset += (size_of::<Utf16StringDataHeader>() + storage_size).div_ceil(8);
            count += 1;
        }
        assert_eq!(offset * 2, table.len());
        assert!(count > 0);
    }

    #[test]
    fn native_hash_matches_ak_for_inline_strings_and_both_storage_widths() {
        assert_eq!(Utf16String::default().string_hash(), 0);
        assert_eq!(fly_string!("div").string_hash(), 0x18098661);
        assert_eq!(Utf16View::Latin1(b"ab\0cd").string_hash(), 0x46486162);
        assert_eq!(Utf16View::Latin1(b"r\xe9sum\xe9").string_hash(), 0xe64f3008);
        assert_eq!(Utf16View::Utf16(&[0xd800, 97, 0xdfff]).string_hash(), 0x5db74123);
    }

    #[cfg(ladybird_links_ak)]
    #[test]
    fn native_hash_is_cached_even_when_zero() {
        for input in [
            &[0; 9][..],
            &[0xe9, 0xff, 0xf8, 1, 2, 3, 4, 5],
            &[0xd800, 97, 0xdfff, 0],
        ] {
            let string = Utf16String::from_utf16(input);
            let expected = Utf16View::Utf16(input).string_hash();
            assert_eq!(string.string_hash(), expected);
            let raw = string.raw_identity();
            assert!(has_long_storage(raw));
            // SAFETY: Each input needs long storage, and the owner is still live.
            let header = unsafe { string_header(&raw) };
            assert_ne!(header.flags.load(Ordering::Acquire) & HAS_HASH, 0);
            assert_eq!(header.hash.load(Ordering::Relaxed), expected);
            let fly = Utf16FlyString::from_utf16(input);
            assert_eq!(fly.string_hash(), expected);
            assert_eq!(string.string_hash(), expected);
        }
    }

    #[test]
    fn code_point_counts_across_lane_boundaries() {
        assert_eq!(Utf16String::default().length_in_code_points(), 0);
        assert_eq!(fly_string!("div").length_in_code_points(), 3);
        assert_eq!(Utf16View::Latin1(b"a\xe9\x80").length_in_code_points(), 3);
        for prefix in 0..=128 {
            let mut units = vec![0x400; prefix];
            units.extend([0xd800, 0xdfff, 0xdfff, 0xd800, 0xd800, 0xdc00, 0xd800]);
            assert_eq!(Utf16View::Utf16(&units).length_in_code_points(), prefix + 5);
        }
    }

    #[cfg(ladybird_links_ak)]
    #[test]
    fn cached_pair_count_shares_the_flags_with_hash_and_interning() {
        for input in [
            &[0xe9, 0x80, 0, 0, 0, 0, 0, 0][..],
            &[0x400, 0xdfff, 0x100, 0x100],
            &[0xd800, 0xdfff, 0xdc00, 0xd800, 0xdc00],
        ] {
            let expected = char::decode_utf16(input.iter().copied()).count();
            let string = Utf16String::from_utf16(input);
            assert_eq!(string.length_in_code_points(), expected);
            let hash = string.string_hash();
            let fly = Utf16FlyString::from_utf16_string(&string);
            assert_eq!(fly.length_in_code_points(), expected);
            assert_eq!(fly.string_hash(), hash);
            let raw = fly.raw_identity();
            assert!(has_long_storage(raw));
            // SAFETY: Each input needs long storage, and the owner is still live.
            let flags = unsafe { string_header(&raw) }.flags.load(Ordering::Acquire);
            assert_eq!(flags & (IS_FLY_STRING | HAS_HASH), IS_FLY_STRING | HAS_HASH);
            if flags & HAS_UTF16_STORAGE != 0 {
                assert_eq!((flags >> PAIR_COUNT_SHIFT) as usize, input.len() - expected + 1);
            } else {
                assert_ne!(flags & CONTAINS_NON_ASCII, 0);
            }
        }
    }

    #[cfg(ladybird_links_ak)]
    #[test]
    fn repeating_preserves_code_units_and_storage_width() {
        for pattern in [
            &[][..],
            &[0],
            &[65],
            &[65, 66],
            &[0, 65, 0],
            &[0xff],
            &[0xff, 0x7f, 0xc0],
            &[0x100],
            &[0xdc00, 0xd800],
        ] {
            let string = Utf16String::from_utf16(pattern);
            for count in [0, 1, 2, 3, 5, 7, 8, 17, 127, 1024] {
                let expected = pattern.repeat(count);
                let result = string.repeat(count);
                assert_eq!(result, Utf16String::from_utf16(&expected));
                assert_eq!(result.to_utf16().as_ref(), expected);
                if count == 1 {
                    assert_eq!(result.raw_identity(), string.raw_identity());
                }
                if count != 0 {
                    assert_eq!(
                        core::mem::discriminant(&result.as_units()),
                        core::mem::discriminant(&string.as_units())
                    );
                }
            }
        }
        assert!(Utf16String::default().repeat(usize::MAX).is_empty());
    }

    #[cfg(ladybird_links_ak)]
    #[test]
    #[should_panic(expected = "UTF-16 string length overflow")]
    fn repeating_checks_the_product() {
        Utf16String::from_ascii(b"ab").repeat(usize::MAX);
    }

    #[cfg(ladybird_links_ak)]
    #[test]
    fn owners_sort_by_code_unit_in_every_representation() {
        let mut inputs = vec![vec![], "blockquote".encode_utf16().collect()];
        for first in [
            0,
            u16::from(b'A'),
            0x7f,
            0x80,
            0xe9,
            0xff,
            0x100,
            0xd800,
            0xdc00,
            0xffff,
        ] {
            for length in 1..=9 {
                let mut units = vec![0; length];
                units[0] = first;
                inputs.push(units.clone());
                if (2..=3).contains(&length) {
                    for last in [1, 0x100, 0xd800, 0xffff] {
                        units[length - 1] = last;
                        inputs.push(units.clone());
                    }
                }
                units[length - 1] = 0xff;
                inputs.push(units);
            }
        }
        let owners: Vec<_> = inputs
            .iter()
            .map(|units| {
                (
                    Utf16String::from_utf16(units),
                    Utf16FlyString::from_utf16(units),
                    Utf16String::from_utf16_with_kind(units, StorageKind::Utf16),
                )
            })
            .collect();
        for (i, (left, fly_left, wide)) in owners.iter().enumerate() {
            for (j, (right, fly_right, _)) in owners.iter().enumerate() {
                let order = inputs[i].cmp(&inputs[j]);
                assert_eq!(left.cmp(right), order);
                assert_eq!(fly_left.cmp(fly_right), order);
                assert_eq!(wide.cmp(right), order);
                assert_eq!(right.cmp(wide), order.reverse());
                assert_eq!(fly_left == fly_right, order.is_eq());
            }
        }
    }

    #[cfg(ladybird_links_ak)]
    #[test]
    fn equality_handles_mixed_storage_and_interned_strings() {
        for text in ["", "div", "a\0b", "blockquote", "a long string", "café", "漢字", "💡"] {
            let units: Vec<_> = text.encode_utf16().collect();
            // The same text can arrive from a builder that already widened its buffer.
            let wide = Utf16String::create_uninitialized(units.len(), StorageKind::Utf16);
            // SAFETY: The new string has room for exactly these UTF-16 code units.
            unsafe { std::ptr::copy_nonoverlapping(units.as_ptr(), wide.long_storage().cast(), units.len()) };
            let plain = Utf16String::from_utf8(text);
            let interned = Utf16String::from(Utf16FlyString::from_utf8(text));
            assert_eq!(wide, plain);
            assert_eq!(wide, interned);
            assert_eq!(interned, wide);
            assert_eq!(interned, plain);
            // SAFETY: Zero represents an empty string. Both other words are live.
            unsafe {
                assert_eq!(utf16_strings_equal(0, wide.raw_identity()), text.is_empty());
                assert_eq!(utf16_strings_equal(plain.raw_identity(), 0), text.is_empty());
            }
        }
        let a = Utf16String::from(Utf16FlyString::from_utf8("shared long prefix 1"));
        let b = Utf16String::from(Utf16FlyString::from_utf8("shared long prefix 2"));
        assert_ne!(a, b);
    }

    #[cfg(ladybird_links_ak)]
    #[test]
    fn interning_handles_collisions_even_after_the_first_string_is_released() {
        // Only vary code units outside the three sampled pairs. Include both
        // storage widths, embedded nulls and unpaired surrogates.
        let make_units = |value| {
            let mut units = [u16::from(b'x'); 16];
            units[3] = value;
            units
        };
        let first = Utf16FlyString::from_utf16(&make_units(0));
        let others: Vec<_> = (1..=128)
            .chain([0xff, 0x100, 0xd800, 0xdc00, 0xffff])
            .map(|value| {
                let units = make_units(value);
                let string = Utf16FlyString::from_utf16(&units);
                assert_ne!(string, first);
                assert_eq!(string.to_utf16().as_ref(), units);
                (units, string)
            })
            .collect();
        drop(first);

        for (units, expected) in &others {
            let source = Utf16String::from_utf16(units);
            assert_eq!(Utf16FlyString::from_utf16_string(&source), *expected);
        }
        let replacement = Utf16FlyString::from_utf16(&make_units(0));
        for (units, expected) in others {
            assert_ne!(expected, replacement);
            assert_eq!(Utf16FlyString::from_utf16(&units), expected);
        }
    }

    #[cfg(ladybird_links_ak)]
    #[test]
    fn interning_shares_live_strings_across_threads() {
        const THREADS: usize = 4;
        let barrier = std::sync::Barrier::new(THREADS);
        let text = "an interned name shared across threads 💡";
        let units: Vec<_> = text.encode_utf16().collect();
        let identities = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..THREADS)
                .map(|thread| {
                    let (barrier, units) = (&barrier, &units);
                    scope.spawn(move || {
                        let mut identities = Vec::new();
                        for _ in 0..128 {
                            let string = match thread {
                                0 => Utf16FlyString::from_utf8(text),
                                1 => Utf16FlyString::from_utf16_string(&Utf16String::from_utf16(units)),
                                _ => Utf16FlyString::from_utf16(units),
                            };
                            identities.push(string.raw_identity());
                            // Each round's strings must all be live together. Let the
                            // last release race with the next round of lookups.
                            barrier.wait();
                        }
                        identities
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .collect::<Vec<_>>()
        });
        for other in &identities[1..] {
            assert_eq!(*other, identities[0]);
        }
    }

    #[cfg(ladybird_links_ak)]
    #[test]
    fn concurrent_clones_release_their_references() {
        let string = Utf16String::from_utf8("shared string with non-ASCII text 💡");
        assert!(string.is_only_owner_of_storage());
        let fly = Utf16FlyString::from_utf16_string(&string);
        assert_eq!(string.raw_identity(), fly.raw_identity());
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for _ in 0..512 {
                        let copy = string.clone();
                        let other = fly.clone();
                        assert_eq!(copy.raw_identity(), other.raw_identity());
                        assert!(!copy.is_only_owner_of_storage());
                    }
                });
            }
        });
        drop(fly);
        assert!(string.is_only_owner_of_storage());
    }

    #[cfg(ladybird_links_ak)]
    #[test]
    fn constructors_agree_on_lengths_and_fly_string_identity() {
        for text in [
            "",
            "a",
            "ab",
            "abc",
            "0123",
            "a\0bcd",
            "ABCdef",
            "1234567",
            "12345678",
            "blockquote",
            "füß",
            "💡",
        ] {
            let units: Vec<_> = text.encode_utf16().collect();
            let string = Utf16String::from_utf16(&units);
            let fly = Utf16FlyString::from_utf16(&units);
            assert_eq!(string.length_in_code_units(), units.len());
            assert_eq!(fly.length_in_code_units(), units.len());
            assert_eq!(string.to_utf16().as_ref(), units);
            assert_eq!(string, Utf16String::from_utf8(text));
            assert_eq!(fly, Utf16FlyString::from_utf8(text));
            assert_eq!(fly, Utf16FlyString::from_utf16_string(&string));
            let interned = Utf16String::from(&fly);
            assert!(interned.has_fly_string_storage());
            assert_eq!(fly, Utf16FlyString::from_utf16_string(&interned));
        }
    }

    #[cfg(ladybird_links_ak)]
    #[test]
    fn utf8_and_latin1_constructors_intern_the_same_code_units() {
        for prefix_length in 0..=65 {
            let prefix = "A".repeat(prefix_length);
            for suffix in ["\0", "é", "Ā", "語", "💡", "ß\0💡"] {
                let text = format!("{prefix}{suffix}");
                let units: Vec<_> = text.encode_utf16().collect();
                let expected = Utf16FlyString::from_utf16(&units);
                assert_eq!(Utf16String::from_utf8(&text).to_utf16().as_ref(), units);
                assert_eq!(Utf16FlyString::from_utf8(&text), expected);
                if let Ok(bytes) = units.iter().copied().map(u8::try_from).collect::<Result<Vec<_>, _>>() {
                    assert_eq!(Utf16FlyString::from_latin1(&bytes), expected);
                }
            }
        }
        let bytes: Vec<_> = (0..=255).collect();
        let text: String = bytes.iter().copied().map(char::from).collect();
        assert_eq!(Utf16FlyString::from_latin1(&bytes), Utf16FlyString::from_utf8(&text));
    }

    #[cfg(ladybird_links_ak)]
    #[test]
    fn short_strings_preserve_all_code_units_and_surrogate_boundaries() {
        for unit in 0..=u16::MAX {
            let input = [unit];
            let string = Utf16String::from_utf16(&input);
            assert!(has_short_storage(string.raw_identity()));
            assert_eq!(string.raw_identity() & 3, 1);
            assert_eq!(has_short_ascii_storage(string.raw_identity()), unit < 128);
            assert_eq!(string.as_units().code_unit_at(0), unit);
            assert_eq!(string.length_in_code_points(), 1);
            assert_eq!(string.string_hash(), Utf16View::Utf16(&input).string_hash());
            assert_eq!(string.raw_identity(), Utf16FlyString::from_utf16(&input).raw_identity());
        }

        for input in [
            &[0xd800, 0xdc00, 0][..],
            &[0, 0xd800, 0xdc00],
            &[0xd800, 0xd800, 0xdc00],
            &[0xdc00, 0xd800, 0],
            &[0x41, 0xff41, 0x7a],
            &[0x80, 0x41, 0xc0, 0, 0xff, 0x61, 0x7f],
        ] {
            let string = Utf16String::from_utf16(input);
            assert_eq!(
                string.length_in_code_points(),
                char::decode_utf16(input.iter().copied()).count()
            );
            assert_eq!(string.string_hash(), Utf16View::Utf16(input).string_hash());
            assert_eq!(string.to_utf16().as_ref(), input);
            for offset in 0..=input.len() {
                let left = Utf16String::from_utf16(&input[..offset]);
                let right = Utf16String::from_utf16(&input[offset..]);
                let joined = left.try_concatenate_short(&right).unwrap();
                assert_eq!(joined.raw_identity(), string.raw_identity());
                assert_eq!(
                    joined,
                    Utf16String::from_units_concatenation([left.as_units(), right.as_units()])
                );
            }
        }
    }

    #[cfg(ladybird_links_ak)]
    #[test]
    fn inline_width_limits_and_fly_string_identity() {
        for text in ["café", "ééééééé", "abc你好", "😃a", "🌎", "a😊b", "Éé\0a", "éééééééé"] {
            let units: Vec<_> = text.encode_utf16().collect();
            let string = Utf16String::from_utf8(text);
            let short = Utf16String::try_from_short_view(Utf16View::Utf16(&units));
            let fits = if units.iter().all(|&unit| unit <= 255) {
                units.len() < size_of::<usize>()
            } else {
                units.len() <= MAX_SHORT_UTF16_LENGTH
            };
            assert_eq!(short.is_some(), fits);
            assert_eq!(has_short_storage(string.raw_identity()), fits);
            let fly = Utf16FlyString::from_utf16(&units);
            assert_eq!(fly, Utf16FlyString::from_utf8(text));
            assert_eq!(fly, Utf16FlyString::from_utf16_string(&string));
            if let Some(short) = short {
                assert_eq!(short.raw_identity(), fly.raw_identity());
                assert_eq!(short.raw_identity(), string.raw_identity());
            }
        }
    }

    #[test]
    fn short_string_prefixes_clear_the_rest_of_the_word() {
        let mut bytes = [0xff; size_of::<usize>()];
        for length in 0..bytes.len() {
            let prefix = first_bytes_of_word(bytes, length);
            assert_eq!(prefix, Utf16String::short_string_bytes(&bytes[..length]));
            let expected = Utf16String::from_short_ascii(prefix, length);
            for input in [&bytes[..], &bytes[..length]] {
                let key = Utf16FlyString::try_from_short_ascii_prefix(input, length).unwrap();
                assert_eq!(key.raw_identity(), expected.raw_identity());
            }
            assert!(Utf16FlyString::try_from_short_ascii_prefix(&bytes, length + 1).is_none());
            assert!(Utf16FlyString::try_from_short_ascii_prefix(&bytes[..length], length + 1).is_none());
            bytes[length] = length as u8;
        }
    }

    #[test]
    #[cfg(ladybird_links_ak)]
    fn latin1_prefixes_classify_only_the_requested_bytes() {
        for bytes in [b"ascii\xff\0zzz", b"\xe9\0abcdefg\0"] {
            for length in 0..=bytes.len() {
                let prefix = Utf16String::from_latin1_prefix(bytes, length);
                let copy = Utf16String::from_latin1(&bytes[..length]);
                assert_eq!(prefix, copy);
                if length < size_of::<usize>() {
                    assert_eq!(prefix.raw_identity(), copy.raw_identity());
                }
            }
        }
    }

    #[test]
    fn short_strings_have_the_same_word_as_literals() {
        for length in 0..size_of::<usize>() {
            for byte in 0..=u8::MAX {
                for index in 0..length.max(1) {
                    let mut string = [b'x'; size_of::<usize>()];
                    string[index] = byte;
                    let string = &string[..length];
                    let bytes = Utf16String::short_string_bytes(string);
                    assert_eq!(bytes.is_ascii(), string.is_ascii());
                    if bytes.is_ascii() {
                        let literal = std::str::from_utf8(string).unwrap();
                        assert_eq!(Some(short_string_word(bytes, length)), utf16_short_string_raw(literal));
                    }
                }
            }
        }
    }
}
