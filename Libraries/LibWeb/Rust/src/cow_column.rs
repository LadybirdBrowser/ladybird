/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Columns whose published generations share storage with the column that goes on changing.
//!
//! A [`CowColumn`] keeps its rows in fixed-size chunks behind [`Arc`]s, and its chunks in groups
//! behind [`Arc`]s, under a spine behind an [`Arc`]. A column holds whole chunks, and a row it was
//! never asked to hold reads as the default. Publishing shares the spine, so a [`ColumnSnapshot`]
//! costs one reference count however large the rows are, and so does dropping it. A write copies
//! the spine, the row's group and the row's chunk only where a snapshot still shares them, so the
//! cost of a generation follows the chunks written after it was published rather than the size of
//! the column. A chunk no row of which was written is not stored: every such chunk of a column is
//! the one chunk of defaults the column keeps, which a write copies as it copies a chunk a snapshot
//! shares, and which [`CowColumn::release_chunk_if_default`] puts back in the place of a chunk whose
//! rows all went back to the default. Neither is deep-copied: a snapshot's clone shares its spine,
//! and so does a column's clone, its fork. Publishing and forking take the same time however many
//! rows the column holds: nothing in them walks the chunks. Both are `Send` and `Sync` when the row
//! type is: the column is written through `&mut`, and a snapshot never changes.
//!
//! A column is written only through [`CowColumn::set`] and [`RowMut`], and both compare the row
//! they write with the row a snapshot shares before copying the chunk. So a write that leaves a row
//! as it was never copies a chunk, whichever caller makes it.

use std::ops::{Deref, DerefMut};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// A chunk starts on a cache line of its own, so rows do not share a line with the reference
/// counts or with another chunk.
#[derive(Clone)]
#[repr(align(64))]
struct Chunk<T, const CHUNK: usize>([T; CHUNK]);

/// How many chunks a full group holds: a write after a publication copies this many chunk pointers. Only the last group
/// of a column holds fewer.
const GROUP: usize = 64;

/// The chunks of a group. The column's last group can have room for more than it holds, which is `None`.
type Group<T, const CHUNK: usize> = [Option<Arc<Chunk<T, CHUNK>>>];

/// An edit token no column held before, and no chunk names yet.
pub(crate) fn new_edit_token() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// The owner of a chunk no column made its own, which is no column's edit token.
const NO_OWNER: u64 = 0;

type Spine<T, const CHUNK: usize> = Arc<[Arc<Group<T, CHUNK>>]>;

#[inline]
fn chunk_of<T, const CHUNK: usize>(spine: &Spine<T, CHUNK>, chunk_index: usize) -> Option<&Arc<Chunk<T, CHUNK>>> {
    spine.get(chunk_index / GROUP)?.get(chunk_index % GROUP)?.as_ref()
}

#[inline]
fn row_of<T, const CHUNK: usize>(spine: &Spine<T, CHUNK>, index: usize) -> Option<&T> {
    Some(&chunk_of(spine, index / CHUNK)?.0[index % CHUNK])
}

/// The place of the chunk at `chunk_index` of `spine`, in a group made the spine's own, for the caller to make the chunk
/// its own.
fn place_mut<T, const CHUNK: usize>(
    spine: &mut Spine<T, CHUNK>,
    chunk_index: usize,
) -> &mut Option<Arc<Chunk<T, CHUNK>>> {
    &mut Arc::make_mut(&mut Arc::make_mut(spine)[chunk_index / GROUP])[chunk_index % GROUP]
}

pub(crate) struct CowColumn<T, const CHUNK: usize> {
    spine: Spine<T, CHUNK>,
    /// How many chunks the column holds.
    chunk_count: usize,
    /// The chunk the spine holds at each index, so that reaching a row does not walk the spine and the chunk's group. The
    /// spine keeps each alive, and whatever puts another chunk in a slot of the spine updates it. A fork starts without
    /// the table, which would make forking cost a pointer per chunk, and walks the spine instead: only the column a fork
    /// was made from reads at full speed.
    chunks: Vec<*const Chunk<T, CHUNK>>,
    /// The edit token the column last made each chunk its own with, as far as it wrote chunks. See [`Self::edit_token`].
    owners: Vec<u64>,
    /// What `owners` names a chunk by once the column made it its own. A chunk that names this token is unshared, with
    /// its group and the spine, as only sharing the column shares them, and sharing it takes a new token. So what the
    /// column owns is forgotten at once, however many chunks it holds. Atomic because a fork takes `&self`.
    edit_token: AtomicU64,
    /// Advanced as the column is written. See [`Self::version`].
    version: u64,
    /// The chunk that stands in every place whose rows are all the default, once the column holds such a place. The
    /// column's reference keeps it shared, so a write there copies it, but for one in the last such place, which takes it.
    default_chunk: Option<Arc<Chunk<T, CHUNK>>>,
}

// SAFETY: `chunks` points only into what `spine` holds, and the column hands out its rows only through `&self` and
// `&mut self`, as the spine alone would.
unsafe impl<T: Send + Sync, const CHUNK: usize> Send for CowColumn<T, CHUNK> {}
// SAFETY: As above.
unsafe impl<T: Send + Sync, const CHUNK: usize> Sync for CowColumn<T, CHUNK> {}

/// A generation of a [`CowColumn`], as it was when published. It does not see later writes.
pub(crate) struct ColumnSnapshot<T, const CHUNK: usize> {
    spine: Spine<T, CHUNK>,
}

