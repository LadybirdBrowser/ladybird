<!--
Copyright (c) 2026-present, the Ladybird developers.

SPDX-License-Identifier: BSD-2-Clause
-->

# LibAllocator

[LibAllocator](../Libraries/LibAllocator/src/lib.rs) supplies the Rust allocation
interface. Browser clients share the same AK heap across dynamic
libraries. Ladybird uses mimalloc in ordinary builds. Standalone Rust
tools use the system allocator unless they link AK.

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

## Tests

```sh
cargo test --locked -p liballocator --no-default-features
cargo test --locked -p liballocator
```
