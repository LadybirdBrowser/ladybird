/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Compressed cell pointers for the fields of cells. A field holds the cell's offset into the heap region in units of
//! the 8-byte cell alignment, which fits in 32 bits because the region is 32 GiB. Locals, parameters and return values
//! keep using the full-width `Gc`, which `get()` and `set()` convert from and to.
//!
//! The slot is a `Cell`, so that a collector can rewrite it behind a shared reference, and `set()` goes through
//! libgc_api's write barrier. The encoding is libgc_api's, see its member module.

use core::cell::{Cell, OnceCell};
use core::marker::PhantomData;
use core::ptr::NonNull;

use super::cell::Gc;
use super::value::Value;
use crate::layout_forward::gc_member::{
    COMPRESSED_POINTER_RANGE, COMPRESSED_POINTER_SHIFT, decompress, remember, store_member,
};
use crate::layout_forward::heap_region_base;

/// The compressed form of a pointer into the heap region. The region's base is aligned to its size, so the low 32 bits
/// of the shifted address are the shifted offset, and compressing needs no base.
#[inline(always)]
fn compress_address(address: usize) -> u32 {
    debug_assert!(
        (address.wrapping_sub(heap_region_base()) as u64) < COMPRESSED_POINTER_RANGE,
        "compressed pointers only point into the heap region"
    );
    debug_assert!(address.is_multiple_of(1 << COMPRESSED_POINTER_SHIFT));
    (address >> COMPRESSED_POINTER_SHIFT) as u32
}

/// The address a compressed pointer that is not null names, which is in the heap region whatever the 32 bits are.
#[inline(always)]
fn decompress_address(compressed: u32) -> usize {
    decompress(heap_region_base(), compressed)
}

/// Ties a member to its cell type. The compressed pointer is the GC pointer, which the member traces itself, so the
/// marker holds none. Like a `Gc`, a member stays on its thread.
type CellMarker<T> = PhantomData<(fn() -> Gc<T>, *const ())>;

/// A compressed pointer to a cell, as a field of a cell or of storage that a cell traces. It is never null; see
/// `NullableMember` for one that can be.
#[repr(transparent)]
pub struct Member<T> {
    compressed: Cell<u32>,
    _cell: CellMarker<T>,
}

impl<T> Member<T> {
    #[inline(always)]
    pub fn new(cell: Gc<T>) -> Self {
        Self {
            compressed: Cell::new(compress_address(cell.as_ptr().addr())),
            _cell: PhantomData,
        }
    }

    #[inline(always)]
    pub fn get(&self) -> Gc<T> {
        let address = decompress_address(self.compressed());
        // SAFETY: The member was set to a cell, which a member keeps alive. A compressed pointer that is not null
        //         decodes to an address in the heap region, which is never null.
        unsafe { Gc::from_non_null(NonNull::new_unchecked(core::ptr::without_provenance_mut(address))) }
    }

    #[inline(always)]
    pub fn set(&self, cell: Gc<T>) {
        let compressed = compress_address(cell.as_ptr().addr());
        store_member(&self.compressed, compressed);
    }

    /// The compressed pointer, for comparing cells without decoding them.
    #[inline(always)]
    pub fn compressed(&self) -> u32 {
        self.compressed.get()
    }
}

/// OPTIMIZATION: Two members name the same cell exactly when their compressed pointers are equal, so they compare
///               without decoding.
impl<T> PartialEq for Member<T> {
    fn eq(&self, other: &Self) -> bool {
        self.compressed() == other.compressed()
    }
}

impl<T> Eq for Member<T> {}

impl<T> PartialEq<Gc<T>> for Member<T> {
    fn eq(&self, other: &Gc<T>) -> bool {
        self.get() == *other
    }
}

/// Hashes the decoded address, like `Gc`, so that a member and a `Gc` of the same cell hash the same.
impl<T> core::hash::Hash for Member<T> {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        self.get().hash(state);
    }
}

impl<T> core::fmt::Debug for Member<T> {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(formatter, "Member({:p})", self.get().as_non_null())
    }
}