impl<T, const CHUNK: usize> Default for CowColumn<T, CHUNK> {
    fn default() -> Self {
        Self {
            spine: Arc::new([]),
            chunk_count: 0,
            chunks: Vec::new(),
            owners: Vec::new(),
            edit_token: AtomicU64::new(new_edit_token()),
            version: 0,
            default_chunk: None,
        }
    }
}

impl<T, const CHUNK: usize> Default for ColumnSnapshot<T, CHUNK> {
    fn default() -> Self {
        Self { spine: Arc::new([]) }
    }
}

impl<T, const CHUNK: usize> Clone for ColumnSnapshot<T, CHUNK> {
    fn clone(&self) -> Self {
        Self {
            spine: Arc::clone(&self.spine),
        }
    }
}

/// The bytes of the spine, groups and chunks of `spine` that `sizer` reaches for the first time,
/// with what `row_heap` says each row of such a chunk holds.
fn spine_heap_size<T, const CHUNK: usize>(
    spine: &Spine<T, CHUNK>,
    sizer: &mut crate::heap_size::HeapSizer,
    row_heap: &mut impl FnMut(&T, &mut crate::heap_size::HeapSizer) -> usize,
) -> usize {
    use crate::heap_size::ARC_HEADER_BYTES;
    if !sizer.first_sight(Arc::as_ptr(spine)) {
        return 0;
    }
    let mut bytes = ARC_HEADER_BYTES + size_of_val::<[Arc<Group<T, CHUNK>>]>(spine);
    for group in spine.iter() {
        if !sizer.first_sight(Arc::as_ptr(group)) {
            continue;
        }
        bytes += ARC_HEADER_BYTES + size_of_val::<Group<T, CHUNK>>(group);
        for chunk in group.iter().flatten() {
            if !sizer.first_sight(Arc::as_ptr(chunk)) {
                continue;
            }
            // NB: The chunk's alignment pads the reference counts in front of it to a cache line.
            bytes += size_of::<Chunk<T, CHUNK>>().max(ARC_HEADER_BYTES)
                + align_of::<Chunk<T, CHUNK>>()
                + chunk.0.iter().map(|row| row_heap(row, sizer)).sum::<usize>();
        }
    }
    bytes
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SharedChunk {
    Copy,
    Skip,
}

impl<T: Clone + Default, const CHUNK: usize> CowColumn<T, CHUNK> {
    /// The bytes the column holds that `sizer` reaches for the first time, with what `row_heap`
    /// says each row holds.
    pub(crate) fn heap_size(
        &self,
        sizer: &mut crate::heap_size::HeapSizer,
        mut row_heap: impl FnMut(&T, &mut crate::heap_size::HeapSizer) -> usize,
    ) -> usize {
        crate::heap_size::vec_bytes(&self.chunks)
            + crate::heap_size::vec_bytes(&self.owners)
            + spine_heap_size(&self.spine, sizer, &mut row_heap)
    }

    const CHUNK_IS_NOT_EMPTY: () = assert!(CHUNK > 0);

    #[inline]
    pub(crate) fn get(&self, index: usize) -> Option<&T> {
        match self.chunks.get(index / CHUNK) {
            // SAFETY: The spine holds the chunk, and nothing writes it while `&self` is borrowed.
            Some(&chunk) => Some(unsafe { &(*chunk).0[index % CHUNK] }),
            None => row_of(&self.spine, index),
        }
    }

    /// Whether the chunk is known to be unshared, with its group and the spine.
    #[inline]
    fn names_chunk(&self, chunk_index: usize) -> bool {
        self.owners
            .get(chunk_index)
            .is_some_and(|&owner| owner == self.edit_token.load(Ordering::Relaxed))
    }

    fn set_owner(&mut self, chunk_index: usize, owner: u64) {
        if self.owners.len() <= chunk_index {
            if owner == NO_OWNER {
                return;
            }
            self.owners.resize(chunk_index + 1, NO_OWNER);
        }
        self.owners[chunk_index] = owner;
    }

    /// The row at `index` in a chunk made the column's own, copying the spine, the chunk's group
    /// and the chunk where a snapshot shares them.
    #[inline]
    fn owned_row(&mut self, index: usize) -> Option<&mut T> {
        let (row, version) = self.try_edit_row(index, SharedChunk::Copy).ok()?;
        *version += 1;
        Some(row)
    }

    /// Return the column if the row is missing or the caller chose to skip shared chunks.
    /// This lets the caller compare or stage the row before paying for a copy.
    #[inline]
    fn try_edit_row(&mut self, index: usize, shared: SharedChunk) -> Result<(&mut T, &mut u64), &mut Self> {
        let Some(chunk) = self.owned_chunk(index / CHUNK, shared) else {
            return Err(self);
        };
        // SAFETY: See `owned_chunk`. `&mut self` keeps any other reference into the column from being live.
        Ok((unsafe { &mut (*chunk).0[index % CHUNK] }, &mut self.version))
    }

    /// The column's own chunk at `chunk_index`, or `None` if absent or if the chunk
    /// is shared and the caller requested `SharedChunk::Skip`. It stays unshared and
    /// in place until the column is shared or a chunk is put in its place, neither of which happens through `&self`.
    #[inline]
    fn owned_chunk(&mut self, chunk_index: usize, shared: SharedChunk) -> Option<*mut Chunk<T, CHUNK>> {
        if chunk_index >= self.chunk_count {
            return None;
        }
        if !self.names_chunk(chunk_index) {
            if shared == SharedChunk::Copy {
                self.make_chunk_own(chunk_index)?;
            } else if !self.claim_chunk(chunk_index) {
                return None;
            }
        }
        let chunk = match self.chunks.get(chunk_index) {
            Some(&chunk) => chunk,
            None => Arc::as_ptr(self.spine[chunk_index / GROUP][chunk_index % GROUP].as_ref()?),
        };
        // NB: The chunk, its group and the spine have not been shared since they were made unique: the chunk names the
        //     column's token, and sharing the column takes a new one.
        Some(chunk.cast_mut())
    }

    /// Makes the chunk the column's own, copying the spine, its group and the chunk where a snapshot shares them.
    #[cold]
    fn make_chunk_own(&mut self, chunk_index: usize) -> Option<()> {
        let edit_token = *self.edit_token.get_mut();
        let chunk = place_mut(&mut self.spine, chunk_index).as_mut()?;
        // OPTIMIZATION: The column takes over the chunk of defaults where it stands in no other place, rather than copy
        //               it: a column with few rows would otherwise store twice what it needs.
        if Arc::strong_count(chunk) == 2
            && let Some(default) = self.default_chunk.take_if(|default| Arc::ptr_eq(default, chunk))
        {
            drop(default);
        }
        Arc::make_mut(chunk);
        let chunk = Arc::as_ptr(chunk);
        if let Some(entry) = self.chunks.get_mut(chunk_index) {
            *entry = chunk;
        }
        self.set_owner(chunk_index, edit_token);
        Some(())
    }

    /// Tries to take ownership of the chunk, its group and the spine without copying.
    #[cold]
    fn claim_chunk(&mut self, chunk_index: usize) -> bool {
        let edit_token = *self.edit_token.get_mut();
        let claimed = Arc::get_mut(&mut self.spine)
            .and_then(|spine| Arc::get_mut(&mut spine[chunk_index / GROUP]))
            .and_then(|group| group[chunk_index % GROUP].as_mut())
            .is_some_and(|chunk| Arc::get_mut(chunk).is_some());
        if claimed {
            self.set_owner(chunk_index, edit_token);
        }
        claimed
    }

    /// Grows the column to hold at least `len` rows, the new ones default. A column never
    /// shrinks: rows are reset in place instead.
    pub(crate) fn grow_to(&mut self, len: usize) {
        let () = Self::CHUNK_IS_NOT_EMPTY;
        while self.chunk_count * CHUNK < len {
            let chunk_index = self.chunk_count;
            self.make_room_for_chunk(chunk_index);
            // OPTIMIZATION: The rows are the default until one is written, so the chunk is the one every such place
            //               shares, and a column most of whose rows stay the default stores few chunks.
            let chunk = self.default_chunk();
            if self.chunks.len() == chunk_index {
                self.chunks.push(Arc::as_ptr(&chunk));
            }
            *place_mut(&mut self.spine, chunk_index) = Some(chunk);
            self.set_owner(chunk_index, NO_OWNER);
            self.chunk_count += 1;
            self.version += 1;
        }
    }

    /// Makes sure that a group has a place for the chunk at `chunk_index`, which is the next one the column gets.
    fn make_room_for_chunk(&mut self, chunk_index: usize) {
        let index_in_group = chunk_index % GROUP;
        if index_in_group == 0 {
            let group = Arc::new([None]);
            self.spine = self
                .spine
                .iter()
                .cloned()
                .chain([group as Arc<Group<T, CHUNK>>])
                .collect();
            return;
        }
        // OPTIMIZATION: A group grows by doubling, as most columns of a small document only ever hold one chunk.
        let group = &mut Arc::make_mut(&mut self.spine)[chunk_index / GROUP];
        if index_in_group == group.len() {
            // NB: The column goes on owning the chunks it owned: their group was not shared either, and goes away here.
            let room = (2 * group.len()).min(GROUP);
            *group = (0..room).map(|index| group.get(index).cloned().flatten()).collect();
        }
    }

    /// Stops storing the chunk at `chunk_index` if `is_default` says every row of it is the default: see
    /// [`Self::release_chunk_if_default`].
    pub(crate) fn release_chunk_if_all(&mut self, chunk_index: usize, is_default: impl Fn(&T) -> bool) {
        if chunk_index >= self.chunk_count {
            return;
        }
        let chunk = chunk_of(&self.spine, chunk_index).expect("the column holds the chunk");
        if self
            .default_chunk
            .as_ref()
            .is_some_and(|default| Arc::ptr_eq(default, chunk))
        {
            return;
        }
        if !chunk.0.iter().all(is_default) {
            return;
        }
        let chunk = self.default_chunk();
        if let Some(entry) = self.chunks.get_mut(chunk_index) {
            *entry = Arc::as_ptr(&chunk);
        }
        *place_mut(&mut self.spine, chunk_index) = Some(chunk);
        self.set_owner(chunk_index, NO_OWNER);
    }

    fn default_chunk(&mut self) -> Arc<Chunk<T, CHUNK>> {
        self.default_chunk
            .get_or_insert_with(|| Arc::new(Chunk(std::array::from_fn(|_| T::default()))))
            .clone()
    }

    /// How many chunks the column stores for its rows, the chunk of defaults aside.
    pub(crate) fn stored_chunk_count(&self) -> usize {
        (0..self.chunk_count)
            .filter(|&chunk_index| {
                let chunk = chunk_of(&self.spine, chunk_index).expect("the column holds the chunk");
                !self
                    .default_chunk
                    .as_ref()
                    .is_some_and(|default| Arc::ptr_eq(default, chunk))
            })
            .count()
    }

    /// How many rows the column holds: whole chunks, the rows it was never asked for reading as the default.
    pub(crate) fn len(&self) -> usize {
        self.chunk_count * CHUNK
    }

    /// How far the column has been written. A snapshot reads as the column does for as long as the version stays what
    /// it was when the snapshot was published, whoever published since: every write advances it, except one to a chunk
    /// the column already made its own after it last published, whose first write did.
    pub(crate) fn version(&self) -> u64 {
        self.version
    }

    /// This generation of the column, sharing all of it with the column until the column writes.
    pub(crate) fn publish(&mut self) -> ColumnSnapshot<T, CHUNK> {
        *self.edit_token.get_mut() = new_edit_token();
        ColumnSnapshot {
            spine: Arc::clone(&self.spine),
        }
    }
}

/// A fork of a column shares all of it with the column until either writes, as a snapshot does: it costs one
/// reference count, and each side copies a chunk the other shares the first time it writes there.
impl<T: Clone + Default, const CHUNK: usize> Clone for CowColumn<T, CHUNK> {
    fn clone(&self) -> Self {
        self.edit_token.store(new_edit_token(), Ordering::Relaxed);
        Self {
            spine: Arc::clone(&self.spine),
            chunk_count: self.chunk_count,
            chunks: Vec::new(),
            owners: Vec::new(),
            edit_token: AtomicU64::new(new_edit_token()),
            version: self.version,
            default_chunk: self.default_chunk.clone(),
        }
    }
}

impl<T: Clone + Default + PartialEq, const CHUNK: usize> CowColumn<T, CHUNK> {
    /// Sets the row at `index`: in place in a chunk the column owns, and in a chunk a snapshot
    /// shares only if the row changes, copying the chunk then. `None` if the column does not hold
    /// the row.
    pub(crate) fn set(&mut self, index: usize, value: T) -> Option<()> {
        self.replace(index, value).map(drop)
    }

    /// Sets the row at `index` as [`Self::set`] does, answering what the row held. `None` if the column does not hold
    /// the row.
    pub(crate) fn replace(&mut self, index: usize, value: T) -> Option<T> {
        let row = self.get(index)?;
        if !self.names_chunk(index / CHUNK) && *row == value {
            return Some(value);
        }
        Some(std::mem::replace(self.owned_row(index)?, value))
    }

    /// Stops storing the chunk at `chunk_index` if every row of it is the default, which the rows go on reading as.
    /// The rows of a column whose owner freed them all are, and the column would otherwise store them for as long as
    /// it lives: it never shrinks.
    pub(crate) fn release_chunk_if_default(&mut self, chunk_index: usize) {
        let default = T::default();
        self.release_chunk_if_all(chunk_index, |row| *row == default);
    }

    /// The row at `index`, for writing. See [`RowMut`].
    pub(crate) fn row_mut(&mut self, index: usize) -> Option<RowMut<'_, T, CHUNK>> {
        RowMut::new(self, index)
    }

    /// A writer of many rows, for a caller that writes rows that change, many of them in the same chunk: it grows the
    /// column to hold each row it is asked for and makes each chunk the column's own once, not once per row.
    pub(crate) fn writer(&mut self) -> ColumnWriter<'_, T, CHUNK> {
        ColumnWriter {
            column: self,
            chunk_index: usize::MAX,
            chunk: std::ptr::null_mut(),
        }
    }
}

