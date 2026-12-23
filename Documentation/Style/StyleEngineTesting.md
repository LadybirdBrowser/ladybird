# Testing and debugging the style engine

[StyleEngine.md](StyleEngine.md) describes the engine.

The correctness bar: **what an incremental update installs must equal what a cold pass over the same inputs computes.**
Over-invalidation costs time and is not a correctness bug. Missed invalidation is.

## Tests

**Rust unit tests** are in `Libraries/LibWeb/Rust/src/css/style/`. `tests.rs` drives the engine through the entry points the
bridge uses, and `differential_tests.rs` compares restyles with cold passes over generated rules and mutations. They run in
the `Rust/libweb_rust/lib-libweb_rust` ctest, from the build directory, or with `ninja libweb_rust-test`. Do not run Cargo from
the repository root.

**Web tests** under `Tests/LibWeb/Text/input/css/` assert behavior: computed styles after mutations.

```sh
./bin/test-web --filter '*css*' --filter '*CSS*'
```

**Memory budgets** under `css/style-memory/` print whether each owner stays within its budget per element, rule and document.

**`--verify-style`** runs the tests with the self-check on:

```sh
./bin/test-web --verify-style --filter '*css*'
```

## Debug switches

| Environment variable | What it does |
| --- | --- |
| `LIBWEB_STYLE_SELFCHECK` | After each update that installed styles, compares the engine's state with a cold reference pass on a fork of the engine. `report` prints differences, and any other value but `0` aborts on them. `threads` also compares cold passes on several threads. |
| `LIBWEB_STYLE_AUDIT_CACHES` | Checks what the traversal's caches answered against computing it. |
| `LIBWEB_VERIFY_STYLE_CHUNKS` | Checks the reads recorded for shared group chunks. |
| `LIBWEB_STYLE_THREADS` | Sets the number of threads a pass uses. |

`internals.styleSelfCheck()` compares the live engine with a cold pass and with the records the host installed, and answers each
difference as a line naming the element.

## Debugging

**A page styles wrong.** Reduce it to a test and run it with `LIBWEB_STYLE_SELFCHECK=report`. A difference there means the update
missed something: the report names the element and what differs. If the self-check passes, the bug is outside the
incremental path: in what the host publishes, in computation itself (a cold pass is wrong too), or in the consumer.

**Performance.** A profile shows host and engine cost side by side. The style trace says which elements an update restyled,
and `Meta/StyleUpdateCapture/` captures how long it took for a page.

## Writing tests

- A behavior fix lands with a test that failed before it.
- To assert invalidation reach, trace the passes the mutation causes (`styleWork()` and `styleTest()` in
  `Tests/LibWeb/Text/input/work-test.js`) and check the elements they restyled, rather than counting or timing them.
- Reach a retained state, such as warm caches, through ordinary DOM and CSSOM operations in the test.
