# LibWeb wrapper architecture

LibWeb exposes internal C++ implementation objects to JavaScript through a
three-layer wrapper model:

1. `Web::Bindings::Wrappable` is the implementation-side base for objects that
   can be reflected into JavaScript.
2. Wrappers are `JS::HostObject`s that hold the implementation object in their
   wrappable slot. For each interface, the WebIDL generator emits a host class
   table, whose hooks implement the Web-facing object behavior, and a
   `create_*_wrapper()` function in `Web::Bindings`.
3. `WrapperWorld`
   (`Libraries/LibWeb/Bindings/Rust/src/bindings/wrapper_world.rs`) owns wrapper
   identity for one observable world. Wrapping an implementation object means
   looking up or creating the wrapper in the caller's `WrapperWorld`.

This gives LibWeb one wrapper identity per `(implementation object,
WrapperWorld)` pair, while still allowing the same implementation object to be
observed through different realms or isolated worlds.

## World model

Each HTML agent owns one main-world `WrapperWorld`. For windows this means one
cell per similar-origin window agent, not per `Page`: same-agent auxiliary
pages such as same-origin `window.open()` can directly observe each other's DOM
objects and must therefore share main-world wrapper identity. Worker agents
naturally get their own main-world cell. Cross-origin windows in one WebContent
process currently share its `SimilarOriginWindowAgent`, so they also share this
cell; proper agent-cluster separation is future work (including the same-process
COOP/`noopener` popup case noted in `PageClient.cpp`).

A world other than the main one, as that of a browser extension, has its own
wrapper cache and must not share main-world slots. It spans Windows as the main
world does, as the isolated world of a content script does in other browsers:
each Window has one realm per such world, which the bindings create the first
time script of the world needs it, as when the world reaches a same-origin
child window or wraps an object whose relevant global is that Window
(`Libraries/LibWeb/Bindings/Rust/src/bindings/world_realms.rs`).
Creating it runs no script. Its global object is the wrapper of the Window in
the world, its global this value is the world's WindowProxy for the browsing
context, and the principal realm of the Window keeps it alive. A new Window
after a navigation gets new realms on demand; those of the old Window die with
it, or come back with it from the back/forward cache.

The agent keeps the worlds other than the main one by name
(`extension_world()`), so that each Window of the agent, in any frame of
any page, names the same world by the same name, as script of one extension in
every frame must share its world. The test hook `internals.evaluateInWorld()`
names its world this way.

An object is wrapped in the realm that its relevant global object has in the
world, so that it has one wrapper per world whichever realm of the world asks
first. The realms of one world are one world: objects pass between them as
between same-origin frames in the main world, and the same-origin checks between
Windows apply to them as in the main world. Creating the realm of a world for a
Window hands that world no object of the main world, and the main world never
sees the realm of another world: the global object, the expandos and the
prototypes of a Window are those of a (Window, world) pair.

The Rust bindings own the storage of wrappers
(`Libraries/LibWeb/Bindings/Rust/src/bindings/wrapper.rs`). The wrapper of an
implementation object in the main world is in an inline weak slot of its
`Wrappable`, which Rust reads and writes in place. The wrappers of a non-main
world are in a weak map in the `WrapperWorld` cell, which each realm of the world
keeps alive. A main-world
wrapper cache hit from a different main-world cell is treated as an invariant
violation; cross-agent object graphs are not directly shared.

## Realm rule

Generated bindings make one realm decision per IDL member. Instance members
default to the validated receiver realm; static members, constructors, and
namespace members use the caller/current realm; `[NeedsCallerRealm]` is the
single opt-out for instance members whose observable allocation realm is the
caller realm.

The detailed policy, including exception wrapping and current opt-out
categories, lives in
[REALM_POLICY.md](../Meta/Generators/libweb_bindings/REALM_POLICY.md).

A `WindowProxy` object follows its `[[Window]]` into the realm that Window has
in the proxy's world, so the realm of a call on the proxy is that of its active
Window in every world. A main-world proxy whose `[[Window]]` is of another
process is in the empty realm; one of another world stays in the realm of the
Window it followed last.

## Realms for DOM developers

Implementation code should not mention realms unless the algorithm is
explicitly binding-adjacent or JS-object-materialization code. Bindings choose
the observable realm for exceptions, return values, callbacks, and ordinary
wrapper creation.

For day-to-day DOM implementation work, realm decisions should fit in this
contract:

