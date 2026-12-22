# LibWeb binding realm policy

Generated bindings make one explicit realm decision per IDL member.

- Instance operations and attributes default to the validated receiver realm
  (the realm of the context of the call). This realm is used for JavaScript
  return-value wrapping and promise creation for promise-typed members.
  Exceptions, and the promises a promise-typed member rejects with them, are
  created in the caller/current realm, as WebIDL specifies.
- Generated pair-iterable, async-iterable, maplike, and setlike helpers use the
  receiver realm for iterator/container creation and wrapped values.
- Static operations, constructors, and namespace members use the caller/current
  realm because there is no receiver.
- A `[Default]` `toJSON()` creates its result object in the caller/current
  realm, as WebIDL specifies. Attribute values are still converted in the
  receiver realm.
- `[NeedsCallerRealm]` is the single opt-out for an instance member whose
  Web-facing result or implementation algorithm is specified to use the
  caller/current realm. Getter/setter-specific caller-realm annotations are not
  used; an attribute-level `[NeedsCallerRealm]` applies to the generated
  accessor(s).

New generated member code should use the `[NeedsCallerRealm]` checks in the Rust
emitters instead of spelling ad-hoc realm policy in individual emitters.

Current `[NeedsCallerRealm]` opt-outs, each with the reason that the member
uses the caller/current realm:

- WebAssembly JS API objects and namespace functions: JS-API algorithms create
  ArrayBuffers, typed arrays, and promises in the current realm.
- `postMessage()` on `Window`, `Worker`, `DedicatedWorkerGlobalScope`, and
  `MessagePort`: the realm is used only for the exceptions that serialization
  throws, which WebIDL creates in the current realm.
- `Location` members: the receiver can be a cross-origin `Location`, which has
  no receiver realm that the caller may use.
- `getState()` on `NavigationHistoryEntry` and `NavigationDestination`:
  StructuredDeserialize without a target realm deserializes into the current
  realm.
- Return values that WebIDL converts in the current realm: the key values of
  `IDBCursor`, `IDBRecord`, and `IDBKeyRange`, the `keyPath` of `IDBIndex` and
  `IDBObjectStore`, and the `NavigationResult` of the `Navigation` methods.
- `ReadableStreamBYOBRequest.respondWithNewView()`: transferring the view's
  buffer creates the new ArrayBuffer in the current realm.
- `CustomElementRegistry.define()`: it consumes the caller's constructor and
  callbacks.
- `SourceBuffer.buffered`: an explicit WPT carve-out.

Static operations always use the caller/current realm, so the attribute does
not change the realm of the static operations that still have it.

For `WindowProxy` receivers, the receiver realm is the proxy's own realm:
main-world proxies follow their `[[Window]]` realm, while non-main-world
proxies stay in their own realm.

## Wrapper world boundary

Script of one wrapper world must never receive an object of another world.
The native functions that the generator emits go through `web_native!()`
(`Libraries/LibWeb/Bindings/Rust/src/bindings/world_boundary.rs`), which
checks that what a function returns or throws is of the wrapper world of the
realm of the function, and stops the process if it is not. The same check runs
on the results of interface objects and legacy factory functions, on the
indexed and named properties of legacy platform objects, on the child
navigables that WindowProxy objects expose, on the this value and the
arguments of callbacks, and on the values that promises are resolved or
rejected with.

`[ReturnsValuesOfOtherWorlds]` is the single opt-out, for an operation that
hands script values of other worlds on purpose: its native function is a
`raw_native!()` without the check. Its Rust implementation returns the value
as a `world::ValueOfOtherWorlds`, which is no branded result: no other member
can return it, and the generator accepts the attribute only on an operation
that returns `any`. The lint of `Meta/Linters/check_libweb_raw_script_values.py`
allows only `internals/internals.rs` to name the type. Current members:

- `Internals.evaluateInWorld()`: the test hook returns the completion value of
  a script that runs in another world, and throws what that script throws.

`[NotSharedAcrossWorlds]` marks an interface whose objects script of another
world never gets a wrapper of: it gets a structured clone of the object, or
null if the object cannot be cloned, as for any object that is not a platform
object. The interfaces of WebAssembly are such, as their objects hold the
functions and the values of the world that made them: a `WebAssembly.Module`
and a shared `WebAssembly.Memory` reach another world as clones, and the other
objects as null. `Internals.evaluateInWorld()` hands such an object over in
the same way.
