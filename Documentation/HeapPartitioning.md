<!--
Copyright (c) 2026-present, the Ladybird developers.

SPDX-License-Identifier: BSD-2-Clause
-->

# Heap partitions

A web page can choose the contents of a byte array. Reusing the address
of a freed object for that array can expose those bytes through a dangling
pointer to the object. Keep byte storage, arrays of handles and native
objects in distinct partitions. Choose the partition where the storage
type is known, and keep it through growth and ownership transfers.

[HeapPartition](../AK/kmalloc.h) identifies a storage role. Its numeric
values also appear in [allocation traces](AllocationTracing.md). Append
new partitions without renumbering existing ones.

| ID | AK partition | Intended storage |
|---|---|---|
| 0 | General | Unclassified allocations and existing C++ objects |
| 1 | ArrayBuffer | ArrayBuffer backing stores |
| 2 | Buffer | Bytes and arrays of scalars |
| 3 | Layout | Layout nodes |
| 4 | String | String data |
| 5 | PointerArray | Arrays of pointers and handles |
| 6 | Container | Mixed records, including containers with inline storage |
| 7 | HashTable | Buckets |
| 8 | Rust | Unclassified Rust storage with at least pointer alignment |
| 9 | Object | Individually reviewed native objects |
| 10 | RustUnaligned | Unclassified Rust storage with less than pointer alignment |
| 11 | Callable | Function pointers and callable storage |
| 12 | Bytecode | Interpreter instructions |

## Allocating arrays

Use `kmalloc_array<T>(count)` for a fallible allocation of uninitialized
storage. It checks the byte count for overflow and honors extended
alignment. `Vector` and `FixedArray` use this helper for their elements.

The default for a record is Container. Trivial copying does not tell
us whether a type contains a pointer. A type alias for an integer also
cannot tell us that a number represents an address. Wrap such values
in a distinct type and review the classification of that type. Keep a
container's own allocation separate from its element storage. Inline
data remains part of its owner even if the container can grow out of line.

## Limits

AK selects a mimalloc heap per partition on each allocating thread.
This separates active pages. An empty page can change hands, and
mimalloc manages the heaps of threads that exit. Selection of a heap
does not reserve an address range for the process lifetime. The address
and thread sanitizer builds use the system allocator.
