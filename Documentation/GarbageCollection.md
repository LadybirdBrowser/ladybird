<!--
Copyright (c) 2026-present, the Ladybird developers.

SPDX-License-Identifier: BSD-2-Clause
-->

# Generational collection in LibGC

LibGC uses the same blocks for young and old cells. The allocator can fill a hole in a block
of long-lived objects without moving anything. A survivor becomes old by keeping its mark bit.
There is no age field in the cell and promotion needs no copy.

## What a collection visits

A full collection clears all the marks, traces from the roots, and sweeps all the blocks.
A minor collection keeps the old marks. It traces the roots and follows references from old
cells to young ones. It sweeps only blocks that have handed out cells since the last collection.
The block goes on that list when the allocator hands out a batch of slots. The interpreter and
JIT advance a cursor through a run of free cells. When the block only has short runs, the
allocator gathers the addresses of free cells in an array outside the heap and the cursor
advances through that array instead. Unused slots go back to the block before marking.

A minor collection can therefore keep an unreachable old object and its children alive.
The allocation policy limits both growth since the last full collection and the number of
consecutive minor collections. An idle collection or a collection after abandoning a document
can reclaim old cells. Explicit `gc()` in JavaScript tests requests a full collection.

This also affects weak references. A weak reference to an old cell can survive until the next
full collection. A WeakMap entry keeps its value alive when the key is marked. If that value
is a key in another WeakMap, LibGC follows the chain until no more values become reachable.

When collecting one heap, LibGC treats the targets of incoming
[`CrossHeapMember`](../Libraries/LibGC/CrossHeapMember.h) references as roots. A collection
of the entire [heap group](../Libraries/LibGC/HeapGroup.cpp) instead follows these references
from their holders, so it can reclaim cycles spanning several heaps.

The previous sweep finishes before marking begins. A cell allocated in a block still waiting
to be swept has a temporary mark so the sweep leaves it alone. LibGC clears those temporary
marks before identifying the old cells. It snapshots the old cells to visit before setting
any new marks. This order matters when an old cell and a young cell share a block.

The collector can compact at an event loop boundary where it is safe to omit the conservative
stack scan. Only full collections can move cells. Compaction moves cells between blocks of
the same allocator and can leave pinned cells in place. A background thread makes the pages
of unused blocks reclaimable. On Linux, RSS includes pages marked with `MADV_FREE` until the
kernel reclaims them. Subtract `LazyFree` from `Rss` in the same `/proc/<pid>/smaps_rollup`
sample to estimate how much resident memory remains after excluding those pages.

## Adding or changing a reference

By default, LibGC visits all the old cells of a type during a minor collection. This is safe
for types with references in native containers or fields that can be updated without going
through a write barrier. Keep implementing the type's normal tracing method.

A type can opt in to skipping clean old cells if it records every new reference with a write
barrier. The barrier dirties the card containing the changed slot. A card covers 512 bytes.
During a minor collection, LibGC revisits the old cells overlapping dirty cards and clears
those cards. For LibJS, see [Class::has_write_barriers](../Libraries/LibJS/Rust/src/gc/class.rs).

In Rust, the types of the fields say whether they record their stores, through
[Trace::edge_stores](../Libraries/LibGC/RustAPI/src/visitor.rs), and `#[derive(Trace)]`
combines them. A LibJS class opts in once all its fields do, and drops out if it gets a
field that does not, like a plain `Cell<Option<Gc<T>>>`. Use a `Member`, a `RecordedCell`,
a `GcRefCell` or a `ValueStorageSlot` for a reference that changes. A type in LibJS's
`layout` module cannot use the derive, so list its fields with `trace_fields!` instead,
which takes every field, traced or not.

A handwritten `Trace` implementation counts as missing stores. It can promise otherwise with
`EdgeStores::assume_recorded` and its siblings, which are unsafe: a wrong promise frees cells
that are still in use, and the verifier misses it when another store happens to dirty the
same cell. Prefer a field type that makes the store and its record in one step.