> Implementation code never mentions realms. Bindings choose realms. You think
> about global ownership in exactly two situations: (1) an object of an
> interface implemented in Rust may be observed from several globals before it
> is wrapped — implement `Wrappable::relevant_realm()` and return the realm of
> its relevant global object; (2) you mint a `Promise` for later
> resolution — use the promise vending helper for the relevant object or
> settings object. Everything else — exceptions, return values, events,
> callbacks — is realm-free in ordinary implementation code.

Existing implementation-side realm mentions are transitional unless they are
needed for spec-selected JS object materialization, stream/chunk conversion,
structured serialization, module/script plumbing, or callback invocation. New
realm mentions outside `Bindings/`,
`HTML/Scripting/`, and `WebIDL/` should be treated as architecture changes and
must be justified in the lint allowlist.

## Direct getters

Use `[DirectGetter]` when reading a field gives the exact result of a getter
without running any observable steps. Keep the ordinary implementation. It
handles exceptions, missing wrappers and values outside the JIT's fast path.
Setters still run all their normal steps.

A regular zero-argument method can use the same annotation when it just
reads a field. For example, `Node.hasChildNodes()` checks whether the first
child member holds a node. The JIT checks the callee and the receiver.

For example, the IDL of `ImageData` declares

```webidl
[DirectGetter] readonly attribute unsigned long width;
```

and the Rust implementation declares the field in its `impl ImageData` block.

```rust
pub(crate) const WIDTH_GETTER: Field = Field::immutable(offset_of!(Self, width), FieldKind::Uint32);
```

For a Rust getter on a C++ interface, declare `Fields::INTERFACE_ATTRIBUTE`
in [direct_getters.rs](../Libraries/LibWeb/Rust/src/dom/direct_getters.rs)
or next to the field, as in [event.rs](../Libraries/LibWeb/Rust/src/dom/event.rs).
Mixins and aliases can name a shared field explicitly. For example,
`[DirectGetter=first_element_child]` selects `Fields::FIRST_ELEMENT_CHILD`
for both `ParentNode.firstElementChild` and `Document.documentElement`.
Use offsets from the start of the wrappable and match the actual storage
width. The generated bindings check at compile time that the field kind
matches the IDL return type. Choose an immutable field only when its
value stays constant for the lifetime of the implementation. A readonly
attribute can change after a DOM operation.

The bindings generator builds one static description per binding. Both
the interpreter and the JIT read it. The generator supplies the receiver
check based on the interface. Node classes use their
class id range, other C++ interfaces use the host class chain, and Rust
implementations in host data require an exact class match. The JIT checks
the actual getter and the receiver before reading the field. This allows
different node types to share one fast path while respecting JavaScript
overrides. For a link, it reuses a live main-world wrapper only when the
receiver is also its implementation's main-world wrapper.

`NodeList` and `HTMLCollection` share a storage description for `length`
and indexed reads. See
[`install_direct_indexed_getter`](../Libraries/LibWeb/Bindings/Rust/src/bindings/interface.rs).
For indexed reads the JIT requires an exact host class match. It can read
a static list's vector or, after checking the generation of a live
collection, a cached item or array. LibWeb handles traversal and cache
updates. For example, `childNodes` and `children` can keep an array when
a second walk starts. After mutation, reading `length` alone does not
rebuild that array. A miss goes through ordinary lookup so inherited
properties are still visible.

## Preservation and wrapper state

Any non-default JavaScript state on a platform wrapper preserves that exact
wrapper. This includes:

- ordinary, accessor, and symbol expandos;
- expando creation through inline-cache paths;
- subclass construction state;
- custom prototypes;
- non-default extensibility/frozen/sealed state.

The C++ inline-cache preservation trigger is
`JS::Object::Flag::RequiresSlowAddOwnProperty`: platform wrappers set this flag
so fast expando writes route through the preserving add-own-property path.

Preservation is intentionally append-only for a wrapper. Deleting an expando
does not unpreserve the wrapper; tests for deletion should assert the deleted
property stays deleted after GC, not that the wrapper becomes collectable.

Tests should use `withCollectedWrapper(makeAndMark, reacquire, verify)` from
`Tests/LibWeb/Text/input/include.js` when checking preserved-wrapper behavior.
That helper verifies `internals.wrapperIsPreserved()` before forcing GC, drops
the local wrapper reference, then re-acquires through the implementation object.

## Liveness model

Ordinary wrapper/implementation edges are:

- wrapper to implementation: strong, generated wrapper member;
- implementation to cached wrapper: weak, through the inline main-world slot
  and the map of a non-main world;