/// A compressed pointer to a cell or null, as a field of a cell or of storage that a cell traces. Null is 0, which
/// never names a cell because the bottom of the heap region is never mapped.
///
/// This is its own type rather than an `Option<Member<T>>`, which would take 8 bytes: the `Cell` hides the niche
/// that 0 would be.
#[repr(transparent)]
pub struct NullableMember<T> {
    compressed: Cell<u32>,
    _cell: CellMarker<T>,
}

impl<T> NullableMember<T> {
    #[inline(always)]
    pub const fn null() -> Self {
        Self {
            compressed: Cell::new(0),
            _cell: PhantomData,
        }
    }

    #[inline(always)]
    pub fn new(cell: Option<Gc<T>>) -> Self {
        Self {
            compressed: Cell::new(Self::compress(cell)),
            _cell: PhantomData,
        }
    }

    #[inline(always)]
    fn compress(cell: Option<Gc<T>>) -> u32 {
        cell.map_or(0, |cell| compress_address(cell.as_ptr().addr()))
    }

    #[inline(always)]
    pub fn get(&self) -> Option<Gc<T>> {
        let compressed = self.compressed();
        if compressed == 0 {
            return None;
        }
        let address = decompress_address(compressed);
        // SAFETY: The member was set to a cell, which a member keeps alive. A compressed pointer that is not null
        //         decodes to an address in the heap region, which is never null.
        Some(unsafe { Gc::from_non_null(NonNull::new_unchecked(core::ptr::without_provenance_mut(address))) })
    }

    /// The cell of a member that is known not to be null, without checking.
    ///
    /// # Safety
    ///
    /// The member must not be null.
    #[inline(always)]
    pub unsafe fn get_unchecked(&self) -> Gc<T> {
        debug_assert!(!self.is_null());
        let address = decompress_address(self.compressed());
        // SAFETY: The member was set to a cell, which a member keeps alive. A compressed pointer that is not null
        //         decodes to an address in the heap region, which is never null.
        unsafe { Gc::from_non_null(NonNull::new_unchecked(core::ptr::without_provenance_mut(address))) }
    }

    #[inline(always)]
    pub fn set(&self, cell: Option<Gc<T>>) {
        let compressed = Self::compress(cell);
        store_member(&self.compressed, compressed);
    }

    #[inline(always)]
    pub fn take(&self) -> Option<Gc<T>> {
        let cell = self.get();
        self.set(None);
        cell
    }

    #[inline(always)]
    pub fn is_null(&self) -> bool {
        self.compressed() == 0
    }

    /// The compressed pointer, 0 for null, for comparing cells without decoding them.
    #[inline(always)]
    pub fn compressed(&self) -> u32 {
        self.compressed.get()
    }
}

impl<T> Default for NullableMember<T> {
    fn default() -> Self {
        Self::null()
    }
}

/// OPTIMIZATION: Two members name the same cell, or are both null, exactly when their compressed pointers are equal,
///               so they compare without decoding.
impl<T> PartialEq for NullableMember<T> {
    fn eq(&self, other: &Self) -> bool {
        self.compressed() == other.compressed()
    }
}

impl<T> Eq for NullableMember<T> {}

impl<T> PartialEq<Option<Gc<T>>> for NullableMember<T> {
    fn eq(&self, other: &Option<Gc<T>>) -> bool {
        self.get() == *other
    }
}

/// Hashes like `Option<Gc<T>>`, so that a member and an `Option<Gc<T>>` of the same cell hash the same.
impl<T> core::hash::Hash for NullableMember<T> {
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        self.get().hash(state);
    }
}

impl<T> core::fmt::Debug for NullableMember<T> {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self.get() {
            Some(cell) => write!(formatter, "NullableMember({:p})", cell.as_non_null()),
            None => write!(formatter, "NullableMember(null)"),
        }
    }
}

/// A `Cell` for full-width references in a cell, such as a `Value` or an `Option<Gc<T>>`, which records each store with
/// the write barrier, as members do.
#[derive(Default)]
#[repr(transparent)]
pub struct RecordedCell<T>(Cell<T>);

impl<T: Copy> RecordedCell<T> {
    #[inline(always)]
    pub const fn new(value: T) -> Self {
        Self(Cell::new(value))
    }

