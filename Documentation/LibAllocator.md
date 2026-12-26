# LibAllocator

[LibAllocator](../Libraries/LibAllocator/src/lib.rs) provides Ladybird's
default heap on 64-bit Linux, macOS and Windows with 4 or 16 KiB pages.
AK and the Rust crates that link it share one process heap. Ladybird
uses the system allocator on unsupported platforms and in builds with
ASan, MSan or TSan. On Linux, AK checks the page size at runtime so a
package built on a 4 KiB kernel can also run on a 64 KiB kernel using
the system allocator.

[Allocation tracing](AllocationTracing.md) works with either allocator.
Direct OS mappings, garbage-collected heaps and third-party allocators
can have independent lifetimes and accounting.

## Security features

An ArrayBuffer backing store cannot reuse the address of a native
object allocated in the Object partition, even if both allocations
have the same size. Each [heap partition](HeapPartitioning.md) occupies
a separate address range for the lifetime of the heap, even when the OS
reclaims its pages. Changing partitions requires a move. Different types
in the same partition can reuse each other's storage, so choosing the
right partition at allocation time matters.

Guard pages separate regions from one another and from the allocator's
metadata. The heap stores free list links, sizes and live marks outside
the storage handed to callers. This keeps allocator metadata out of
reach of writes confined to a freed block. Allocations within a region
can still be adjacent.

On free, the heap checks that the pointer identifies the start of a
live allocation. It clears the live mark atomically for a slab slot or
under the region lock for a run. A second free before reuse fails this
check. Once the same address holds another allocation, the heap cannot
distinguish a stale pointer from a pointer to the new allocation.

Thread caches delay reuse and make the order of allocations less
predictable. Each cache holds back the last 16 slots freed in each
partition. Freeing slots in another partition cannot advance that
queue. A cache flush or thread exit can shorten the delay. On refill,
the cache uses OS randomness to shuffle slots within each page.

## Ownership

* A standalone Rust client can create an `Allocator` and borrow a `Local`
  for each worker. Keep the allocator alive until all of its allocations
  are freed. A block can be freed on another thread of the same heap.
* With the `std` feature, `Global` implements `GlobalAlloc`. It uses
  opaque [partitions](HeapPartitioning.md) for layouts without type
  information. Standalone tools use the system allocator unless they
  select `native-heap` on a supported platform.
* Browser crates share a heap across dynamic libraries. An allocation
  can outlive the thread that made it and be dropped by another library.
  `LADYBIRD_LINKS_AK` selects the shared interface even when Cargo unifies
  features with a standalone client. Only the [archive linked into AK](../Libraries/LibAllocator/FFI)
  owns the Rust process heap in a browser build. It must never
  call back into the shared interface.
* The compatibility boundary accepts a checked partition ID, size and
  alignment. Resize preserves the original allocation on failure. Rust
  explicitly allocates and copies when a resize needs extended alignment.
  After a single-threaded zygote fork, the child discards inherited refill
  state before starting threads. Forking with an active peer is unsupported.

## Choosing Rust storage

Use `Vector<T>`, `BoxedSlice<T>` and `BoxedValue<T>` for collections and
individual values. Derive `Element` on records. The derive checks all
fields of all variants. Generic by-value fields need explicit bounds.
A pointer to an opaque type needs no classification of its pointee.

```rust
use liballocator::{Element, Storage, Vector};

#[derive(Element)]
struct Token<'a> {
    text: &'a str,
    offset: usize,
}

let bytes = Vector::from([1u8, 2, 3]);
let buffers = Vector::from([bytes]);
assert_eq!(u8::STORAGE, Storage::Data);
assert_eq!(Vector::<u8>::STORAGE, Storage::Pointers);
assert_eq!(Token::STORAGE, Storage::Records);
```

The inner vector stores bytes. The outer vector stores handles.
A mixed record occupies a third domain even if the currently active
variant only holds bytes. Keep untrusted variable-length data out of
line. A pointer encoded as an integer needs an audited wrapper because
the derive sees only the integer.

Use `NativeBox` for a separately allocated native object. First derive
`ObjectField` to check nested fields for inline buffers. Then review
the representation before opting in at the type definition.