/// Writes rows of a [`CowColumn`], keeping the chunk it wrote last at hand. See [`CowColumn::writer`].
pub(crate) struct ColumnWriter<'a, T, const CHUNK: usize> {
    column: &'a mut CowColumn<T, CHUNK>,
    chunk_index: usize,
    /// The rows of the chunk at `chunk_index`, which the column owns, or null before the first write.
    chunk: *mut Chunk<T, CHUNK>,
}

impl<T: Clone + Default + PartialEq, const CHUNK: usize> ColumnWriter<'_, T, CHUNK> {
    /// The row at `index`, as the column holds it, if it holds it.
    #[inline]
    pub(crate) fn get(&self, index: usize) -> Option<&T> {
        self.column.get(index)
    }

    /// Sets the row at `index`, growing the column to hold it.
    #[inline]
    pub(crate) fn set(&mut self, index: usize, value: T) {
        *self.row_mut(index) = value;
    }

    /// The row at `index`, for a write that changes it. Grows the column to hold it.
    #[inline]
    pub(crate) fn row_mut(&mut self, index: usize) -> &mut T {
        let chunk_index = index / CHUNK;
        if chunk_index != self.chunk_index {
            self.column.grow_to(index + 1);
            self.chunk = self
                .column
                .owned_chunk(chunk_index, SharedChunk::Copy)
                .expect("the column was grown");
            self.column.version += 1;
            self.chunk_index = chunk_index;
        }
        // SAFETY: The chunk is the column's own, and stays unshared and in place while the writer borrows the column
        //         as `&mut`: nothing but the writer can share it or put another chunk in its place.
        unsafe { &mut (*self.chunk).0[index % CHUNK] }
    }
}