- implementation to preserved wrapper: strong, visited by `Wrappable` in the
  main world, and an ephemeron of the implementation in the Rust data of any
  other world.

LibGC finalization clears wrapper cache entries before weak pointers are
observed as live again. Code that depends on weak wrapper caches relies on that
ordering: wrapper finalization removes the cache entry, then weak references can
clear.

## Values of a wrapper world

Script of one world must never get a JS object of another world. Objects that
keep script values beyond a call, such as `CustomEvent.detail` or
`Animation.ready`, are the place where that can go wrong: the value comes from
one world and a getter may return it to another. The Rust bindings make the
compiler check this with the types of
`Libraries/LibWeb/Bindings/Rust/src/bindings/world.rs`:

- `BrandedCallContext<'w>` is the context of one call. `'w` is its brand: a
  lifetime that names no data and that no other call shares.
  `CallContext::with_brand()` creates one for a closure that must accept any
  lifetime, so each call gets a fresh brand. `CallContext` itself is private to
  `bindings/`: code outside it gets a context only as a `BrandedCallContext`,
  from the bindings, from `with_call_context()` for steps that run outside a
  call, such as those of a task, or from `with_brand()` for a fresh brand of the
  same realm. The bindings call every implementation with one, and an
  implementation that takes no script values takes it as
  `&BrandedCallContext<'_>`. So do the methods of the traits of the bindings,
  such as `ToJs` and `Maplike`.
  If a realm is current while the steps of a context run, it is of the world of
  the context, as the engine creates most of what it throws in the current
  realm: `with_call_context()` enters the realm of the context if the current
  realm is of another world. The `call()`, `get_method()` and iterator
  operations of a context run script with branded values.
- `Value<'w>` is a script value of the world of that call, and `Promise<'w>` a
  Promise object of it. Both are `Copy` and as large as the raw value they wrap.
  They cannot outlive the call or pass to another call, as no other code can name
  `'w`.
- `StoredValue` and `StoredPromise` keep a value or a promise in an object.
  `StoredValue::store()` takes a `Value<'_>` of any call, and `From` takes a raw
  value. The only way back is `load(cx)`, which converts the value for the world
  of the call: the value itself for a primitive or an object of that world, the
  wrapper of the same platform object in that world, a structured clone, or the
  promise of the call's realm that mirrors the stored promise. An object that
  cannot be cloned loads as null in another world, as a function stored as
  `CustomEvent.detail` does: an object may not stay an object.
- `StoredIterator` keeps an Iterator Record in an object. It has no `load()`, as
  nothing converts an iterator for another world: using it in a call of another
  world fails an assertion at run time.

The generated bindings declare the members of an interface that take or return
`any`, `object` or a promise type with these types: the getter of a stored value
is `fn detail<'w>(&self, cx: &mut BrandedCallContext<'w>) ->
WebIdlResult<world::Value<'w>>`. Returning the stored value without `load()`
does not compile, and neither does returning a value that another call gave.
Dictionaries hold their `any` and `object` members as `StoredValue`, and a
sequence of `any` or `object`, as a transfer list or variadic arguments, is a
`MarkedVec` of `StoredValue`. A promise argument is a `StoredPromise`, as the
implementation keeps it, as are the values of a record of promises, and the
object of a union such as `(object or DOMString)` is a `StoredValue`. Only the generated bindings brand the arguments of a
call, through
`BrandedCallContext::argument_unchecked()`, and those of the type `object` as an
`Object<'w>`, through `object_argument_unchecked()`. `raw()` leaves the brand,
for code that does not take branded values yet.

A `StoredPromise` also settles and reacts without leaving the brand.
`StoredPromise::create()` makes one in a realm, and `resolve()` and `reject()`
take any `ToWorldValue`: a branded or a stored value, a platform object, a
primitive, or a raw value, which they convert for the world of the promise.
`react()`, `upon_fulfillment()` and `upon_rejection()` take plain `fn` steps
whose captures are `'static` and traced, and give them a `BrandedCallContext`
of the promise's realm with the value as that world sees it. Each method takes
the `StoredPromise` by value: copy it out of a `GcRefCell` before the call, as
settling a promise can run script.