When modifying a type that has opted in, check all the ways its references can change.

* Assignments to `GC::Member`, LibJS `Member`, `RecordedCell` and `ValueStorageSlot` fields
  record the store, and so do replacing the state of a `GcRefCell` or borrowing it mutably.
  A slot in a native allocation outside the heap needs a barrier on its owning cell instead.
* In LibJS, keep such an allocation in an [Owned](../Libraries/LibJS/Rust/src/gc/owned.rs)
  field of the cell, and its references in an `OwnedSlot` or an `OwnedRefCell`. These can only
  be changed through the `Owned`, with `store_owned!` and `borrow_owned_mut!`, which dirty the
  cell.
  A `Member` or a `GcRefCell` in there would dirty nothing, so it opts the class out.
* For anything else, the Rust helper
  [remember](../Libraries/LibGC/RustAPI/src/member.rs) takes the address to record.
* Use [value_storage::store](../Libraries/LibJS/Rust/src/runtime/value_storage.rs) for a
  JavaScript value slot and `value_storage::install` when replacing the backing storage.
  A bulk copy or a move between cards needs `value_storage::remember_range` on the destination.
  In the interpreter, a store into `HeapSlots` makes the barrier, and flapc rejects a store
  into a field whose Rust type records its stores. It cannot check a raw address, such as
  the `u64` a helper returns: alias one that points at slots of a cell to `HeapSlots`. In the JIT, stores take a
  [StoreAddress](../Libraries/LibJS/JIT/Rust/src/asm/mod.rs), which says why they need no
  barrier: they go outside the heap, into a field without cells, or into a `NewCell`, which
  is new only up to the next call or label. These are claims by whoever writes the code,
  except that the assembler checks how long a cell is new. All others go through `codegen/barriers.rs`.
* LibGC reads dirty portions of old value storage directly, even if its owner is clean.
  Initialize every slot, including unused capacity up to the end of the allocation.
  The owner must still trace the storage cell and its live values.
* A cell whose native storage changes in too many places to put a barrier on each can
  dirty its own card every time it is traced, so that every minor collection visits it. DOM
  nodes do this once they have rare data or animations.
* If a type with write barriers reports external memory, dirty its card when the amount
  changes. LibGC caches this total per card, for the cells that start on it. A dirty card
  makes LibGC revisit the old cells on it, and those that share a total with one of them.
  An embedder class that reports external memory does not opt in, as nothing checks this. An
  executable counts its code once nothing else holds it, which nothing records, so that total
  can be too low until the next full collection.
* Initialization can span a collection. A constructor that publishes a new edge after a
  collection may already be writing to an old cell.

## Checking the barriers

After building the [test runners](Testing.md), run these commands from the repository root
to check write barriers in a release build.

```sh
export LADYBIRD_SOURCE_DIR="$PWD"
cd Build/release
LIBGC_VERIFY_MINOR_GC=1 ./bin/TestLibGC
LIBGC_VERIFY_MINOR_GC=1 ./bin/test-js
LIBGC_VERIFY_MINOR_GC=1 ./bin/test-web
```

The verifier visits marked owners again after a minor collection finishes tracing. An edge
to an unmarked target indicates a missed reference. A second path to the same target can
hide a missing barrier. Disable verification for performance measurements because it adds
another traversal. For a focused test, promote the owner with
`gc()`, store a newly created object, call `gcYoung()`, and check the stored object. Avoid
keeping a second reference to the target. For deterministic lifetime checks in C++, see
[TestGCGenerations.cpp](../Tests/LibGC/TestGCGenerations.cpp).

`LIBGC_LOG_LEVEL=1` prints collection kinds, timing, promotion and revisited bytes.
Level 2 adds allocator details. [Stats logs](StatsLog.md) give per-collection events in
WebContent. `LIBGC_GENERATIONAL=0` disables automatic minor collections for comparison.
`LIBGC_MARKER_THREADS=1` restricts marking to the owning thread.