    #[inline(always)]
    pub fn get(&self) -> T {
        self.0.get()
    }

    #[inline(always)]
    pub fn set(&self, value: T) {
        // SAFETY: A slot in the heap is in a live cell of the heap of this thread, as the cell is borrowed.
        unsafe { remember(&raw const self.0) };
        self.0.set(value);
    }

    #[inline(always)]
    pub fn replace(&self, value: T) -> T {
        let previous = self.get();
        self.set(value);
        previous
    }

    #[inline(always)]
    pub fn take(&self) -> T
    where
        T: Default,
    {
        self.replace(T::default())
    }

    #[inline(always)]
    pub fn as_ptr(&self) -> *const T {
        self.0.as_ptr()
    }
}

/// A `OnceCell` for references in a cell, which records its one store with the write barrier, as members do.
#[repr(transparent)]
pub struct RecordedOnceCell<T>(OnceCell<T>);

impl<T> RecordedOnceCell<T> {
    #[inline(always)]
    pub const fn new() -> Self {
        Self(OnceCell::new())
    }

    #[inline(always)]
    pub fn get(&self) -> Option<&T> {
        self.0.get()
    }

    /// Stores the value, or returns it if the cell has one already.
    pub fn set(&self, value: T) -> Result<(), T> {
        // SAFETY: A slot in the heap is in a live cell of the heap of this thread, as the cell is borrowed.
        unsafe { remember(&raw const self.0) };
        self.0.set(value)
    }

    /// The value, which `make` makes if the cell has none. It may allocate, but must not set the cell.
    pub fn get_or_init(&self, make: impl FnOnce() -> T) -> &T {
        if self.0.get().is_none() {
            // NB: The record comes after make(), as a collection that it starts would clean the card again.
            let value = make();
            assert!(
                self.set(value).is_ok(),
                "a cell that is set once is not set while its value is made"
            );
        }
        self.0.get().expect("the cell was set")
    }
}

impl<T> Default for RecordedOnceCell<T> {
    fn default() -> Self {
        Self::new()
    }
}

/// The storage of values that a cell keeps in a ValueStorage cell: a pointer to its first value, or null while it has
/// none. The interpreter and JIT code read it as a pointer. Every change records the write barrier, as members do, and
/// tracing the slot visits the storage and all the values in it (see `runtime::value_storage`).
#[repr(transparent)]
pub struct ValueStorageSlot(Cell<*mut Value>);

impl ValueStorageSlot {
    #[inline(always)]
    pub const fn null() -> Self {
        Self(Cell::new(core::ptr::null_mut()))
    }

    /// The first value of the storage, or null.
    #[inline(always)]
    pub fn get(&self) -> *mut Value {
        self.0.get()
    }

    /// The pointer where it is, for tracing it.
    ///
    /// # Safety
    ///
    /// Only the collector may change it through the cell, which records nothing.
    #[inline(always)]
    pub unsafe fn as_cell(&self) -> &Cell<*mut Value> {
        &self.0
    }

    /// # Safety
    ///
    /// `values` must be null or live storage that `value_storage::allocate()` returned, all of whose values are
    /// initialized.
    #[inline(always)]
    pub unsafe fn set(&self, values: *mut Value) {
        // SAFETY: A slot in the heap is in a live cell of the heap of this thread, as the cell is borrowed.
        unsafe { remember(&raw const self.0) };
        self.0.set(values);
    }
}

const _: () = assert!(size_of::<Member<u8>>() == 4);
const _: () = assert!(align_of::<Member<u8>>() == 4);
const _: () = assert!(size_of::<NullableMember<u8>>() == 4);
const _: () = assert!(align_of::<NullableMember<u8>>() == 4);

#[cfg(test)]
mod tests {
    use super::*;

    const HEAP_REGION_BASE: usize = 0x7a00_0000_0000;

    struct FakeCell;

    fn cell_at(offset: usize) -> Gc<FakeCell> {
        let address = HEAP_REGION_BASE + offset;
        // SAFETY: The tests never dereference the pointer.
        unsafe { Gc::from_non_null(NonNull::new(core::ptr::without_provenance_mut(address)).unwrap()) }
    }