Callbacks take their arguments the same way. `CallbackFunction::invoke(cx,
this, (a, b))` converts the this value and a tuple of `ToWorldValue` arguments
for the world of the callback in its realm, and returns the result as a
`Value<'w>` of the caller's world. `invoke_detached()` and
`invoke_and_report()` are for steps that run outside of a call, and
`PromiseCallbackFunction::invoke()` returns a `StoredPromise`.
`CallbackFunction::construct()`,
`CallbackInterface::call_user_object_operation()` and
`CallbackInterface::call_handle_event()` convert as `invoke()` does. A list of
raw or stored values, as the variadic arguments of a call or the arguments of a
timer, converts as a tuple does, and is lent as it is if each value is of the
world of the callback already. No form takes raw arguments.
An implementation gets a callback whose results are plain data, such as a
`NodeFilter`, as a `TypedCallbackFunction<T>` or a `TypedCallbackInterface<T>`.
Its `invoke()` or `call()` converts the result to the return type `T` in the
realm of the callback, with the conversion that the generated bindings give
it, and it has no method that returns a script value. A value is converted to
its IDL type in the realm it comes from, before it crosses into another world;
a branded value is never coerced, and the lint rejects a `to_*` method on the
branded types.

An exception that script threw stays raw in `Exception::Thrown`, and
`Exception::throw()` converts its value for the world of the realm it throws
into, as `load()` converts a stored value: script of another world gets a clone
of an Error and its own wrapper of a DOMException.

Two lists track the code that keeps raw values. Both only shrink:

- `Meta/Generators/libweb_bindings/raw_script_value_definitions.txt` names the
  interfaces and dictionaries whose bindings still pass raw values. A definition
  that is not on it gets branded bindings. The generator fails when a definition
  on the list no longer takes, returns or holds a script value.
- `Meta/Linters/libweb_raw_script_value_files.txt` names the Rust files that
  keep raw values in their structs and enums by design, each with its reason:
  the binding infrastructure, and the few files whose raw values reach no
  script of another world, such as the objects of WebAssembly: their
  interfaces are `[NotSharedAcrossWorlds]`, so script of another world gets
  null for them, or a clone of its own for a module and a shared memory.
  `Meta/Linters/check_libweb_raw_script_values.py` fails when any other file
  does, when a file on the list no longer keeps a raw value or settles a promise
  raw, and when a file outside `world.rs` uses the conversions of
  `world_value.rs` or brands a raw value. It also rejects a type alias of a raw value type in a file that is not
  on the list. It reads text only, so it does not see a raw value that a struct
  keeps through an alias declared in a file on the list or in another crate.

To convert an interface: remove it and its dictionaries from the first list, and
its files from the second. Then let the compiler list the members whose
signatures must take a `BrandedCallContext<'w>` and `Value<'w>` or
`Promise<'w>`, and the fields that must become `StoredValue` or `StoredPromise`.
Code outside the converted files keeps passing raw values: `.into()` stores one,
and `.raw()` reads one back where the implementation serializes a value. Files
off the second list settle and react to promises only through `StoredPromise`:
the lint rejects the raw promise functions there.

Some member shapes need support in the generator first. The generator then
stops before any Rust error, with a message that names the member and its type
and ends in `which the Rust bindings do not brand yet`.

`load()` may run script, as a structured clone runs getters. Hold no borrow of
a cell across it. Keep a stored value of its own in a `Cell`, whose `get()`
copies it out; where it shares a `GcRefCell` with other state, copy it out and
end the borrow before the load. The lint rejects a `GcRefCell<StoredValue>`, a
load after a borrow in the same statement, and a load while a guard that a
`let` binds is alive. It reads text only, so it misses a borrow that the
scrutinee of a `match` or an `if let` holds across a load in an arm, and a
guard of a `let` whose initializer does not end in the borrow call, such as
`Some(cell.borrow())`.

### How to read these errors

The brand shows up in compiler errors as a lifetime, usually `'w`. Three errors
mean that a value would cross from one call to another:

- `expected Value<'_>, found StoredValue` (E0308): a member returns a stored
  value without `load(cx)`.
- `lifetime may not live long enough ... returning this value requires that 'w
  must outlive 'static`, with a note that `world::Value<'w>` is invariant: a
  member returns a value that it did not get or load in this call.
- `borrowed data escapes outside of method ... cx escapes the method body here`
  (E0521): code keeps a value of the call in a place that outlives it. The error
  names `cx` because the value carries the brand of `cx`, not because `cx`
  itself is kept.

In each case, keep the value as a `StoredValue` or a `StoredPromise`, and
`load()` it with the context of the call that returns it.

## Window and Location cross-origin descriptors