/// A row of a [`CowColumn`], for writing. While a snapshot shares the row's chunk, the writes go
/// to a copy of the row, and the row is set from it when the guard drops, copying the chunk only if
/// the row changed. In a chunk the column owns, they go to the row in place.
pub(crate) enum RowMut<'a, T: Clone + Default + PartialEq, const CHUNK: usize> {
    InPlace {
        row: &'a mut T,
        version: Option<&'a mut u64>,
    },
    Staged {
        column: &'a mut CowColumn<T, CHUNK>,
        index: usize,
        row: Option<T>,
    },
}

impl<'a, T: Clone + Default + PartialEq, const CHUNK: usize> RowMut<'a, T, CHUNK> {
    /// The row at `index` of `column`. `None` if the column does not hold it.
    pub(crate) fn new(column: &'a mut CowColumn<T, CHUNK>, index: usize) -> Option<Self> {
        match column.try_edit_row(index, SharedChunk::Skip) {
            Ok((row, version)) => Some(Self::InPlace {
                row,
                version: Some(version),
            }),
            Err(column) => {
                let row = column.get(index)?.clone();
                Some(Self::Staged {
                    column,
                    index,
                    row: Some(row),
                })
            }
        }
    }
}

impl<T: Clone + Default + PartialEq, const CHUNK: usize> Deref for RowMut<'_, T, CHUNK> {
    type Target = T;

    #[inline]
    fn deref(&self) -> &T {
        match self {
            Self::InPlace { row, .. } => row,
            Self::Staged { row, .. } => row.as_ref().expect("only drop takes the staged row"),
        }
    }
}

