# LibWeb binding realm policy

Generated bindings make one explicit realm decision per IDL member.

- Instance operations and attributes default to the validated receiver realm
  (`this_object_realm`). This realm is used for implementation calls,
  JavaScript return-value wrapping, and promise creation for promise-typed
  members. Exceptions, and the promises a promise-typed member rejects with
  them, are created in the caller/current realm, as WebIDL specifies.
- Generated pair-iterable, async-iterable, maplike, and setlike helpers use the
  receiver realm for iterator/container creation and wrapped values.
- Static operations, constructors, and namespace members use the caller/current
  realm because there is no receiver.
- A `[Default]` `toJSON()` creates its result object in the caller/current
  realm, as WebIDL specifies. Attribute values are still converted in the
  receiver realm.
- `[RealmFreeConstructor]` marks an `[ImplementedInBindings]` constructor whose
  custom binding helper does not need the current realm. The generated
  constructor still uses the caller/current realm for WebIDL conversions,
  exception wrapping, wrapper allocation, and prototype selection; only the
  implementation helper call omits the realm argument.
- `[NeedsCallerRealm]` is the single opt-out for an instance member whose
  Web-facing result or implementation algorithm is specified to use the
  caller/current realm. Getter/setter-specific caller-realm annotations are not
  used; an attribute-level `[NeedsCallerRealm]` applies to the generated
  accessor(s).

The shared generator entry point is
`Meta/Generators/libweb_bindings/realms.py::member_realm_expr()`. New generated
member code should use that helper instead of spelling ad-hoc realm policy in
individual emitters.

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

For `WindowProxy` receivers, `this_object_realm` is the proxy's own realm:
main-world proxies follow their `[[Window]]` realm, while non-main-world
proxies stay in their own realm.