A Location keeps one cross-origin property descriptor map for all of its
wrappers, as the host data slot of each wrapper holds the Location itself. A
Window wrapper keeps a map of its own in a companion cell in its host data slot.
Both are created on the first cross-origin property access and reached through
`cross_origin_property_descriptor_map()` in the Rust bindings. Cached descriptor
values and accessors are traced through the holder of the map, but they are not
roots, so a wrapper/realm cycle can still be collected when nothing outside the
cycle reaches it. This removes the need for world serials or detach-time pruning
of the maps.

The key of a cached descriptor holds the current realm where the specification
has the current settings object, which the realms of all worlds share. A
descriptor cached for one world cannot alias another world's descriptor because
the worlds have different realms. The map holds the realm weakly, and its
functions live only while something else keeps the realm alive.

## Accepted risks

- Adopted nodes may keep using a wrapper from their original main-world realm
  when that wrapper was already preserved. This is accepted because clearing the
  edge would make wrapper identity depend on navigation/bfcache timing.
- Preservation can over-retain wrappers after state returns to default, such as
  after deleting an expando. This is accepted because append-only preservation is
  simple, deterministic, and avoids a fragile "all wrapper state is default"
  detector.
- A non-`Node` implementation without a relevant-global override falls back to
  the caller's preferred realm. If its unpreserved wrapper dies, a replacement
  wrapper may therefore be allocated in a different realm in the same world.
  Wrapper-world identity remains unchanged; implementations with an override
  derive stable placement from their owning global implementation. The same
  holds in a world other than the main one.
- A `WindowProxy` of a world other than the main one whose `[[Window]]` moved
  to another process stays in the realm of the Window it followed last, which it
  keeps alive while script of the world holds the proxy. The main world has the
  empty realm for this; another world has no realm that holds nothing.
- The clones of stored values and the mirrors of stored promises that script of
  another world reads are per realm, not per world. A getter reads them in the
  realm of its receiver, which is the same for one object in one world.
- Cross-origin descriptor cache keys use raw environment-settings-object
  addresses. This is accepted because the key is only used inside a descriptor
  map owned by one live wrapper, and entries are not reused after the wrapper
  dies. The raw addresses are identity tokens for same-lifetime cache lookup,
  not owning references.

## Future implementation representation

The binding layer must not assume implementation objects are permanently
GC-allocated. The expected long-term state is heterogeneous: some implementations
may remain GC cells, some may become C++ refcounted objects, and some may become
Rust-backed handles.

Keep new wrapper work behind the narrow binding surface:

- `wrap()`;
- `impl_from<T>()` / `wrappable_impl()`;
- `preserve_wrapper()`;
- the wrapper caches of the worlds;
- the generated root wrapper's implementation member.

Do not add ad-hoc implementation-pointer plumbing or new GC-specific liveness
side channels outside that surface. When non-GC implementation objects arrive,
the migration points are the generated implementation handle, weak
implementation-to-wrapper caches, and preserved-wrapper roots.

## Testing wrapper and GC behavior (mandatory rules)

These rules exist because early wrapper work produced ~10 regression tests
that could not fail and two whose checked-in expectations encoded the bug they
were meant to catch. They are hard requirements for any test touching wrapper
identity, preservation, realms, or GC:

1. **Drop and re-acquire.** A wrapper held in a live local across
   `internals.gc()` can never be collected, so the test asserts nothing.
   Create/mutate inside an IIFE (or null the variable), `gc()`, then
   re-acquire through the implementation (`getElementById`, collection
   access) and assert on the re-acquired object. Prefer
   `withCollectedWrapper()` from `Tests/LibWeb/Text/input/include.js`.
   Holding a ref is only correct when the test's point is that a held ref
   pins identity — say so in a comment.
2. **`Function` takes (params..., body).** `Function("x => f(x)")` makes the
   string the function *body* of a zero-argument function. For cross-realm
   calls use `frame.contentWindow.Function("arg", "return arg.item(0)")` and
   verify the result is not `undefined`.
3. **Read every expectation file before committing it.** If the expected
   output contains `false`, `undefined`, or an unchanged "before" value,
   either the test records a failure or it is an intentional negative
   assertion — if the latter, say so in the test.
4. **Prove the test can fail.** For every regression test guarding a fix,
   revert the fix locally, watch the test fail, restore, and record the
   failure text in the change description. A test that passes both with and
   without the fix is a coverage pin — label it as such.
5. **Never mark work done with an unmet acceptance criterion** — record an
   explicit deviation instead. When several test failures share a signature,
   diagnose the shared cause before writing per-site fixes; a green gate is a
   necessary condition, never the goal.