impl<T: Clone + Default + PartialEq, const CHUNK: usize> DerefMut for RowMut<'_, T, CHUNK> {
    #[inline]
    fn deref_mut(&mut self) -> &mut T {
        match self {
            Self::InPlace { row, version } => {
                // A guard can be read without writing. Count the first mutable access only.
                if let Some(version) = version.take() {
                    *version += 1;
                }
                row
            }
            Self::Staged { row, .. } => row.as_mut().expect("only drop takes the staged row"),
        }
    }
}

impl<T: Clone + Default + PartialEq, const CHUNK: usize> Drop for RowMut<'_, T, CHUNK> {
    fn drop(&mut self) {
        if let Self::Staged { column, index, row } = self {
            column.set(*index, row.take().expect("a guard drops once"));
        }
    }
}

impl<T, const CHUNK: usize> ColumnSnapshot<T, CHUNK> {
    /// Whether `other` is this very generation of the column: one no write came between.
    pub(crate) fn is_same_generation_as(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.spine, &other.spine)
    }

    /// The bytes of the snapshot's chunks that `sizer` reaches for the first time, with what
    /// `row_heap` says each row holds.
    pub(crate) fn heap_size(
        &self,
        sizer: &mut crate::heap_size::HeapSizer,
        mut row_heap: impl FnMut(&T, &mut crate::heap_size::HeapSizer) -> usize,
    ) -> usize {
        spine_heap_size(&self.spine, sizer, &mut row_heap)
    }

    /// How many rows the snapshot has room for: every row index below it may be read.
    pub(crate) fn slot_capacity(&self) -> usize {
        self.spine.last().map_or(0, |last| {
            let in_last = last.iter().take_while(|chunk| chunk.is_some()).count();
            ((self.spine.len() - 1) * GROUP + in_last) * CHUNK
        })
    }

    #[inline]
    pub(crate) fn get(&self, index: usize) -> Option<&T> {
        row_of(&self.spine, index)
    }
}

/// Whether two rows hold the same shared payload: the same allocation, or two that `same_value`
/// says are equal.
pub(crate) fn same_payload<T: ?Sized>(
    a: Option<&Arc<T>>,
    b: Option<&Arc<T>>,
    same_value: impl FnOnce(&T, &T) -> bool,
) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b) || same_value(a, b),
        (None, None) => true,
        _ => false,
    }
}

const _: () = {
    const fn assert_send_and_sync<T: Send + Sync>() {}
    assert_send_and_sync::<CowColumn<u64, 64>>();
    assert_send_and_sync::<ColumnSnapshot<u64, 64>>();
};

/// A vector whose fork shares its storage, as a [`CowColumn`]'s does: cloning it costs one reference count, and each
/// side copies a chunk the other shares the first time it writes there. Rows past `len` read as the default
/// and are reset to it before the vector grows over them again.
pub(crate) struct CowVec<T, const CHUNK: usize> {
    column: CowColumn<T, CHUNK>,
    len: usize,
}

impl<T, const CHUNK: usize> Default for CowVec<T, CHUNK> {
    fn default() -> Self {
        Self {
            column: CowColumn::default(),
            len: 0,
        }
    }
}

impl<T: Clone + Default, const CHUNK: usize> Clone for CowVec<T, CHUNK> {
    fn clone(&self) -> Self {
        Self {
            column: self.column.clone(),
            len: self.len,
        }
    }
}

impl<T: Clone + Default, const CHUNK: usize> CowVec<T, CHUNK> {
    pub(crate) fn len(&self) -> usize {
        self.len
    }

    /// The bytes the vector holds that `sizer` reaches for the first time, with what `row_heap` says each row holds.
    pub(crate) fn heap_size(
        &self,
        sizer: &mut crate::heap_size::HeapSizer,
        row_heap: impl FnMut(&T, &mut crate::heap_size::HeapSizer) -> usize,
    ) -> usize {
        self.column.heap_size(sizer, row_heap)
    }

    /// The bytes of the rows the vector stores, without what they hold on the heap. A chunk of rows that were never
    /// written, or that were all let go of, is not stored.
    pub(crate) fn row_bytes(&self) -> usize {
        self.column.stored_chunk_count() * CHUNK * size_of::<T>()
    }