```rust
use liballocator::{NativeBox, NativeObject, ObjectField, Vector};

#[derive(ObjectField)]
struct Request {
    id: u64,
    body: Vector<u8>,
}

// SAFETY: One fixed-size request. Its payload is held out of line.
unsafe impl NativeObject for Request {}

let request = NativeBox::new(Request { id: 1, body: Vector::new() });
```

Keep standard and third-party containers in their conservative fallback
partitions when their representation is unknown. A safe typed container
must never expose its allocator for reuse with an unrelated layout.
Return raw ownership only to the same owner type that released it.

## How the heap works

An [allocator](../Libraries/LibAllocator/src/heap.rs) chooses a layout
on first use. Each of the 14 domains gets up to 1 GiB for slabs and
4 GiB for runs, including guards. The largest layout occupies about
75 GiB of virtual address space including side metadata. The OS supplies
physical pages on demand. On Linux, the heap opts out of transparent
huge pages. Each domain touches a few pages at a time in ranges far
apart, and each of those could otherwise cost 2 MiB. Windows charges memory when a process commits
it, so there the heap reserves the layout and commits each part as it is
handed out. Each region grows in steps of 64 KiB at first and of up to
1 MiB once it is large, and slab tags and the state of each thread shard
are committed along with their first use.

The heap leaves room for other large mappings, including LibGC's object
region, the primitive storage cage and the JavaScript parser's work area.
It briefly reserves a second range of seven times the layout size,
capped at twice the largest heap. If either mapping fails, it halves
every region and its metadata and retries, down to one usable slab per
domain.

The heap publishes the layout only after all guard pages are in place.
A later request can retry a failed initialization.

Regions are a power of two apart, so equal offsets into them share the
low bits of their addresses, and with that the sets of the TLB and the
caches. The runs of each domain therefore start at a different offset,
which keeps the first and busiest pages of the domains apart.

If all slabs of a domain are in use, small requests use a run in the same
domain.
If the reservation or allocation fails, the raw interface returns null.
A failed resize leaves the old block live. If a thread cannot create
its cache, it uses the shared lists directly, as it does during
thread-local teardown.

### Slabs and thread caches

Requests up to 1 KiB with alignment up to 1 KiB use the same
[size classes](../Libraries/LibAllocator/src/heap/classes.rs) in every
domain. Each [16 KiB slab](../Libraries/LibAllocator/src/heap/bins.rs)
belongs permanently to one domain. It also keeps its class until the domain
has handed out all of its slabs. From then on, a class that needs another
slab can take an empty one from any class of the same domain. Otherwise, a
process whose needs change over time could run out of slabs that it no longer
uses.

Each domain and class has one bin on Linux and macOS, which all threads
share. Windows has eight, one for each shard of threads, as waiting for
a lock costs more there. The first thread cache, normally that of the
main thread, has a shard to itself. Every shard holds partly filled
slabs of its own, so more shards use more memory. A slab stays in one
bin, so a slot freed by another thread returns to the shard that owns
its slab.

Two pieces of metadata track a slot independently.

* The bin's free bitmap records which slots it can hand out. A slot in a
  thread cache stays assigned so a sweep cannot reclaim its pages.
* An atomic mark records the exact start of a live allocation. Freeing
  a slot must clear that mark before the slot can enter any cache.

The side metadata packs the first 64 slabs of every domain together, so
a process that uses a few slabs in many domains touches only a few of
its pages. The remaining slabs of each domain are contiguous.

Each [thread cache](../Libraries/LibAllocator/src/heap/cache.rs) has one
stack per domain and class. A stack holds up to 128 slots or 4 KiB of
slot storage (8 KiB on Windows), whichever is smaller. The cache commits
stack space on first use.

### Runs and synchronization

Larger or more strictly aligned requests use
[runs](../Libraries/LibAllocator/src/heap/runs.rs) of 64-byte units.
Boundary tags record the length of a run at both ends so the allocator
can find either neighbor without scanning the region.

Runs have no thread cache, so every request takes a lock. To keep threads
from waiting for one another, runs have four shards on Linux and macOS and
eight on Windows. Each shard but the first has 1/32 of each run region,
which its threads use for requests of up to 64 KiB. Longer requests, and
all those of the first shard, share the rest. Layouts too small to split
keep each region whole.

