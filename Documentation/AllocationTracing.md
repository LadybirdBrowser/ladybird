<!--
Copyright (c) 2026-present, the Ladybird developers.

SPDX-License-Identifier: BSD-2-Clause
-->

# Recording AK allocations

An opt-in build can record the allocation requests that reach AK,
including requests from Rust through AK. The recorder observes each
process separately. It does not see memory allocated directly by another
library, page residency, or which bytes the caller touched.

**Keep traces private.** They contain addresses and allocation sizes.
The [stats logs](StatsLog.md) can contain URLs. Use a new private
directory on a local disk and allow 48 MB per million events.

## Recording a visit

Start from a POSIX build using either LibAllocator or the system allocator.
The recorder is off by default and incompatible with the address, memory
and thread sanitizers.

```sh
cmake -S . -B Build/release -DENABLE_ALLOCATION_TRACING=ON
cmake --build Build/release --target ladybird TestAK
ctest --test-dir Build/release -R '^test-allocation-trace$'
run=$(mktemp -d "$PWD/Build/allocations.XXXXXXXX")
LADYBIRD_ALLOC_TRACE_DIR="$run" LADYBIRD_ALLOC_TRACE_STOP_FILE="$run/stop" \
    Build/release/bin/ladybird --temporary-profile --stats-log-dir "$run" https://ladybird.org/
```

With the browser still running, create the specified stop file from
another terminal. Each process with stats sampling enabled checks this
path on its stats timer. Allow time for busy event loops to respond
before closing the browser. The recorder also finishes at normal exit
and on orderly renderer disconnection. A crash or immediate exit can
leave a truncated trace. Check for an end record in each renderer.

Each process image writes a new file named
`<pid>-<monotonic seconds>-<nanoseconds>.aktrace` in the directory.
Match renderers to `ladybird-render.<pid>.jsonl` by PID and time
interval. An exec can reuse a PID. Linux starts renderers independently
during a recording so that their traces include allocations they would
otherwise inherit from the zygote.

Do not use the recording build to time the original program. Collecting
events requires a lock and writes to disk. The recorder orders a free
before releasing the address, an allocation before returning its result,
and a realloc under the lock since it may release an address. It flushes
each batch of 1,024 events, at collection, and at the end of the run.

## Binary layout

The eight ASCII bytes `AKTRACE2` precede fixed-size, native-endian
records. Each record occupies 48 bytes, with the layout
`=QQQQQIBBH` in Python's struct notation.

| Field | Bytes | Meaning |
|---|---:|---|
| Time | 8 | Nanoseconds from CLOCK_MONOTONIC |
| Address | 8 | Allocation result or address being freed |
| Size | 8 | Requested size, or element size for calloc |
| Usable size | 8 | Capacity of a successful allocation, or the requested size if unavailable |
| Argument | 8 | Count for calloc, alignment for aligned allocation, old address for realloc, mode for collect (0 idle, 1 forced) |
| Thread | 4 | Sequential thread ID within this process image, starting at 1 |
| Operation | 1 | 0 malloc, 1 calloc, 2 aligned, 3 realloc, 4 free, 5 collect, 6 end |
| Partition | 1 | Index in [HeapPartition](../AK/kmalloc.h), starting at 0 for General |
| Flags | 2 | Bit 0 marks a Rust request. All other bits are zero. |

Only aligned allocations and reallocations can carry the Rust flag.
The partition describes what is stored, independently of the caller.
For example, both Rust and C++ can request byte storage. The replay
tool also accepts `AKTRACE1` files, where the flag field must be zero
and the language of a request is unknown.

Use file order, including for equal timestamps. A successful realloc
replaces its source even if the address stays the same. A failed
allocation has a null result. A failed realloc keeps its source live.
The recorder omits null frees. Only allocation requests carry a
partition. A collection marks completion of an explicit AK collection
by the calling thread. Older recordings always replay collections in
idle mode because they stored zero in the argument field. Objects
still live at the end of the recording can be freed later.

## Inspecting and replaying

Build the tool in an ordinary POSIX build. It links the AK allocator
from that build. Leave recording disabled for measurements.

```sh
cmake --build Build/release --target allocation-replay
trace=path/to/renderer.aktrace
Build/release/bin/allocation-replay inspect "$trace"
Build/release/bin/allocation-replay time "$trace"
```

Use a complete trace from a single process, with matching byte order.
Inspect mode checks the stream and reports the peak live count and
requested bytes without allocating the recorded objects. It also
counts frees by a thread other than the one that last allocated or
resized the object. A trace can legitimately end with live objects.

Replay only trusted recordings. A trace can request arbitrary amounts
of memory. The tool validates the whole trace before calling AK and
replaces addresses with slot indices. Allow about 24 MB per million
successful operations on a 64-bit machine, in addition to the live
heap and the address table used during validation.

Time mode runs the successful requests and collections on one thread
in file order, without delays. It skips failed requests, passes the
total size to calloc, and uses one byte for a zero-size realloc to
avoid ambiguity about ownership. It writes one byte on every page of
each successful request, including reallocations. This approximates a
workload that uses all its storage.

Elapsed and CPU time and page faults include the replay loop and the
writes. They exclude parsing, initializing the slot table and freeing
objects still live at the end. Use separate invocations for repetitions.
These measurements do not capture contention, the cost of remote
frees, or browser responsiveness.

## Measuring memory

Use two more invocations so that bookkeeping for fragmentation does
not affect either resident memory or timings.

```sh
Build/release/bin/allocation-replay footprint "$trace"
Build/release/bin/allocation-replay fragmentation "$trace"
```

On Linux, footprint reports **RSS minus LazyFree** first and raw RSS
separately. Both are changes from a baseline that includes the parsed
trace and initialized slots. A negative change is possible if other
pages in the process are reclaimed. The tool reads
`/proc/self/smaps_rollup` at intervals of at least 100 ms of recorded
time and at the end. Peaks between samples can be missed. The tool
rejects samples with swapped pages because a drop in RSS can then
obscure memory use.

On macOS, footprint reports the change in the process's physical
footprint, the figure that Activity Monitor shows and memory limits
apply to, at the same intervals. An allocator that writes to a page it
marked with `MADV_FREE_REUSABLE` without first marking it with
`MADV_FREE_REUSE` makes this figure smaller than the memory it uses.
Compare the fragmentation results to detect that.

Fragmentation reports two differences after every operation.

- The number of bytes in the union of pages containing live blocks,
  including their usable capacity, minus requested bytes. This counts a
  shared page once, even when it contains many blocks.
- Usable capacity minus requested bytes. This is the part of the first
  difference due to slack within live allocations.

These counts use the host's page size. They exclude empty pages and
separate allocator metadata and do not imply that pages are resident.
Means use recorded durations through the end marker. Replay runs at
full speed, so time-based purging can behave differently in a browser.