    /// Every row, in order.
    pub(crate) fn iter(&self) -> impl Iterator<Item = &T> {
        (0..self.len).filter_map(|index| self.column.get(index))
    }

    #[inline]
    pub(crate) fn get(&self, index: usize) -> Option<&T> {
        if index >= self.len {
            return None;
        }
        self.column.get(index)
    }

    /// The row at `index`, for writing, copying its chunk where a fork shares it.
    #[inline]
    pub(crate) fn get_mut(&mut self, index: usize) -> Option<&mut T> {
        if index >= self.len {
            return None;
        }
        self.column.owned_row(index)
    }

    pub(crate) fn push(&mut self, value: T) {
        let index = self.len;
        self.resize_with_default(index + 1);
        self[index] = value;
    }

    /// Empties the vector, answering its rows in order.
    pub(crate) fn take_rows(&mut self) -> Vec<T> {
        let rows = self.iter().cloned().collect();
        *self = Self::default();
        rows
    }

    /// See [`CowColumn::release_chunk_if_all`].
    pub(crate) fn release_chunk_if_all(&mut self, chunk_index: usize, is_default: impl Fn(&T) -> bool) {
        self.column.release_chunk_if_all(chunk_index, is_default);
    }

    /// Grows the vector to `len` rows, the new ones default, or truncates it to them.
    pub(crate) fn resize_with_default(&mut self, len: usize) {
        if len < self.len {
            for index in len..self.len {
                if self.column.get(index).is_some() {
                    *self.column.owned_row(index).expect("the row is in the column") = T::default();
                }
            }
        }
        self.column.grow_to(len);
        self.len = len;
    }
}

impl<T: Clone + Default, const CHUNK: usize> FromIterator<T> for CowVec<T, CHUNK> {
    fn from_iter<I: IntoIterator<Item = T>>(rows: I) -> Self {
        let mut vector = Self::default();
        for row in rows {
            vector.push(row);
        }
        vector
    }
}

impl<T: Clone + Default, const CHUNK: usize> std::ops::Index<usize> for CowVec<T, CHUNK> {
    type Output = T;

    #[inline]
    fn index(&self, index: usize) -> &T {
        self.get(index).expect("index within the vector")
    }
}