    fn hash_of(value: &impl core::hash::Hash) -> u64 {
        use core::hash::Hasher;
        let mut hasher = std::hash::DefaultHasher::new();
        value.hash(&mut hasher);
        hasher.finish()
    }

    #[test]
    fn region_base_is_aligned_to_the_compressed_range() {
        assert_eq!(heap_region_base(), HEAP_REGION_BASE);
        assert!((HEAP_REGION_BASE as u64).is_multiple_of(COMPRESSED_POINTER_RANGE));
    }

    #[test]
    fn round_trips_cells_across_the_region() {
        for offset in [8, 0x1_0000_0000, 0x4_0000_0010, 0x7_ffff_fff8] {
            let cell = cell_at(offset);
            let member = Member::new(cell);
            assert_eq!(member.compressed(), (offset >> COMPRESSED_POINTER_SHIFT) as u32);
            assert_eq!(member.get(), cell);
            let nullable = NullableMember::new(Some(cell));
            assert_eq!(nullable.compressed(), member.compressed());
            assert_eq!(nullable.get(), Some(cell));
        }
    }

    #[test]
    fn every_compressed_value_decodes_into_the_region() {
        for compressed in [0, 1, 0x8000_0000, u32::MAX] {
            let address = decompress_address(compressed);
            assert!(((address - HEAP_REGION_BASE) as u64) < COMPRESSED_POINTER_RANGE);
        }
    }

    #[test]
    fn set_replaces_the_cell() {
        let member = Member::new(cell_at(0x1_0000_0000));
        member.set(cell_at(0x2_0000_0008));
        assert_eq!(member.get(), cell_at(0x2_0000_0008));
    }

    #[test]
    fn null_is_zero() {
        let nullable = NullableMember::<FakeCell>::null();
        assert!(nullable.is_null());
        assert_eq!(nullable.compressed(), 0);
        assert_eq!(nullable.get(), None);
        assert_eq!(NullableMember::<FakeCell>::new(None).compressed(), 0);
        assert!(NullableMember::<FakeCell>::default().is_null());

        nullable.set(Some(cell_at(0x1_0000_0000)));
        assert!(!nullable.is_null());
        assert_eq!(nullable.take(), Some(cell_at(0x1_0000_0000)));
        assert!(nullable.is_null());
    }

    #[test]
    fn equality_and_hash_agree_with_gc() {
        let cell = cell_at(0x1_2345_6788);
        let member = Member::new(cell);
        assert_eq!(member, cell);
        assert_ne!(member, cell_at(0x1_2345_6790));
        assert_eq!(member, Member::new(cell));
        assert_ne!(member, Member::new(cell_at(0x1_2345_6790)));
        assert_eq!(hash_of(&member), hash_of(&cell));

        let nullable = NullableMember::new(Some(cell));
        assert_eq!(nullable, Some(cell));
        assert_ne!(nullable, None);
        assert_eq!(nullable, NullableMember::new(Some(cell)));
        assert_eq!(hash_of(&nullable), hash_of(&Some(cell)));
        assert_eq!(
            hash_of(&NullableMember::<FakeCell>::null()),
            hash_of(&None::<Gc<FakeCell>>)
        );
    }

    #[test]
    fn mixed_lookups_find_the_same_entry() {
        use std::collections::HashSet;
        let cell = cell_at(0x3_0000_0040);
        let set: HashSet<Gc<FakeCell>> = [cell].into_iter().collect();
        let member = Member::new(cell);
        assert!(set.contains(&member.get()));
        assert!(!set.contains(&Member::new(cell_at(0x3_0000_0048)).get()));
        assert_eq!(hash_of(&member), hash_of(set.iter().next().unwrap()));
    }

    #[test]
    fn debug_shows_the_address() {
        let cell = cell_at(0x1_0000_0000);
        assert_eq!(
            format!("{:?}", Member::new(cell)),
            format!("Member({:p})", cell.as_non_null())
        );
        assert_eq!(
            format!("{:?}", NullableMember::<FakeCell>::null()),
            "NullableMember(null)"
        );
    }
}