Each domain has a lock for the runs of each shard, a lock for assigning
new slabs and one lock per bin. A thread that cannot take a lock after a
short spin waits in the OS. Only the bin lock can nest another lock, and only
to obtain a slab from its own pool. Thread-local stack operations and
shuffling need no lock.

### Limiting fragmentation

Small allocations lose some space to rounding. The allocator first
rounds up for alignment, then chooses the smallest size class that
fits. Classes are 8 bytes apart through 128 bytes, then there are eight
classes per doubling up to 1 KiB. For example, a 257-byte request with
8-byte alignment takes a 288-byte slot.

A bin refills from the slab with the lowest address that has space
left, and a full thread cache returns the slots with the higher
addresses. The remaining slabs then get a chance to empty, and what
lives long gathers in few slabs, even if far more was live when it was
allocated. Each refill draws from a single bitmap word in one slab,
even if the cache has room for more. A live slot can still keep a page
resident, and a free slot in one class cannot serve another.

For runs, the allocator searches for a hole before extending the
region. It starts with the smallest size bucket that could fit the
request and checks alignment. From 1 KiB up to but excluding 32 KiB,
each possible run length has its own free list. Starting at 32 KiB,
holes share eight lists per doubling of length.
After a few holes that are too short or badly aligned, it only considers
those long enough to fit at any offset. A region that cannot grow searches
them all before a request fails.
The allocator splits off unused space on either side of a new run and
merges adjacent holes on free. A fragment smaller than the minimum
1 KiB run can rejoin a neighbor when that neighbor is freed.

A run can grow into the following hole or extend at the end of the
region. When the requested size is a multiple of the page size, the
allocator prefers a page boundary. That way, freeing the run can
release all its pages even if both neighbors remain live. If the
region would run out of space, the allocator retries with the
alignment the caller requested.

### Reclamation

`Local::collect` flushes the calling cache. Idle workers share a global
sweep when requests arrive within 64 ms of each other. A partial slab
with newly freed slots waits one sweep before returning whole unused
pages. `Allocator::collect` forces a sweep immediately. Neither operation
flushes other threads' caches. Bins and runs also bound the empty storage
they retain between sweeps. Empty slabs keep their pages until they have
been empty for 100 ms, up to 256 MiB in all bins, since a program that
frees a large structure often builds another. On macOS a bin keeps at
most two dirty empty slabs.

Each run shard triggers its own collection when its dirty storage
exceeds a threshold. The threshold is 4 MiB on macOS and 32 MiB on Linux
and Windows, where each additional shard uses 8 MiB. Above an eighth of
its threshold, frees also return the pages of free runs that did not
change for one to two epochs of 50 ms, so that memory a burst no longer
needs does not wait for a sweep.

Linux uses `MADV_FREE`, which leaves the pages mapped until the kernel
needs memory, so reusing them before then takes no page fault. Until
then they count toward RSS; subtract `LazyFree` to leave them out.

Windows uses `MEM_RESET` and then unlocks the pages, which takes them out
of the working set but leaves them committed. Whole empty slabs, holes of
at least 64 KiB and the free end of each run region are decommitted
instead, and committed again on reuse. If that fails at the commit limit,
the allocation fails and changes nothing.

macOS uses `MADV_FREE_REUSABLE`, which takes
a page out of the process footprint at once but can leave it resident
until the kernel needs it. A bitmap with one bit per page records the
discarded pages, and the heap calls `MADV_FREE_REUSE` on them before it
hands them out again, so the kernel counts them again. That call counts
every resident page in the range, written or not, so macOS replaces
ranges of 1 MiB or more with fresh anonymous memory instead. Code
requiring zeroes must initialize the bytes. Reclaiming a page never
changes its domain.

## Tests

```sh
cargo test --locked -p liballocator --no-default-features
cargo test --locked -p liballocator --features native-heap
cargo test --locked -p allocator_ffi --features native-heap
```

The size-class tests cover both page sizes on every supported host.
Run the heap tests on kernels with each page size to exercise actual
mapping, protection and reclamation. The Linux address-space test
changes its own soft `RLIMIT_AS` to exercise a failed reservation and
a successful retry under a tight limit.