impl<T: Clone + Default, const CHUNK: usize> std::ops::IndexMut<usize> for CowVec<T, CHUNK> {
    #[inline]
    fn index_mut(&mut self, index: usize) -> &mut T {
        self.get_mut(index).expect("index within the vector")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Column = CowColumn<u32, 4>;

    fn column_of(values: &[u32]) -> Column {
        let mut column = Column::default();
        column.grow_to(values.len());
        for (index, &value) in values.iter().enumerate() {
            column.set(index, value).unwrap();
        }
        column
    }

    fn rows(snapshot: &ColumnSnapshot<u32, 4>, count: usize) -> Vec<u32> {
        (0..count).map(|index| *snapshot.get(index).unwrap()).collect()
    }

    fn set(column: &mut Column, index: usize, value: u32) {
        column.set(index, value).unwrap();
    }

    fn chunk(spine: &Spine<u32, 4>, chunk_index: usize) -> &Arc<Chunk<u32, 4>> {
        chunk_of(spine, chunk_index).unwrap()
    }

    #[test]
    fn a_column_stores_no_chunk_for_rows_that_are_all_the_default() {
        let mut column = Column::default();
        column.grow_to(12);
        assert_eq!(column.stored_chunk_count(), 0);
        set(&mut column, 5, 0);
        assert_eq!(
            column.stored_chunk_count(),
            0,
            "a write that changes nothing stores nothing"
        );
        set(&mut column, 5, 7);
        assert_eq!(column.stored_chunk_count(), 1);
        let snapshot = column.publish();

        column.release_chunk_if_default(1);
        assert_eq!(
            column.stored_chunk_count(),
            1,
            "a chunk with a row that is not the default stays"
        );
        set(&mut column, 5, 0);
        column.release_chunk_if_default(1);
        assert_eq!(column.stored_chunk_count(), 0);
        assert_eq!(rows(&column.publish(), 12), [0; 12]);
        assert_eq!(rows(&snapshot, 8), [0, 0, 0, 0, 0, 7, 0, 0]);

        set(&mut column, 6, 9);
        set(&mut column, 9, 3);
        assert_eq!(column.stored_chunk_count(), 2);
        assert_eq!(rows(&column.publish(), 12), [0, 0, 0, 0, 0, 0, 9, 0, 0, 3, 0, 0]);
    }

    #[test]
    fn the_only_chunk_of_defaults_is_written_in_place() {
        let mut column = Column::default();
        column.grow_to(1);
        let defaults = Arc::as_ptr(chunk(&column.spine, 0));
        set(&mut column, 1, 5);
        assert_eq!(Arc::as_ptr(chunk(&column.spine, 0)), defaults);
        assert!(column.default_chunk.is_none());
        column.grow_to(12);
        set(&mut column, 5, 7);
        assert_eq!(rows(&column.publish(), 12), [0, 5, 0, 0, 0, 7, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn a_chunk_of_defaults_a_snapshot_or_a_fork_shares_is_copied() {
        let mut column = Column::default();
        column.grow_to(4);
        let snapshot = column.publish();
        set(&mut column, 1, 5);
        assert_eq!(rows(&snapshot, 4), [0; 4]);
        assert_eq!(rows(&column.publish(), 4), [0, 5, 0, 0]);

        let mut column = Column::default();
        column.grow_to(4);
        let mut fork = column.clone();
        set(&mut column, 1, 5);
        set(&mut fork, 2, 6);
        assert_eq!(rows(&column.publish(), 4), [0, 5, 0, 0]);
        assert_eq!(rows(&fork.publish(), 4), [0, 0, 6, 0]);
    }

    #[test]
    fn a_group_grows_with_the_column() {
        let mut column = Column::default();
        let mut snapshots = Vec::new();
        for chunk_index in 0..GROUP + 3 {
            column.grow_to(chunk_index * 4 + 1);
            let last = column.spine.last().unwrap().len();
            assert_eq!(last, (chunk_index % GROUP + 1).next_power_of_two());
            set(&mut column, chunk_index * 4, chunk_index as u32 + 1);
            // NB: The chunk written before the group grew stays the column's own, unless a snapshot was made.
            set(&mut column, 1, chunk_index as u32);
            if chunk_index % 3 == 0 {
                snapshots.push((chunk_index, column.publish()));
            }
        }
        for (last, snapshot) in snapshots {
            assert_eq!(snapshot.slot_capacity(), (last + 1) * 4);
            assert_eq!(snapshot.get(1), Some(&(last as u32)));
            assert!((0..=last).all(|index| snapshot.get(index * 4) == Some(&(index as u32 + 1))));
            assert_eq!(snapshot.get((last + 1) * 4), None);
        }
    }

    #[test]
    fn a_column_reads_back_what_was_written() {
        let mut column = column_of(&[1, 2, 3, 4, 5, 6]);
        set(&mut column, 4, 50);
        assert_eq!(
            (0..6).map(|index| *column.get(index).unwrap()).collect::<Vec<_>>(),
            [1, 2, 3, 4, 50, 6]
        );
    }

    #[test]
    fn a_column_holds_whole_chunks() {
        let mut column = column_of(&[1, 2, 3]);
        assert_eq!(column.get(3), Some(&0));
        assert_eq!(column.get(4), None);
        assert_eq!(column.set(4, 1), None);
        assert_eq!(column.replace(4, 1), None);
        assert!(column.row_mut(4).is_none());
        assert_eq!(column.publish().get(4), None);
    }

    #[test]
    fn growing_fills_with_defaults() {
        let mut column = column_of(&[7]);
        column.grow_to(9);
        assert_eq!(column.get(0), Some(&7));
        assert_eq!(column.get(11), Some(&0));
        assert_eq!(column.get(12), None);
        column.grow_to(3);
        assert_eq!(column.get(11), Some(&0));
    }

    #[test]
    fn a_snapshot_keeps_its_generation_while_the_column_changes() {
        let mut column = column_of(&[1, 2, 3, 4, 5, 6]);
        let first = column.publish();
        set(&mut column, 1, 20);
        column.grow_to(7);
        set(&mut column, 6, 7);
        let second = column.publish();
        set(&mut column, 5, 60);
        assert_eq!(rows(&first, 6), [1, 2, 3, 4, 5, 6]);
        assert_eq!(rows(&second, 7), [1, 20, 3, 4, 5, 6, 7]);
        assert_eq!(rows(&column.publish(), 7), [1, 20, 3, 4, 5, 60, 7]);
    }

    #[test]
    fn a_write_copies_only_the_chunk_a_snapshot_shares_and_only_once() {
        let mut column = column_of(&[1, 2, 3, 4, 5, 6, 7, 8]);
        let snapshot = column.publish();
        set(&mut column, 5, 60);
        assert!(Arc::ptr_eq(chunk(&column.spine, 0), chunk(&snapshot.spine, 0)));
        assert!(!Arc::ptr_eq(chunk(&column.spine, 1), chunk(&snapshot.spine, 1)));
        let copied = Arc::as_ptr(chunk(&column.spine, 1));
        set(&mut column, 6, 70);
        assert_eq!(Arc::as_ptr(chunk(&column.spine, 1)), copied);
        assert_eq!(rows(&snapshot, 8), [1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn a_snapshot_shares_the_column_and_a_write_copies_only_its_group() {
        let mut column = column_of(&[1; 4 * GROUP + 4]);
        let snapshot = column.publish();
        assert!(Arc::ptr_eq(&column.spine, &snapshot.spine));
        assert!(Arc::ptr_eq(&snapshot.clone().spine, &snapshot.spine));
        set(&mut column, 4 * GROUP, 2);
        assert!(!Arc::ptr_eq(&column.spine, &snapshot.spine));
        assert!(Arc::ptr_eq(&column.spine[0], &snapshot.spine[0]));
        assert!(!Arc::ptr_eq(&column.spine[1], &snapshot.spine[1]));
        assert!(Arc::ptr_eq(chunk(&column.spine, 1), chunk(&snapshot.spine, 1)));
        assert_eq!(snapshot.slot_capacity(), 4 * GROUP + 4);
        assert_eq!(snapshot.get(4 * GROUP), Some(&1));
        assert_eq!(column.publish().get(4 * GROUP), Some(&2));
    }

    #[test]
    fn a_fork_shares_the_spine_and_each_side_copies_what_it_writes() {
        let mut column = column_of(&[1; 4 * GROUP + 4]);
        let mut fork = column.clone();
        assert!(Arc::ptr_eq(&column.spine, &fork.spine));
        assert_eq!(fork.len(), column.len());
        set(&mut fork, 0, 2);
        set(&mut column, 1, 3);
        assert_eq!((column.get(0), column.get(1)), (Some(&1), Some(&3)));
        assert_eq!((fork.get(0), fork.get(1)), (Some(&2), Some(&1)));
        assert!(Arc::ptr_eq(chunk(&column.spine, 1), chunk(&fork.spine, 1)));
        assert!(!Arc::ptr_eq(chunk(&column.spine, 0), chunk(&fork.spine, 0)));
    }

    #[test]
    fn a_fork_reads_and_grows_without_the_chunk_table() {
        let mut column = column_of(&[1, 2, 3, 4, 5, 6]);
        let mut fork = column.clone();
        assert!(fork.chunks.is_empty());
        assert_eq!(fork.get(5), Some(&6));
        fork.grow_to(12);
        assert!(fork.chunks.is_empty());
        set(&mut fork, 9, 10);
        set(&mut column, 5, 60);
        assert_eq!((fork.get(5), fork.get(9)), (Some(&6), Some(&10)));
        assert_eq!((column.get(5), column.get(9)), (Some(&60), None));
    }

    #[test]
    fn publishing_takes_back_what_the_column_owned() {
        let mut column = column_of(&[1, 2, 3, 4]);
        set(&mut column, 0, 10);
        let first = column.publish();
        set(&mut column, 0, 20);
        let second = column.publish();
        set(&mut column, 0, 30);
        assert_eq!(first.get(0), Some(&10));
        assert_eq!(second.get(0), Some(&20));
        assert_eq!(column.get(0), Some(&30));
    }

    #[test]
    fn a_write_that_changes_nothing_copies_no_chunk() {
        let mut column = column_of(&[1, 2, 3, 4, 5, 6, 7, 8]);
        let snapshot = column.publish();
        set(&mut column, 5, 6);
        *column.row_mut(6).unwrap() = 7;
        {
            let mut row = column.row_mut(4).unwrap();
            *row = 50;
            *row = 5;
        }
        assert!(Arc::ptr_eq(chunk(&column.spine, 1), chunk(&snapshot.spine, 1)));
        *column.row_mut(6).unwrap() += 1;
        assert!(!Arc::ptr_eq(chunk(&column.spine, 1), chunk(&snapshot.spine, 1)));
        assert_eq!(rows(&snapshot, 8), [1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(rows(&column.publish(), 8), [1, 2, 3, 4, 5, 6, 8, 8]);
    }

    #[test]
    fn replacing_a_row_in_a_fork_copies_only_when_needed() {
        let column = column_of(&[1, 2, 3, 4]);
        let mut fork = column.clone();
        let initial_version = fork.version();
        assert_eq!(fork.replace(4, 9), None);
        assert_eq!(fork.replace(0, 1), Some(1));
        assert_eq!(fork.version(), initial_version);
        assert!(Arc::ptr_eq(&column.spine, &fork.spine));

        assert_eq!(fork.replace(1, 12), Some(2));
        let copied = Arc::as_ptr(chunk(&fork.spine, 0));
        assert_eq!(fork.replace(1, 13), Some(12));
        assert_eq!(Arc::as_ptr(chunk(&fork.spine, 0)), copied);
        assert_eq!(column.get(1), Some(&2));
        assert_eq!(fork.get(1), Some(&13));
    }

    #[test]
    fn a_row_guard_writes_in_place_once_the_column_owns_the_chunk() {
        let mut column = column_of(&[1, 2, 3, 4]);
        let snapshot = column.publish();
        set(&mut column, 0, 10);
        let copied = Arc::as_ptr(chunk(&column.spine, 0));
        {
            let mut row = column.row_mut(1).unwrap();
            assert!(matches!(row, RowMut::InPlace { .. }));
            *row = 20;
        }
        assert_eq!(Arc::as_ptr(chunk(&column.spine, 0)), copied);
        assert_eq!(rows(&snapshot, 4), [1, 2, 3, 4]);
        assert_eq!(rows(&column.publish(), 4), [10, 20, 3, 4]);
    }

    #[test]
    fn a_row_guard_publishes_all_its_writes_together() {
        let mut column = column_of(&[1, 2, 3, 4]);
        let before = column.publish();
        let same_version = column.version();
        {
            let row = column.row_mut(1).unwrap();
            assert_eq!(*row, 2);
        }
        assert_eq!(column.version(), same_version);

        set(&mut column, 0, 10);
        let after_copy = column.version();
        assert_eq!(*column.row_mut(1).unwrap(), 2);
        assert_eq!(column.version(), after_copy);
        {
            let mut row = column.row_mut(1).unwrap();
            *row += 3;
            *row *= 4;
            assert_eq!(*row, 20);
        }
        assert_eq!(column.version(), after_copy + 1);
        let after = column.publish();
        assert_eq!(rows(&before, 4), [1, 2, 3, 4]);
        assert_eq!(rows(&after, 4), [10, 20, 3, 4]);
    }

    #[test]
    fn a_chunk_whose_snapshot_is_gone_is_written_in_place() {
        let mut column = column_of(&[1, 2, 3, 4]);
        drop(column.publish());
        let in_place = Arc::as_ptr(chunk(&column.spine, 0));
        set(&mut column, 2, 30);
        assert_eq!(Arc::as_ptr(chunk(&column.spine, 0)), in_place);
    }

    #[test]
    fn a_snapshot_can_be_read_on_another_thread() {
        let mut column = column_of(&[1, 2, 3, 4, 5]);
        let snapshot = column.publish();
        let reader = std::thread::spawn(move || rows(&snapshot, 5));
        set(&mut column, 0, 10);
        assert_eq!(reader.join().unwrap(), [1, 2, 3, 4, 5]);
    }
}
