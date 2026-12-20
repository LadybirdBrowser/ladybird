<!--
Copyright (c) 2026-present, the Ladybird developers.

SPDX-License-Identifier: BSD-2-Clause
-->

# Recording AK allocations

An opt-in mimalloc build can record the allocation requests that reach
AK, including requests from Rust through AK. The recorder observes each
process separately. It does not see memory allocated directly by another
library, page residency, or which bytes the caller touched.

**Keep traces private.** They contain addresses and allocation sizes.
The [stats logs](StatsLog.md) can contain URLs. Use a new private
directory on a local disk and allow 48 MB per million events.

## Recording a visit

Start from an existing POSIX mimalloc build. The recorder is off by
default and incompatible with the address and thread sanitizers.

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

The eight ASCII bytes `AKTRACE1` precede fixed-size, native-endian
records. Each record occupies 48 bytes, with the layout
`=QQQQQIBBH` in Python's struct notation.

| Field | Bytes | Meaning |
|---|---:|---|
| Time | 8 | Nanoseconds from CLOCK_MONOTONIC |
| Address | 8 | Allocation result or address being freed |
| Size | 8 | Requested size, or element size for calloc |
| Usable size | 8 | Capacity reported by mimalloc for a successful allocation |
| Argument | 8 | Count for calloc, alignment for aligned allocation, old address for realloc |
| Thread | 4 | Sequential thread ID within this process image, starting at 1 |
| Operation | 1 | 0 malloc, 1 calloc, 2 aligned, 3 realloc, 4 free, 5 collect, 6 end |
| Partition | 1 | 0 General, 1 ArrayBuffer, 2 Buffer, 3 Layout, 4 String |
| Reserved | 2 | Zero |

Use file order, including for equal timestamps. A successful realloc
replaces its source even if the address stays the same. A failed
allocation has a null result. A failed realloc keeps its source live.
The recorder omits null frees. Only allocation requests carry a
partition. A collection marks completion of an explicit AK collection
by the calling thread. Objects still live at the end of the recording
can be freed later.
