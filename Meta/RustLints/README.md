# Rust lints

A rustc driver with lints for the Rust crates that use libjs_rust's GC, the first two ported from the LibJSGC clang
plugin:

- `gc_container_on_stack` (`gc_pointer_container_on_stack` in C++): a local, parameter, return value or unsizing
  coercion whose type owns a GC pointer through heap memory that the collector does not scan (`Vec`, `VecDeque`,
  `HashMap`, `BTreeMap`, `Box`, `Rc`, `Arc`, `SmallVec`, a boxed closure that captures one, a struct holding any of
  these, ...). Keep such lists in a `MarkedVec`, or lend them from one.
- `root_in_traced_type` (`strong_root_fields_in_gc_allocated_types`): a field that holds a `Root` or `MarkedVec` in a
  type that implements `Trace`.
- `untraced_gc_pointer`: a field marked `#[gc(untraced)]`, which `#[derive(Trace)]` skips, whose type can hold a GC
  pointer. A field whose cells something else keeps alive says what with `#[gc(untraced = "...")]`.
- `gc_pointer_in_drop`: the `Drop` of a type that the crate's cells own, by value or through heap memory, dereferences a
  `Gc`. Cells are dropped while the collector sweeps, when the cells they point to may be gone already. What needs other
  cells belongs in `Finalize`, which runs while every cell that dies is intact.
- `gc_container_in_untraced_type`: a type that does not implement `Trace` keeps a GC pointer in a field through heap
  memory, an `Rc` or a `Box` included. Nothing traces its values wherever they are held: implement `Trace` for it, so
  that its owner traces it, or tie it to a deferral.
- `gc_ref_cell_without_gc_pointers`: a `GcRefCell` field whose state the collector never reads, because the field is
  untraced or its type holds no GC pointer and no type with a hand-written `Trace`. Such state takes a `RefCell`.

One more lint is not about the GC:

- `raw_generation_counter`: an integer of fewer than 64 bits whose name ends in `generation`, `stamp`, `epoch` or
  `serial` is counted up by one. Such a count can come around again, where what a cache remembered long ago looks
  current. Use `ak::GenerationCounter`, or `ak::SmallGenerationCounter` where the size matters, which says when its
  generations start over. Like the other lints, it only sees the crates that `run.sh` checks: LibJS, LibWeb and what
  they depend on.

A GC pointer is a reference to a `GcCell`, a value of a type of the crate that implements `Trace` by hand, as `Gc`,
`Value` and `PropertyKey` do, a trait object whose trait requires `Trace`, or LibWasm's runtime `Value`. A type that
hides cell pointers in its bits has to trace them to keep their cells alive, so it shows itself to the lints. LibWasm's
`Value` cannot trace itself, since only a reference's Wasm type says how, so it is listed by path. What
`#[derive(Trace)]` implements is checked through the fields.

The check reads types after inference, so `let cells = make_cells();` is checked as `Vec<Gc<Cell>>`. Std containers
need no list: a container owns its storage through a `PhantomData<T>` next to its pointer, and the lint treats that `T`
as heap memory. `SmallVec` keeps its spill behind a bare pointer, so it is listed by path.

These pass:

- Types that implement the unsafe `KeepsAlive` marker: `Root` and `MarkedVec`, whose values are roots, `Deferred`,
  which cannot outlive the `DeferGc` it is tied to, and the `Vm`, which is the root set. LibWasm's `MarkedValues`,
  whose store traces its values, is listed by path. References and slices borrow, and pass too.
- Types that implement the unsafe `SweptAfterCollection` marker, whose pointers do not keep cells alive, or the unsafe
  `HoldsNoCells` marker, like `NonSymbolPropertyKey`.
- The parameters, locals and return values of a function or closure that takes a `&DeferGc` (a type that implements
  the unsafe `DefersCollections` marker, as the `Sweep` of a collection's sweep callback does too, and LibSnapshot's
  `Loader` and `Writer`, which only a deferral can make), and of the closures in it, which nothing collects while they
  live. What such a function returns is checked where its caller holds it. A guard bound in a body covers nothing, as
  it can be dropped while what it should cover lives on.
- A struct with a field of a type that implements `DefersCollections`, a `&DeferGc` or a `Deferred`, which its values
  cannot outlive.

A cell exists by value only while `Heap::allocate()` builds it, in the closure it is given, which takes the deferral
that lasts until the cell is in the heap: C++ constructs cells in place the same way. The constructors of cells and of
their storage that hold GC pointers in heap memory take a `&DeferGc`, so that only such a builder can call them.

The lints find the types of the GC through the traits in `libjs_rust::gc::lint_markers` (and `GcCell` and
`SweptAfterCollection`) and through libgc_api's `Trace` and `DefersCollections`, and stop with an error if one is no
longer where they look, so that moving a type does not hide it.

## Running

```bash
Meta/RustLints/run.sh
```

builds the driver on the nightly pinned in `rust-toolchain.toml` (it links that nightly's compiler, so it needs the
`rustc-dev` component) and runs `cargo check` on the JS runtime, web bindings, web runtime and command-line embedders
with the driver as `RUSTC_WORKSPACE_WRAPPER`. Dependencies outside the workspace are compiled by the nightly's plain rustc. Set
`LADYBIRD_RUST_LINTS_WARN=1` to report hits as warnings, so crates that depend on one with hits are still checked, and
`LIBWEB_RUST_BINDINGS` to the `RustBindings.rs` of a build to check the generated bindings too.

The tests compile each `tests/ui/*.rs` against stand-ins for libjs_rust, smallvec and libwasm_engine and compare the
diagnostics with the `//~ ERROR` annotations:

```bash
cargo test --manifest-path Meta/RustLints/Cargo.toml
```

## Suppressing a hit

The lints exist only under the driver, so name them under the cfg it sets, with a reason:

```rust
#[cfg_attr(ladybird_gc_lints, expect(gc_container_on_stack, reason = "every cell is also in the realm's list"))]
let cells = ...;
```

An `allow` or `expect` without a reason is an error. Prefer `expect`, which warns once the hit is gone.
