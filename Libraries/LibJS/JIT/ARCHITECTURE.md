# The LibJS optimizing JIT

This document describes how the optimizing JIT works. It is a living document: every change to the
compiler's structure updates it, and the code reads like it. Where it and the code disagree, one of
them has a bug.

The compiler is the `libjs_jit` crate (`Libraries/LibJS/JIT/Rust`). Its runtime side, which takes
snapshots, installs code, enters it and translates its state back into interpreter frames, is in
`Libraries/LibJS/Rust/src/jit`.

## 1. Overview

LibJS has two tiers: the bytecode interpreter, whose instructions keep per-site caches and
feedback, and this optimizing JIT. An executable that uses up its tier-up budget (calls and loop
iterations) is snapshotted and compiled on one of the compile threads. The interpreter keeps running
it meanwhile; the main thread installs the code when the job finishes. Loops that run long enough
enter compiled code at their back edges (on-stack replacement), generators and async functions
enter it where they resume (section 4.1), and exception handlers after their `Catch` (section 4.2). A call from compiled code into a function the interpreter
runs counts as several invocations of it (`callee-boost`): code hot enough to be compiled calls it,
so it is likely to be hot as well, and there is no baseline tier to run it in meanwhile.

There is no baseline tier. The interpreter's caches are the baseline: the JIT translates what they
saw into speculation, and leaves to the interpreter wherever a speculation fails.

## 2. Phases

| Phase | Where | What it does |
|---|---|---|
| Snapshot | `jit/snapshot.rs`, `snapshot.rs` | Captures the executable, its inlining candidates, their caches and feedback, and frame layouts as plain data. The compiler never sees the heap. |
| Graph building | `builder/` | One forward walk over the bytecode in reverse post order builds SSA IR, translating caches and feedback into checks and typed nodes, inlining calls, and attaching frame states. It folds only locally, like a check of a value it knows or the unboxing of a box it just made. |
| Passes | `passes/` | Simplify the graph, one transformation per pass (section 6). The verifier checks the graph after building and after every pass. |
| Register allocation | `regalloc/` | One forward walk over the blocks in linear order, driven by the constraints each node declares. Its own verifier simulates every location. |
| Code generation | `codegen/` | Lowers each node onto a `PortableMacroAssembler`, emits sites (section 4) and the stubs that reach the runtime. |
| Install | `jit/tier_up.rs`, `jit/code.rs`, `jit/dependencies.rs` | Installs the code if every dependency still holds (section 5). |
| Run | `jit/entry_exit.rs`, `jit/translate.rs`, `jit/calls.rs` | Enters the code; leaves it at exits, leaves and calls through the translator. |

## 3. The IR

A `Graph` is a list of blocks in linear order. Every block has phis, a body of nodes and exactly one
control node. Nodes live in one arena and are named by `NodeId`. Constants belong to no block and
are rematerialized at every use. Every value has a representation (`Repr`): tagged, int32, float64,
bool or pointer. The register of an int32 has zeros above its low 32 bits, so it is an index as it
is: lowerings whose code leaves something else there extend their output (see
`lowering_info::zero_extends_int32_output()`), and `verify-ir` checks every one at run time. Cold
blocks hold code that rarely runs (slow paths of checks); they come last in the final block order.

Blocks without predecessors are entries: block 0, the on-stack replacement entries, the resume
entries of generators (section 4.1) and the catch entries of exception handlers (section 4.2). Every
block is reachable from one.

The compiled function's slots are SSA values. The builder tracks, per slot (the reserved registers
included), which value holds it and whether frame memory holds that value too. Values come from
frame memory (`LoadSlot`) where the code starts using it: every slot live at an entry, and the slots
a node that writes the frame wrote, right after it. Merges and loop headers never write frame
memory: a slot the paths disagree on (or a loop assigns) gets a phi, except that a slot every path
loaded, and memory still holds, is loaded again at the merge (loop invariant code motion takes such
loads out of loops, those of `Graph::unwritten_slots` even out of loops that call). The arguments and the `this` value register that no instruction writes keep
the values the function started with (`Graph::unwritten_slots`), and nothing stores to them, so the
values loaded from them need no spill slots (section 7). Frame memory is written
only where something reads it: before calls that read the frame and before `Suspend` (`StoreSlot`),
where the compiled function assigns an argument that its legacy `arguments` shows (which any code it
calls can read), and by exits and leaves through the translator.

### 3.1 Effects

`Op::info()` (`ir/info.rs`) decides, for every op in one exhaustive match, its effects
(`NodeProperties`), its exit kind, the input it refines (section 3.2), whether it ends a block, and
the inputs it takes (`Inputs`: how many, of which representations), which the verifier checks every
node against. Every pass decides what it may do with a node from its effects alone:

- **Exits.** `Op::can_eager_exit()`, whether the op has an exit kind (`Op::exit_kind()`): may exit
  before its side effects, resuming at the current bytecode (needs the eager frame state).
  `can_lazy_exit`: may need to exit after it returns, resuming after the current bytecode.
- **Call.** `is_call`: calls out of compiled code and clobbers every caller-saved register. That
  is no effect: a call without any of the other effects only computes its value, and passes treat
  it like any other node that does.
- **Memory.** `reads` and `writes`: sets of abstract locations (`ir::Locations`): `FRAME`,
  `NAMED_SLOTS` (property values), `SHAPES` (shapes and prototypes), `ELEMENTS` (element values),
  `BUFFER_BYTES` (what typed arrays and DataViews access),
  `ELEMENT_COUNTS` (element storage kind, length and capacity), `TYPED_ARRAY_STORAGE` (typed array
  lengths and cached storage offsets, and the lengths and offsets of views and buffers), `GLOBAL_BINDINGS` and `BINDINGS` (the bindings of
  declarative environments), `ITERATORS` (the state of iterators), `COLLECTIONS` (the
  entries of Map, Set, WeakMap and WeakSet objects), `RUNTIME_FIELDS` (proxy targets and handlers,
  fields of wrapped host objects and their cached wrappers), `HOST_TIME` (the system clock, which `Date.now()` reads and counts
  as writing, so that every call reads the time anew, and which the spin loop hint of
  `Atomics.pause()` writes, so that nothing removes it), `DATES` (the time values of Date
  objects and the system time zone; only native functions and the helper of `setTime` change them, and another thread changes
  the time zone without an order to the script's steps), and `INTERRUPT`, which only `CheckInterrupt`
  writes, so that loop invariant code motion leaves it in its loop and nothing else cares. Passes ask
  one question: whether one node's writes intersect another's reads. `runs_code`: may run other
  code, which may write anything, or invalidate the compiled code. The op table below names the
  locations coarsely (Named for slots and shapes, Elements for values and counts, Any for all);
  `Op::info()` has the exact sets.
- **Allocation.** `allocates`: may allocate, so may run the garbage collector.

Global value numbering shares nodes without effects that read no memory; check elimination reuses
loads.

The interpreter boxes integral doubles as int32 values, so arithmetic feedback says int32 also where
floating point data was integral so far. Additions, subtractions, multiplications, comparisons,
negations and updates of values that the graph knows to come from float typed arrays or DataViews
therefore compute with doubles, unless their feedback also saw operands that are not numbers.

Equality feedback records comparisons of two objects separately from other non-numeric operands.
Loose equality that only saw pairs of objects checks both operands with `CheckObject` and compares
their identities with `TaggedEquals`. A non-object operand exits before any coercion. Strict
equality with the same feedback needs only one object. The builder prefers checking the earlier
definition so a search loop can check its key once on entry.

`GetLength` records whether its receivers have an array's magical length property in a keyed
feedback slot. A site that only saw arrays uses `CheckArray`, `LoadElementsLength` and
`CheckNonNegativeInt32`, exiting for other receivers or unsigned lengths above `i32::MAX`.
Removing the fallback call lets pure scans hoist the length and other invariant loads.
Loop-entry frame states include inlined callees and their caller chains, so hoisted checks
can resume inside the callee. Speculation gates identify the executable as well as its pc.

### 3.2 Refinements

A node that relies on a check takes the check's value as its input, never the checked value
itself. Checks that exit (`CheckString`, `CheckObject`, `CheckObjectOrNull`, `CheckShape`, `CheckValue`, `CheckClosure`,
`CheckAccessorFunction`, `CheckElements`, `CheckTypedArray`, `CheckArray`, `CheckDate`,
`CheckNonNegativeInt32`, `CheckIdentityComparable`, `CheckAppendableArray`, `CheckBounds`,
`CheckTypedArrayStorage`, `CheckNotHole`, `CheckInitialized`) have their input 0 as their value,
refined: known to pass. `CheckInt32` refines and unboxes at once. A branch refines on its edges
with `Refine`, the textbook pi node: it takes the branch's inputs and returns input 0, at the
head of the block that only that edge reaches. So every check is a data dependency of what relies
on it: passes move or share a load exactly when they can move or share its check, without control
dependencies and without pinning loads by making them read everything.

The address of a refined value is refined with it: `CellAddress` takes the refinement as its input,
also of a constant, whose address is known.

Some checks have no value: `AssumeValid`, `AssumeLegacyArgumentsUnread` and
`CheckPrototypeChainValid`. Nothing that relies on them takes them as an input, so loop invariant
code motion moves no load above one that stays in its loop, other than of slots that nothing in the
loop writes, which rely on no check.

Passes see through refinements where that is sound: check elimination keeps its facts about the
unrefined value, and remembers which node established each (`Facts::anchor()`). The uses of a check
it removes take a value that depends on that node, and on everything that the check's input depended
on. Where there is no such value, as after a merge of paths that established the same fact with
different checks, the check stays. `AddNamed` establishes a shape but has no value, so its object
stands for it: what it writes keeps the loads that rely on the shape behind it.
Global value numbering does not look through them, since a node shared with another of a weaker
refinement would lose its dependency. After the last optimization pass, `edit::remove_refinements()`
replaces each use of a refined value with the value itself. It removes `Refine` nodes, drops the
results of checks and folds the addresses of embedded cells into constants. A final round of value
numbering merges the nodes that differed only in their refinements. Register allocation
and code generation never see a refinement.

### 3.3 Op reference

How each op exits, what it reads and writes, whether it calls out or allocates, and which inputs
it takes are decided in one exhaustive match, `Op::info()` in `ir/info.rs`, which the passes and
the verifier read. Global value numbering shares the ops that read, write and allocate nothing and
cannot exit lazily (`gvn::is_numbered()`). This table says what each op does; a test checks that it
names every op.

| Op | Semantics |
|---|---|
| **Values** | |
| Constant | A NaN-boxed constant. |
| Phi | One input per predecessor, in predecessor order. |
| LoadSlot | Reads a frame slot: at an entry, right after a node that writes it, or at a merge of loads of it. |
| StoreSlot | Writes input 0 to a frame slot: a written constant, an argument the legacy `arguments` shows, or a slot the next call reading the frame or `Suspend` reads. The verifier enforces this. |
| BoxInt32, BoxBool | The tagged value of an unboxed input. |
| CheckInt32 | Input 0 as an int32; exits unless it is one. |
| CheckFloat64Int32 | The float64 input 0 as an int32; exits unless it is one (-0 is none). What an int32 check of a boxed double becomes once checks of doubles no longer go. |
| CheckNumber | Input 0 as a float64; exits unless it is a number. |
| EmptyToUndefined | Input 0 with the empty value replaced by `undefined`. |
| CellAddress | The cell pointer of a tagged value, shared by the nodes accessing the object. |
| UnboxInt32, UnboxDouble | The int32 or float64 of a tagged value that a branch established is an int32 or a double. |
| BoxFloat64 | The tagged number of a float64 (an int32 where it is one, NaN canonicalized). |
| StringAddress | The cell pointer of a string. |
| **Arithmetic and tests** | |
| Int32Binary | Int32 arithmetic; exits where the result is no int32 (overflow, -0, a zero divisor). |
| Uint32ToFloat64 | The float64 of the bits of an int32 as an unsigned integer, like those of `>>>`. |
| Int32Compare | Int32 comparison as a bool. |
| Int32WrappingBinary | The low 32 bits of int32 `+`, `-`, `*` (`Math.imul`) and `>>>`; never exits. The builder uses this for unsigned shifts that clear the sign bit. The truncation pass also uses it where only the low 32 bits of a result matter. |
| BoolToInt32 | The int32 0 or 1 of a bool, like ToInt32 of a boolean. |
| TaggedEquals | Bit equality of tagged values, for values where that is strict equality. |
| SameValue | SameValue of tagged values as a bool. Identical bits suffice even for NaN. |
| Int32Abs, Int32CountLeadingZeros, Int32ToFloat64, Float64Unary | Int32 absolute value, leading zero bits (`Math.clz32`), conversion to float64, negation and `Math` operations on float64. |
| Int32Min, Int32Max, Float64Min, Float64Max | `Math.min` and `Math.max` of two int32 values, and of two float64 values (NaN if either is NaN, -0 below +0), without branches where the target can. |
| Uint32Min | The smaller of two int32 values as unsigned numbers: the bound of packed and holey element indices, below both their counts. |
| Float64Binary, Float64Compare, Float64ToInt32, Float64ToUint8Clamped | Float64 arithmetic, comparison as a bool (false for NaN but in inequalities), ToInt32, and ToUint8Clamp. |
| IsCallable | Whether input 0 is a function object. |
| Typeof, TypeofIs | `typeof` of input 0, or whether it is one kind. |
| StrictlyEquals | Strict equality or inequality of tagged values, through the runtime, preserving every register. |
| CallFloat64Function | `Math.exp`, `expm1`, `log`, `log1p`, `log2`, `log10`, `pow`, `cbrt`, the trigonometric and hyperbolic functions and their inverses (`atan2` included), and `hypot` of two to four float64 values, through the runtime's function of doubles for each, which only computes. `Math.random()` is one too: it takes the callee's realm, and reads and writes the random generator of that realm, so two of them never merge. So is `Date.now()`, which takes nothing and reads and writes the clock, so that two of them never merge and none leaves its loop. So are the getters of `Date.prototype` (but `getTime`) of the time value of a Date object, with the function the builtin computes its result with; the local ones (all but the UTC ones) read the system time zone, as part of the dates. So is the TimeClip of the number of `new Date(number)`, which only computes. |
| PrimitiveToString, ToObject | ToString of a primitive, and ToObject of a primitive (but undefined and null) as a builtin of the running realm makes it (else the empty value), through the runtime. |
| CallIntrinsic | A builtin of a `this` value and arguments of the kinds its `HelperCall` lists (like a string and an int32 position for `String.prototype.indexOf`, or the `this` value alone for the getter of `Map.prototype.size`), through its runtime helper, without a native frame, also where `Function.prototype.call` forwards to the builtin, with its first argument as the `this` value; the helper runs in the realm of the calling code. `new T(length)` and `new T()` of a typed array constructor `T` the site saw call the helper of `NewTypedArray` with `T` as the `this` value, which constructs what the construct of `T` makes, in the realm of `T`; `new ArrayBuffer(length)` and `new SharedArrayBuffer(length)` call the helpers of `NewArrayBuffer` and `NewSharedArrayBuffer` likewise. Getters with helpers are called this way from gets by name and from keyed gets whose key check passes (like `array[Symbol.toStringTag]`). The accessors of `DataView.prototype` of Float16 and BigInt values (like `DataViewPrototypeGetBigInt64`) take the view, a byte index, the value for setters and a byte order flag, as the inline accessors do. `IteratorStep` and `IteratorNextUnpack` call the step of Map, Set and String iterators (like `MapIteratorStep`) where the next method is the builtin one of the realm and the site saw iterators of that kind, as the runtime takes those steps without calling the method. `GetIterator` of a string, where the site saw String iterators, makes the String iterator that `%String.prototype%[@@iterator]` makes (`GetStringIterator`) while the realm knows that it and the next method of String iterators are its builtins; the code depends on the watchpoint set of that knowledge. `GetIterator` of a Map or Set, an iterator of one, or an array iterator, where the site saw iterators of that kind, gets the iterator the runtime gets for it without calling a method (`GetMapIterator`, `GetSetIterator`, `GetArrayIterator`): a new one of a collection, an iterator itself, while the realm knows that the methods involved are its builtins, on which the code depends likewise. Array iterators are only got there where the site got iterators that were the iterable itself. The helpers of `Promise.prototype.then`, `catch` and `finally` and of `Promise.resolve` take promises with the premade shape of promises of the realm of the code while the realm knows, without watching anything, that `%Promise.prototype%.constructor`, `%Promise%[@@species]` and `%Promise.prototype%.then` are its builtins (`promise_species`, `promise_then`), so the steps of the builtin run no code; they decline for other promises and for a rejected promise that nothing handled, whose handling `HostPromiseRejectionTracker` reports from the running execution context, and in inlined callees of another script, whose frames the host hooks of the reaction jobs would not see. Arguments a helper takes as optional are the empty value where the call passes none. A last `HelperOperand::Values` takes the rest of the arguments, however many (like the arguments to bind of `Function.prototype.bind`), which are passed on the native stack, where GC can see them, as a pointer and a count. Helpers that return any value return the empty value where they decline, having done nothing observable. Helpers that write shapes (like `Object.create`, whose first object with a prototype makes the shape of the prototype a prototype shape) move objects off their shapes, which may invalidate the code, so they count as running code. Lookups (`HelperResult::Lookup`, like `Set.prototype.has`) make no cells, write nothing, and exit where their helper declines instead of calling the builtin, so they can leave loops that write nothing they read. `Map.prototype.get` and `has` are the same lookup (`MapLookup`, and `WeakMapLookup` for WeakMap), which gives the value of the entry, or the empty value where there is none (`HelperResult::Entry`), so code that calls both looks the key up once. |
| CallArraySplice | `Array.prototype.splice` of a plain packed array with int32 start and delete count and up to three inserted values, through the runtime without a native frame. The inserted values are passed on the native stack, where GC can see them. The helper checks the receiver, prototype chain and default species before allocating the removed-elements array and moving the suffix in bulk; it returns the empty value without observable effects for other cases, which take the call's slow path. |
| ArrayCreate | `new Array(length)` as the running realm's `Array` constructor makes it, through the runtime. |
| **Checks** | |
| CheckString | Exit unless input 0 is a primitive string. The value is input 0, refined (section 3.2). |
| CheckObject, CheckObjectOrNull, CheckValue, CheckClosure, CheckIdentityComparable | Exit unless input 0 is an object, an object or null, a given value, a closure of a given function, or identity comparable. The value is input 0, refined (section 3.2). |
| CheckShape | Exits unless the object has one of the shapes. The value is the object, refined. |
| CheckPrototypeChainValid | Exits unless a prototype chain validity cell is still valid. |
| CheckAccessorFunction | Exits unless an accessor property holds a given getter or setter. The value is the object, refined. |
| CheckElements | Exits unless the object has elements of a kind. The value is the object, refined. |
| CheckTypedArray | Exits unless the object is a typed array, of any kind. The value is the object, refined. |
| CheckArray | Exits unless the object has an array's magical length property, independent of its elements storage kind. The value is the object, refined. |
| CheckDate | Exits unless input 0 is a Date object, of any realm. The value is input 0, refined. |
| CheckNonNegativeInt32 | Exits unless the int32 input is nonnegative, guarding unsigned lengths above i32::MAX before boxing. The value is the input, refined. |
| CheckTypedArrayLength | Exits unless the cached length is a positive int32. A zero can mean that the length has to be computed. |
| CheckUint32IsInt32 | Exits unless the int32 input, the bits of a uint32, is an int32 too: what a `CheckFloat64Int32` of the double of the uint32 checks. The value is the input, refined. |
| CheckPropertyAbsenceCacheable | Exits unless the object has no other properties than those of its shape, for the names a `GetMissingProperty` cache entry can be for, like the interpreter checks before it relies on such an entry. The value is the object, refined. |
| CheckNoAlias | Exits if two tagged values have the same bits. Loop invariant code motion uses it to keep a store from changing a hoisted load. |
| Refine | Input 0, refined by the edge of a branch on the same condition and inputs: at the head of the block only that edge reaches (section 3.2). Never moved; gone before register allocation. |
| CheckBounds | Exits unless the index (input 0) is below the count (input 1), unsigned. The value is the index, refined. |
| CheckLoopLimit | Exits if the limit of a loop (input 0) is above the count (input 1), unsigned. |
| CheckSliceLimit | Like `CheckLoopLimit`, with a separate exit kind so a failed slice guard leaves the loop counter guards enabled. |
| CheckTypedArrayBounds | Like `CheckBounds`, comparing input 0 with the `LoadTypedArrayLength` of the view at input 1. |
| CheckBothBounds | Like `CheckBounds`, with two counts (inputs 1 and 2), which the index must both be below. |
| CheckTypedArrayStorage | Exits unless the storage offset of a typed array (input 0) is valid. Typed arrays whose length the snapshot knows to be fixed use it as a constant past this check, so accesses with a constant index rely on it alone. The value is the offset, refined. |
| CheckNotHole | Exits at holes (the empty value). The value is input 0, refined. |
| CheckInitialized | Exits unless the binding or local variable (input 0) is initialized (not the empty value). The value is input 0, refined. |
| AssumeValid | Exits if the code was invalidated; a patchable no-op (section 5). |
| CheckInterrupt | Exits if another thread interrupted the VM (section 9, "Interrupts"). At every loop back edge; never moved. |
| AssumeLegacyArgumentsUnread | After an instruction whose calls may run code reading the legacy `arguments` of inlined frames; escape analysis makes it an `AssumeValid` or removes it (section 4, "Legacy arguments"). |
| **Object memory** | |
| LoadNamed | A named property at an offset; exits for accessors, unless the shape check of its object input ensures that it `holds_data` (the own property is writable in the checked shape, and accessor properties never are). Loads from prototypes always check: no check guards their constant object as an input, so they could move above their guards. |
| StoreNamed | Stores an existing named property; exits for accessors, unless it `holds_data` like a `LoadNamed`. |
| AddNamed | Adds a property to a fresh object and gives it the new shape. A call to `Object.defineProperty` or `Reflect.defineProperty` with a constant name and a literal data descriptor can use this for an addition or `StoreNamed` for a write that preserves existing attributes. The snapshot supplies the transition or slot and the watchpoint guarding the absence of inherited descriptor fields. |
| LoadAccessorFunction | The getter or setter of an accessor property. |
| LoadDirectGetter | Reads a field after checking the getter and receiver class. Exits where the getter needs to run. After an exit at the access, `CallNativeAccessor` tries the same load with a native call as its fallback. |
| LoadProxyHandler | The handler of a proxy as an object value. Exits if the proxy is revoked, which any code may do to it. |
| LoadProxyTarget | The target of a proxy as an object value. Exits if the proxy is revoked. |
| LoadDefaultPropertyCount | Read the property count from a shape, exiting unless it has only default string properties. |
| GetPrototypeOf | The prototype of input 0 or its primitive wrapper, or empty for an unsupported value or an exotic `[[GetPrototypeOf]]`. |
| HasInPrototypeChain | Whether input 1 is on input 0's prototype chain (the loop of OrdinaryHasInstance and of `Object.prototype.isPrototypeOf`). |
| LoadElementAt, StoreElementAt | An element of a known elements kind at an index in bounds, without checks; holes load as the empty value. Typed arrays load int32 or float64 and store int32 (integer kinds) or float64; their accesses take the `TypedArrayDataAddress` of the typed array in place of the object, and address their element at it plus the zero-extended index, scaled. They also take the address of the typed array as their last input, which no code reads: it keeps the typed array alive up to the access (see 3.5). |
| LoadElementOrEmpty | An ordinary element, or the empty value for a hole or an index outside the storage capacity. A shared buffer can retain elements beyond the length, so it needs a separate length check. |
| LoadElementChecked | An ordinary element load that exits if the index is outside the logical length or storage capacity. |
| LoadDataViewValue | A value of a known type in the bytes of a DataView, from a byte index in bounds back to its first byte, without checks, in the byte order of a flag input (big-endian where it is zero): its bytes are swapped where the order is not that of the target, behind a branch where the flag is not constant. Integers load as the int32 of their bits, floats as float64. It takes the `TypedArrayDataAddress` and the address of the DataView, like typed array element accesses. |
| StoreDataViewValue | Stores an int32 (the bits of integers) or a float64 as a value of a known type in the bytes of a DataView, like `LoadDataViewValue` loads one. |
| AtomicsAccess | An atomic load, store, read-modify-write (add, sub, and, or, xor, exchange) or compare-exchange of the element of a known integer type of a typed array at an index in bounds, without checks, sequentially consistent with the other atomic accesses of every thread: what the functions of `Atomics` of those names do. Operands are int32 values of which the low bytes count; the value is the old element as an int32 (the bits of a Uint32, the others extended by their sign or zero). It takes the `TypedArrayDataAddress` of a `LoadAtomicTypedArrayDataOffset` and the address of the typed array, like typed array element accesses. Even loads write elements: another thread may have written any of them by the time a load synchronizes with it, so no load is reused or moved across it, and it stays in its loop. |
| SpinLoopHint | The hint of `Atomics.pause()` that the code spins waiting for another thread (`pause` on x86-64, `isb` on AArch64). |
| LoadDateValue | The time value of a Date object (NaN for an invalid date), at the address of what a `CheckDate` or a branch on `BranchCondition::Date` checked. |
| LoadTypedArrayLength | The length of a typed array, or 0 while its data is not cached (detached or resizable buffers). A DataView has its byte length, byte offset and cached data offset at the offsets of those of a typed array, so this and the two ops below are also its byte length, its data offset and the address of its bytes. |
| LoadTypedArrayDataOffset | The offset of the cached data of a typed array in the primitive storage cage, invalid while its data is not cached. Calls that may detach or resize a buffer invalidate it. Growing an ordinary array preserves it. |
| LoadAtomicTypedArrayLength, LoadAtomicTypedArrayDataOffset | Like the two ops above, and also for the views of a fixed-length SharedArrayBuffer, whose data is in a store that agents share and that never moves. Those views cache no data offset, so that the plain element accesses of the interpreter and of compiled code take their slow paths; the buffer keeps the offset of its store for the atomic accesses alone, to which the view's byte offset is added. |
| LoadTypedArrayKind | The kind of a typed array (its element type), which never changes. |
| TypedArrayDataAddress | The address of the elements of a typed array: the base of the primitive storage cage, a constant of the process, plus its storage offset (input 0, a `LoadTypedArrayDataOffset` or its `CheckTypedArrayStorage` where a fixed length bounds the index, a constant the code depends on (`TypedArrayStorage`, section 5), or a `LoadAtomicTypedArrayDataOffset`, which the verifier enforces) masked into the cage. Whatever the offset, accesses at a zero-extended 32-bit index scaled by at most 8 from it stay within the cage or the 32 GiB guard region LibGC reserves past it. It keeps no typed array alive: only typed array element accesses, their atomic accesses and DataView accesses may use it, with the view (see 3.5). |
| CheckAppendableArray | Exits unless `push` can append to the array without observable steps. The value is the array, refined. |
| LoadElementsLength, LoadElementsCapacity | The array-like size, and the room of packed or holey storage (which holey elements may have less of than their size). |
| ProbePropertyCache | The cached data property (own or of an unchanged prototype chain), `undefined` for a missing one, or the empty value for a miss. For an accessor whose getter is a native getter the cache saw, reads the field of a direct getter after checking the receiver class, or returns the accessor, whose getter the graph calls. The runtime probes the other entries out of line. |
| ProbeDirectIndexedGetter | A cached object at an integer index of a host object, or the empty value on a miss. |
| ProbeKeyedCache | The data property (own or of an unchanged prototype chain), or `undefined` for a missing one, that the keyed cache or the VM's keyed cache has for the object and key; the empty value if none. For an accessor whose getter is a native getter the cache saw, reads the field of a direct getter, or returns the accessor, whose getter the graph calls. |
| ProbePropertyStore, ProbeKeyedStore, ProbeFieldDefinition | Stores (or adds) the property through such an entry, like `PutById`, `PutByValue` and `DefineField` (of a field whose name differs between evaluations of the class), as a bool telling whether it did. The named one also probes through the runtime, outside inlined callees. |
| ProbeGlobalCache, ProbeGlobalStore | The global variable a global variable cache is for (a data property of the global object of the cached shape, or an initialized binding of the global declarative environment), like `GetGlobal` and `SetGlobal`; the empty value, or false, where the cache does not apply. Inputs: the realm and the executable (and for stores, the value first). |
| ProbeHasProperty | Tests whether a property is own (`hasOwnProperty`, `Object.hasOwn`), own and enumerable (`propertyIsEnumerable`), or present anywhere in the prototype chain (`in`, `Reflect.has`). Probes the elements and the VM's keyed cache inline. The cache keeps the enumerable bit for own properties. Falls back to a runtime lookup and gives the empty value where that would run code. |
| AppendElement | Appends an element below the capacity. |
| PopElement | Takes the last packed element, below the capacity, leaving the empty value in its place. |
| CallArrayPush | Appends an element, growing the elements, preserving every register. Pushes of several values that do not fit call it for each, and so do stores at the length that do not fit. |
| CallStoreIndexedElement | Stores a writable element below the length, detaching shared storage or growing holey storage as needed. For a hole, `BranchCondition::HoleFillableArray` has established that the store runs no code. Preserves every register. |
| **Strings and for-in** | |
| StringLength, LoadStringCodeUnit, LoadStringCodePoint | The length of a string, or a code unit or code point at an index in bounds. Reads return -1 if the storage requires a helper. Code points respect the logical length of a substring. Strings never change. |
| SingleCharacterString | The VM's cached string for a Latin-1 code unit (refined below 256). |
| StringOrder | Code unit order of two strings given their cell pointers. Returns -1, 0 or 1. |
| StringsEqual | Equality or inequality of two strings. May compare their contents out of line through the runtime. |
| StringEqualsValue | StringsEqual for a string and a value, which need not be a string. |
| ConcatenateStrings | The concatenation of two strings, a rope or a cached short string, or the empty value where only the slow path makes it. If it is a `key` (`ConcatenateKeyStrings` in dumps), it is the string that the same two strings made when it became a property key before, where the VM remembers that, which the caches of keyed accesses know. |
| IntegerToString | The VM's cached string of an int32, or the empty value. |
| LoadPropertyIteratorKeyCount, LoadPropertyIteratorKey | The keys of a property iterator cache, at an index refined to be in bounds. The keys never change. |
| OpenArrayIteration | `GetIterator` in fast array mode, through a runtime call that preserves every register: the iterable, if it is an array that iterates with `%Array.prototype.values%` and whose array iterators have the builtin `next`, or the empty value. The iteration then keeps the index of the next element in the iterator operand and the array in the next operand, and makes no iterator. |
| OpenPropertyIteration | The cached keys of an object for for-in, or the empty value on a miss, through a runtime call that preserves every register, like `OpenArrayIteration`. |
| LoadArrayIteratorArray, LoadArrayIteratorIndex | The iterated array (`undefined` once done) and the low 32 bits of the next index of an array iterator (a `Repr::Pointer` that `BranchCondition::ArrayIterator` established is one). |
| StoreArrayIteratorIndex, FinishArrayIterator | Sets the next index of an array iterator, or makes it done. |
| LoadGlobalBinding | A binding of the global declarative environment; exits while uninitialized. |
| StoreGlobalBinding | Stores a mutable global binding; exits while uninitialized. |
| **Allocation** | |
| AllocateObject, AllocateArray | A new plain object or packed array. An array with a shared storage cell requires a private copy before writing. Nothing can see the result before it is stored. |
| AllocateFunction, AllocateEnvironment, AllocateFunctionEnvironment | A new closure, lexical environment or function environment with a `this` value from its template. |
| InitializeNamed, InitializeElement | Initializing stores into an object or array nothing else has seen. Those that directly follow the allocation need no write barrier, as their values were live while it ran. |
| VirtualObject | An object escape analysis removed, as frame states need it; in no block, no code. Names the `AllocateObject` it stands for, which is the same object at every site of the code. |
| **Frames and environments** | |
| InitializeFrame, EnsureFrameInitialized | The `Enter` bytecode: publishes the frame, empties the registers and locals, copies the constants (the second only if the frame is not initialized yet). |
| PublishFrame | Makes the frame the running execution context, which direct calls leave to their callee's code. |
| TryAwait | Returns the fulfillment value if a resumed async function can continue immediately, or the empty value if it must suspend (section 4.1). |
| Suspend | Records where the frame's generator or async function resumes and what the value it returns is (yielded, an iterator result, or awaited), right before the `Return` of a `Yield`, `YieldIteratorResult` or `Await` (section 4.1). |
| LoadFrameField | A field of the running execution context (an environment, the realm, the executable) as a pointer. The builder loads each once per path, until an instruction may replace it. |
| SetLexicalEnvironment | Makes a cell value the frame's lexical environment; its value is the environment's pointer. |
| SetLexicalAndVariableEnvironment | Like `SetLexicalEnvironment`, and makes the same environment the frame's variable environment too (`CreateVariableEnvironment`). |
| LeavePrivateEnvironment | Makes the private environment's outer one the frame's. |
| KeepOwnEnvironments | What `EnterWithOwnEnvironments` does besides `InitializeFrame`: the frame of a function keeps the function's private environment and its lexical environment as its variable environment. |
| BoxCell | The tagged cell value of a pointer to an environment, as registers hold it. |
| LoadFunctionEnvironment | A closure's lexical or private environment as a pointer, fixed for its lifetime. |
| LoadOuterEnvironment | The outer environment of an environment, which never changes. |
| LoadEnvironmentBinding | A binding of a declarative environment, or the empty value while it is uninitialized. |
| LoadImmutableEnvironmentBinding | A static immutable binding of a declarative environment whose initialization dominates the read. Only the binding is invariant: the object it holds may still change. |
| StoreEnvironmentBinding | Stores a binding of a declarative environment. |
| ArgumentCount | The running frame's passed argument count. |
| LoadArgument | `arguments[i]` of an arguments object never created; exits out of range. |
| SliceArguments | `Array.prototype.slice.call(arguments, start)` of an arguments object never created. |
| **Calls** | |
| CallDirect | A `Call` to its feedback's ECMAScript target, entering its code directly. |
| CallNative | A `Call` to its feedback's raw or capturing native target, in the interpreter's lightweight frame, or of `Function.prototype.call` to the native target it forwarded to, with the arguments shifted. A `CallConstruct` of its native target constructs it in that frame, without a `this` value, as its own new target (see `NativeFunction::construct_entry`). Capturing functions enter through a thunk that reads the function from that frame. Where the target is the native function of a member of a host interface that has an entry (`HostMember`, which the embedder registers), and raw native functions return in registers, the code checks the `this` value in the frame as the member says (`check_host_receiver()`, the class checks of direct getters) and calls the entry with the wrapper; a `this` value that fails the check goes to the native function in the same frame, which checks it again and throws or takes its slow path, so both calls share the frame and the handling of the result. |
| CallNativeAccessor | The raw native getter (of a `GetById`, `GetLength` or `GetByValue`) or setter (of a `PutById`) that the checks before it established the property has, called like `CallNative` calls its target, through the entry of its member where it has one. For a direct getter, tries the guarded field load before calling the getter. The getter's result (for the setter, its result too). |
| CallForwardingArguments | `f.apply(this, arguments)` with an arguments object never created. |
| CallSlowPath | One bytecode instruction through the interpreter's slow path, on SSA operands, with SSA outputs, with a frame state after the instruction. `saves_registers`: in a cold block, preserving every register. A `Call` calls the native function a `CallNative` of it would call like that node does where the callee is that function (as where a builtin's helper declined), and makes the dynamic call otherwise; a `CallConstruct` constructs it likewise, else through the construct stub. Both take that function from the graph's `GenericCall` record of the node. |
| SlowPathOutput | A further output of the `CallSlowPath` right before it, which is its input (the verifier checks that it follows it). |
| Generic | One instruction through its slow path, on frame memory only. Left for instructions that read the whole frame (`eval`, `CreateArguments`, ...) and reads of an arguments object never created. |
| **Control** | |
| Jump, Branch, BranchOnPc | Unconditional and conditional control flow. `Branch` conditions include `Truthy` (tests every JavaScript type inline), `ElementsKind` (as `CheckElements` checks), `IndexInBounds` (as `CheckBounds` checks), `IndexInBothBounds` (as `CheckBothBounds` checks), `MagicalLength`, `Extensible`, `ArrayIterator` (whether an object is an array iterator over values), `ProxyObject`, `Date` (as `CheckDate` checks), `DataView` and `TypedArray` (as `CheckTypedArray` checks). Code generation fuses a probe with the branch on its result where the result is not live into the branch's target for failure. |
| ShapeSwitch | Continues at the case of the object's shape; exits for other shapes. Each case starts with a `Refine` on `Shape` of the object. |
| Int32Switch | Continues at the case that an int32 equals, or at the default. Only switch formation makes it. Code generation splits the cases until those left are dense enough for a jump table or few enough to compare with. |
| Return | Returns input 0. |
| Exit | Exits to the interpreter unconditionally. |
| Unreachable | Control never reaches the end of the block. |

### 3.4 Representations

To be written: tagged values, unboxed int32, float64 and bool, pointers, where boxing happens
(`passes/representation.rs`), and what frame states accept.

### 3.5 What keeps a cell alive

The garbage collector scans the native stack and the saved registers conservatively. It finds a
cell through a tagged value that holds it or through an address of the cell or into it (`CellAddress`,
`StringAddress`, the environment pointers), and through nothing else: no address into memory that a
cell owns but that is outside the cell, like the bytes of an ArrayBuffer in the primitive storage
cage or the elements of an array.

A cell is therefore alive in compiled code exactly as long as a value that holds it or its address
is: an input of a node that is still to run, or a value of a frame state. A value computed from a
cell that is neither (a **derived address**) says nothing to the collector, and passes move such
values freely: out of loops, onto other paths, past the last use of the cell they came from. Once
that last use is gone, the register allocator drops the cell, and the next allocation may free what
the derived address points into.

So the rule is: **a node that accesses memory through a derived address takes the cell that owns the
memory as an input too.** The input generates no code (`InputConstraint::Anywhere`); it only makes
the cell live up to the access, wherever the address was computed. `TypedArrayDataAddress` is the
only derived address in the IR. The typed array `LoadElementAt` and `StoreElementAt`, `AtomicsAccess`, and the
accesses of DataViews, take the address of the view as their last input, and the verifier rejects
every other use of a `TypedArrayDataAddress`, as well as an access without its view. A new op whose value is an
address the collector does not know needs the same two things: an owner input on everything that
uses it, and a verifier rule that nothing else does.

Within the lowering of one node, temps may hold such addresses (the elements of an array, the
property storage of an object), as the object they belong to is an input of the node and stays
where it is until the node is done.

## 4. Frame states, sites and the translator

Compiled code keeps the interpreter's state in SSA values. Wherever the runtime may need that
state as interpreter frames, the IR carries a **frame state**: the bytecode position (`executable`,
`pc`), how to resume there (`ResumeAt` the instruction, or `ResumeAfter` it with the result in a
destination slot), and every live slot of the frame, as a value or as held by the frame
(`in_frame`). Frame states of inlined calls chain to the frame state of their caller.

Rules (enforced by `passes/verify.rs`):

- every node that can exit, eagerly or lazily, has a frame state;
- every live slot is listed exactly once, so the translator can clear every unlisted register and
  local;
- a `ResumeAfter` destination may be listed with its value from before the instruction (handlers
  of a throw read it); exits never write it, since the interpreter resumes with the result there.

Code generation turns each point where the runtime may read the state into a **site**
(`code::Site`): its kind, its chain of frame states with the location of every value (register,
stack slot, a slot of the compiled function's frame that nothing writes, constant, an arguments
object or a virtual object to create), and the virtual objects.

| Site kind | Where | What the runtime does |
|---|---|---|
| `Exit(reason)` | exits | Writes the frames (Full mode), records the reason so recompiles do not repeat the speculation, and resumes in the interpreter. |
| `Leave` | a slow path or call that did not continue in compiled code (a throw, a return through the interpreter) | Writes the frames that are still on the stack; nothing is counted. |
| `Publish` | a slow path or call in an inlined callee that runs in the inlined frames, where compiled code cannot write a header value itself | Pushes the inlined frames with their headers only (Header mode: function, `this`, arguments, pc), uninitialized; the slow path runs in the innermost one, and compiled code pops them if it continues. Compiled code publishes the same headers inline everywhere else. |
| `Call` | a call in an inlined callee, which runs without the inlined frames | Describes the inlined frames for stack walks (View mode), also while the interpreter runs the callee; materializes them for the call's slow paths, and once the callee threw (Full mode). |
| `Suspended` | every node that runs other code, in code compiled for a debugger | Copies the compiled function's frame and the inlined frames for the debugger, which shows them while the code is suspended there (Copy mode, see 5.1). |

The **translator** (`jit/translate.rs`) is the only code that turns compiled state into
interpreter state. Full mode writes interpreter frames; Header mode pushes the frames of inlined
calls with their headers for slow paths and calls that take their operands as values; View mode
describes inlined frames without writing them; Copy mode writes frames that are not on the
interpreter stack.

**Publication.** A direct call builds its callee's frame without making it the running execution
context. Until the callee's code publishes it (`PublishFrame`, or `InitializeFrame` on the first
node that observes its slots), the frame is invisible: the garbage collector, stack walks and
runtime functions only see the running frame and its callers, so nothing may run other code,
collect garbage or exit lazily before that. Eager exits publish the frame in the translator, and
the prologue's resumption in the interpreter publishes it inline.

**Operators on BigInts.** Slow paths of operators in inlined callees run in published frames, since
they may run code and throw. Where the operator's feedback saw BigInts, compiled code first calls the
runtime's operator on two BigInts (`RuntimeInfo::big_int_operations`), which needs no frames. It
declines other operands and what throws, like dividing by zero, for the slow path to handle.

**Legacy arguments.** Code that a call in an inlined function runs may read the function's
arguments through its legacy `f.arguments`, which may be objects the code never allocated. They
stay virtual: the frames of inlined calls that the runtime publishes or materializes while compiled
code keeps running get a marker in such an argument slot (an empty value with the low half of the
JIT frame's frame pointer), where the frame state's `legacy_arguments` include it. Reading
`f.arguments` (or the debugger) replaces the marker with the object, created from the values of the
site the JIT frame is suspended at: in stack slots for a call site, and in the JIT frame's register
dump for a publication (the frame stores the site's index where
`CompiledCode::site_index_frame_offset` says). The runtime remembers the
object for the frame (by the allocation its `VirtualObject` names), and every later
materialization for that frame uses it, as it is. It then invalidates and discards the code and
records `ExitKind::LegacyArgumentsRead` at the call. The builder ends every instruction whose
calls run code in a frame chain with legacy arguments with an `AssumeLegacyArgumentsUnread`, which
escape analysis keeps as an `AssumeValid` where the call has such objects, so the frame exits
right after the call and the interpreter continues with the objects that code read and maybe
changed. Recompiles keep the objects allocated at calls where code read them before. Calls
without such a node after them keep the objects among legacy arguments allocated too.


### 4.1 Generators and async functions

Generators and async functions keep their frame while suspended. Each `Yield`, `YieldIteratorResult`
or `Await` ends a block. Its continuation starts at the next instruction. On the path that suspends,
compiled code puts the live slots in frame memory with `StoreSlot`s. `Suspend` records the next pc
and the kind of suspension in the frame, then `Return` returns the value to the runtime.

Each continuation gets a resume entry (`builder/osr.rs`), like an on-stack replacement entry.
This block has no predecessors, loads the slots live there from the frame and jumps to the
continuation's block. Both kinds of entry are listed in `Graph::osr_entries` by pc.
`Vm::resume_suspended_bytecode()` puts the completion type in the accumulator and its value in
the return value slot. `run_executable()` enters compiled code at the resume entry if the
executable has code with one there, and interprets the continuation otherwise.

Generators and async generators suspend at an initial `Yield` before the body runs. An async
function runs in its call's frame until an await schedules a job. Its `AsyncFunctionDriverWrapper`
keeps a copy of that frame for all subsequent resumptions.

Only that copy can take the direct path from `Await` to its continuation. If `TryAwait` can get
the fulfillment value without running script and no other job is waiting, the builder passes a
normal completion and its value directly to the continuation. They merge there with the values
from the resume entry. The first await always suspends so the caller gets the promise first.

### 4.2 Exception handlers

The graph has no exceptional edges. An exception thrown in compiled code, or in a call it makes,
reaches its slow path's leave like any slow path that does not continue: the runtime unwinds to the
handler (`Vm::handle_exception()`), which puts the exception in the frame and moves its pc to the
handler. The frame state of the throwing node lists everything live into the handler
(`bytecode/liveness.rs`). Where the handler is in the compiled function's frame and has a catch
entry (below), the leave stub continues in compiled code (`Codegen::emit_catch_in_frame()`): it
writes the frame state into the frame with compiled stores, initializing the frame first if nothing
observed it yet, runs the handler's `Catch`, and jumps to the catch entry, which loads the values
back. Once the code is invalidated, a patched jump skips this. Otherwise the leave writes the frame
state through the runtime, and the interpreter runs the handler's `Catch`, which compiled code never
builds.

Handlers start with a `Catch`, and the block after it is where the handler continues. Each handler
that caught an exception before the compile (the value feedback of its `Catch`) gets a catch entry
there (`builder/osr.rs`), like a resume entry: a block without predecessors that loads the slots live
there from the frame. Handlers that never caught anything get none, so their blocks are not built
and do not merge into the paths after them. Catch entries are listed in `Graph::osr_entries` too.

The profiling interpreter's `Catch` continues the frame in compiled code at the catch entry after it,
if the code has one (`entry_exit::helper_enter_jit_code_after_catch()`). An exit from there resumes
after the `Catch`, so a frame never enters and exits at the same pc. A catch where the code has no
entry counts like an exit, so that code compiled before the handler first caught is discarded and
compiled again with the entry once catches keep happening there.

Callees with handlers are inlined only if none of their handlers caught an exception before the
compile, and their handlers get no blocks at all. An exception that one of them catches unwinds into
the callee's materialized frame, the leave writes the frames, and the interpreter runs the handler.
No frame state lists an exception register, which only the runtime writes, so the leave keeps the
exception the unwinder put there. The leave counts such a catch like an exit, so that the code is
compiled again once catches keep happening there, and the recompile calls the callee instead.

## 5. Dependencies and invalidation

Compiled code may assume facts that hold until a rare runtime event (`code::Dependency`): a
prototype chain stays valid, a shape stays stable, a prototype keeps the value of a property, a
global binding or a property of the global object is never assigned, the global declarative
environment gets no bindings, a typed array keeps its data where it is, no `[[IsHTMLDDA]]` object
exists. Each of the first, the third and
the last kinds is a `WatchpointSet` that stays valid (`runtime/watchpoint_set.rs`), such as one of
a realm for the iterator protocol (`runtime/realm_watchpoints.rs`) or the one of a prototype's slot
(`Shape::watch_slot_for_replacements()`).

- The builder and check elimination record the dependencies they rely on in
  `Graph::dependencies`.
- The runtime installs code only if all of them still hold (`jit/dependencies.rs`), which also
  covers what changed while it compiled.
- Each kind of dependency stops holding at exactly one place in the runtime, the event every fast
  path writing the watched state needs first. That place calls `invalidate_dependents()`: the code
  is discarded, so nothing enters it anymore, and invalidated, so frames still running it exit
  where they next rely on it.
- The snapshot records the stable shapes of object constants from bindings. When the shape matches
  a property cache entry, the builder can depend on the shape and emit an `AssumeValid` in place
  of the shape check. Dictionary shapes change in place and are never stable.
- Code that loses a stable shape was compiled before the objects it uses were complete, which tends
  to happen again. The runtime records that as an exit site (`ExitKind::UnstableShape`), which the
  JIT hints keep for later runs, and recompiles of the function rely on no stable shapes.
- Only code that runs while compiled code is suspended in a call or slow path can invalidate it.
  The first node after such a call that relies on a dependency is an `AssumeValid`: a no-op the
  runtime patches into a jump to its exit (`CompiledCode::invalidation_patches`).
- Properties of the global object (`GlobalPropertyUnassigned`) are written by the interpreter's
  caches and by compiled stores without the runtime, so their dependency rests on one rule: the
  runtime caches no write to a slot of a global object that is not assigned yet. The runtime's
  write path (`Object::storage_set()` and `storage_delete()`) is then the only writer of such a
  slot. It notes the slot as assigned when it replaces a value other than undefined with another
  one, or moves the property by deleting it or one before it, and invalidates the code depending
  on the slot. Initializing a slot (a `var` initializer, a lazily created intrinsic) or storing the
  value it holds (CreateGlobalFunctionBinding) is no assignment. Code only depends on this while
  the global object's shape is a dictionary: no other object gets that shape or one it leads to,
  so caches filled by writes to other objects never apply to the global object.
- A captured binding (`CapturedBindingUnassigned`) stops keeping its value when code links that stores
  to it from another function than the one that made its environment, or when the runtime stores to it
  by name. The bytecode compiler sees every other store: outside of loops, code runs each of its
  instructions at most once for each environment it makes, so a binding with one such store has its
  final value once that is not undefined. The environment is that of all frames of the code as long as
  their function has only one closure (`OnlyClosure`).
- The data of a typed array (`TypedArrayStorage`) stops being at the offset its view caches when its
  buffer is detached, resized or gets other storage. All of these go through
  `ViewWindow::set_cached_data_offset()`, the only writer of the cached offset. Code that knows a
  typed array of a fixed length then uses the address of its data as a constant, which all views of
  the start of a buffer share, and checks only the index.

### 5.1 Debuggers

Attaching a debugger does not turn the JIT off. Three things decide where code runs:

- **Every frame must run in the interpreter** while the debugger steps, was asked to pause at the
  next instruction, or pauses on exceptions (`Debugger::must_interpret()`).
- **An executable with a breakpoint** runs in the interpreter, and no code inlines it
  (`jit/debugging.rs`). Its frames use a dispatch table that checks for a breakpoint before every
  instruction; those of other executables run at full speed.
- **Everything else** is compiled as usual, but for a debugger (`CompileOptions::is_debuggable`).

The debugger runs on the thread of the code, so execution only pauses, and breakpoints only change,
while compiled code is suspended in other code. Compiled code therefore checks nothing. Code
compiled for a debugger has an `AssumeValid` before the first instruction after one that ran other
code, on every path and before the next iteration of a loop, and the runtime invalidates the code
whose frames have to leave: all running code when the debugger steps, and the code that runs or
inlined an executable that gets its first breakpoint. Nothing depends on how often the code runs,
so these discards do not count towards giving up on a function.

Code compiled for a debugger differs in three more ways:

- `debugger` statements are exits (`ExitKind::DebuggerStatement`), and the interpreter pauses there.
- Locals stay live wherever they are in scope, and arguments everywhere, so that the debugger can
  show those that nothing reads anymore. Before something writes a local that came into scope, it
  shows as uninitialized. Frame states list an operand that an instruction reads and writes, such as
  that of `x++`, both as held by the frame, for a throw, and with its value, for the debugger.
- Each node that runs other code has a `Suspended` site. The JIT frame holds the index of the
  current one (`CompiledCode::debug_site_index_frame_offset`), and values that are only in registers
  that the other code may save somewhere go to the JIT frame's register dump.

When the debugger looks into a frame of a pause that compiled code runs, the translator copies it
from its site, with the other frames of the same activation. Nothing is copied before, as the host
may ignore a pause. Objects the code never allocated, and arguments objects it never created, are
created for the copy and remembered for the frame, like those that `f.arguments` shows, and the code
is invalidated, so that it leaves with the same objects. Variables that the debugger assigns are
remembered for the frame as well (`JitCode::assigned_slots`), and it leaves with their new values,
except for the operands that the instruction it was suspended in wrote since.

Code compiled without a debugger is discarded when one attaches, and the other way around. A frame
that runs code from before stays in it until it exits or returns, and shows no variables until then.
Large executables with very many variables are not compiled for a debugger
(`MAX_VARIABLES_TIMES_BYTECODE_SIZE`), as every site lists all variables in scope.

## 6. Passes

`passes::optimize()` runs the passes in this order, after removing the blocks graph building left
unreachable. Each one keeps the graph valid (`passes/verify.rs`), and IR tests in
`Tests/LibJS/JIT/ir` check their results.

| Pass | Contract |
|---|---|
| Loop rotation | A loop that an on-stack replacement entry enters at another block than the code before it does (the entry at a test at the bottom that does more than branch, like `i < this.length`, enters the body) has no header that dominates it. The blocks that the block entered from before the loop dominates (the test) are copied for the way in from before the loop, so that the loop has one entry, unless that would merge it with an inner loop. |
| Trivial phi removal | Phis whose inputs are all one value (or the phi itself) become that value. |
| Uint32 conversions | A branch on the sign of an int32 that merges the int32 itself, where it is not negative, with its sum with 2^32, where it is (as compiled C++ converts unsigned integers), becomes the `Uint32ToFloat64` of its bits, or the int32 itself where it is never negative (like elements of a Uint16Array). |
| Truncation | Int32 additions, subtractions and unsigned right shifts whose users only read the low 32 bits of their results (bitwise operations, shifts, wrapping arithmetic, integer typed array and DataView stores) and no frame state holds become `Int32WrappingBinary`, which never exits. Comparisons of uint32 values (`x >>> 0`, or converted ones), also with int32 values that are never negative, first become unsigned comparisons of their bits. |
| Simplification | Constant folding and strength reduction; branches on constants become jumps; unboxing a box is the boxed value, and so is an int32 check of the boxed double of an int32; int32 operations that leave their left-hand side as it is, like `x \| 0`, become it; masks that preserve the low five bits of shift counts go away, sign tests of int32 values that are never negative become constants, and comparisons of the doubles of int32 values become int32 comparisons. |
| Representation selection | Phis of int32, bool or float64 values become unboxed phis, and int32 inputs of float64 phis are converted. Tagged inputs of an int32 phi that the code checks somewhere (or of the phis connected to it) are checked where they enter, exiting to the start of the phi's block, unless such a check exited there before. |
| Simplification | Again, for what unboxing made foldable. |
| Global value numbering | A CSE-able node computing what a dominating node computed is replaced by it, so that check elimination sees one value where the builder computed it twice (like the index of `k[Math.abs(j)]` in two expressions). Memory reads are left to check elimination. |
| Check elimination | A forward dataflow of facts removes checks that passed already, decides branches that a branch on the same values decided before, and reuses loads whose value is known. A store to a packed or holey array or an `Int32Array` or `Float64Array` establishes the value of that element until a possible alias is written. Check elimination may turn shape checks into `AssumeValid` plus a stable shape dependency. What used a removed check depends on what established the fact instead (section 3.2). |
| Simplification | Again, for what the branches that check elimination decided left foldable (like the double path of `Math.abs` of an int32). Int32 checks of boxed doubles become `CheckFloat64Int32` of the doubles. |
| Global value numbering | Again, for the nodes that check elimination and simplification made the same. |
| Loop invariant code motion | Gives loops entered from several blocks a merged preheader, then moves effect-free nodes with inputs from outside the loop to it (but calls in cold blocks), and loads of slots nothing writes even where the loop calls; nodes that may exit too, exiting to the loop header, and not where that kind of exit was taken there before. Those from blocks that not every iteration runs, but for cold ones, move speculatively: they exit with `Hoisted`, and stay in the loop where such an exit was taken there before. No other load moves above a check without a value that stays in the loop (section 3.2). Two checks of the same index in a block share the smaller of their counts, computed in the preheader. Where a loop counts up to an invariant limit by a constant step that cannot wrap, the preheader checks once that the start is not negative and that no count is below the limit, and the bounds checks of the counter go away. An index relative to the start can use a constant bias throughout the loop. If the access runs on every iteration, the preheader also checks the length of the slice. |
| Bounds check elimination | Bounds checks against constant counts go away where the index is known to be in range: induction variables of loops whose back edge compares the grown counter with a constant bound (or, on the side of their start, just exits on overflow), merges of values from outside a loop, and int32 arithmetic on them that cannot overflow. The counter an on-stack replacement entry brings is checked against the bound once where it enters, unless such a check exited there before. In a block, consecutive checks of constant offsets from the same index narrow its range, so checks at both ends of a span cover accesses between them. Checks at both ends of a group that starts at a multiple of its power-of-two size become one check of its start, against the count rounded down to whole groups. With the same ranges, `((x << k) + c) >> k` becomes `x + (c >> k)` where nothing overflows and `c` is a multiple of 2^k. The range of a checked arithmetic result excludes overflowing values because those paths exit. Int32 additions, subtractions and multiplications become `Int32WrappingBinary` where the ranges of their operands keep the result an int32 (and not -0), with operands also bounded by the masks and shifts of any int32, by the types of 8 and 16-bit typed array elements, and by the dominating bounds checks and in-bounds branches of indices. |
| Interrupt check elimination | Small innermost loops that count towards an end lose their `CheckInterrupt`, if they run under 5000 times or a loop around them keeps its check (section 9, "Interrupts"). |
| Exit unboxing | Frame states take the unboxed value of an int32, float64 or bool boxing that only frame states use, so that exits can box it. If an int32 increment or decrement overflows, the exit knows the input exactly. Its frame state can use that constant, except when stress testing can force the exit. |
| Dead code elimination | Removes nodes without uses and without effects; frame states count as uses. Branches whose edges lead to the same place doing the same thing become jumps. |
| Escape analysis | Allocations that do not escape become their properties' SSA values; frame states refer to `VirtualObject`s. `AssumeLegacyArgumentsUnread` nodes after calls whose frame states have virtual objects among legacy arguments become `AssumeValid` nodes; the others go away. |
| Dead code elimination | Again, for what escape analysis left unused. |
| Branch fusion | A branch on a single-use comparison (int32, float64 or tagged) compares itself, after a block that only branches on a phi of booleans hands the branch to its predecessors. |
| Key strings | A `ConcatenateStrings` whose value is the key of a `ProbeKeyedCache`, `ProbeKeyedStore` or `ProbeHasProperty`, or one of the strings of such a concatenation, through refinements and phis other than those of loop headers, becomes a `key`: the rope it would make is a new string for every access, which the caches of the access never know. A concatenation that adds to the phi of a loop header stays as it is: it makes a piece of a string that a loop puts together. |
| Refinement removal | Every use of a refined value becomes a use of the value itself; `Refine` nodes go away and checks lose their values; value numbering then merges what differed only in refinements (section 3.2), and dead code elimination removes what only the merged checks' frame states kept alive. |
| Frame initialization | Moves `InitializeFrame` to the first node that observes the frame's slots on each path, and puts `PublishFrame` before nodes that only need the frame visible (allocations, calls in inlined callees) where it may not be yet. |
| Frame state cleanup | Drops the frame states no node uses. |
| Instruction fusion | A branch on the result of a bitwise AND tests the bits directly if it is the only use. A check of an index against the smaller of two bounds, which nothing else uses, compares the index with each of them, which takes one comparison less than finding the smaller one. An adjacent ordinary element load can do both checks itself if nothing else needs the length and capacity. A check against a typed array length compares with it in memory if nothing else uses the load. |
| Switch formation | A chain of blocks that only compare the same int32 with different constants, as the tests of a `switch` do, becomes an `Int32Switch`. |
| Cold block layout | Moves the cold blocks after all others. |

## 7. Register allocation

Every node declares what its lowering needs in `codegen::lowering_info()`, one exhaustive match next
to the lowerings: where each input must be (a register, a register of the calling convention, a
register or an immediate constant, the register the target shifts by
(`RegisterSet::shift_amount_gpr`, RCX on x86-64 without BMI2, any register otherwise) or an immediate constant,
or anywhere, its stack slot included), where its output goes (a register or the return register),
how many temps it takes (with a comment saying what each is for), what its code clobbers beyond
those (nothing; the caller-saved registers that hold no value living across it, for nodes whose out
of line code calls the runtime saving the registers of both classes that do; or every caller-saved
register, for calls), whether its output may take the register of its first input, or of either
operand, where that dies, and which parts of the JIT frame it uses (the saves area, the operand
record). The backwards liveness walk marks the frame state before the inputs and records which
inputs die without being needed by an exit. Only those can give up their register for the output.
The register allocator, its verifier and the frame layout read the lowering information instead of keeping lists
of ops of their own. In debug builds and with `verify-ir`, code generation checks the lowerings
against it: each lowering takes exactly the temps it declares (through `Codegen::temp()`, also on
paths that do not use them), and only nodes that declare it use the saves area. The verifier of the
allocation checks that every node got the temps it declares, that inputs of a fixed register are in
it, and that no value an exit needs is in the node's output register.

A value loaded from one of `Graph::unwritten_slots` has that frame slot as its home
(`regalloc::frame_home()`): it gets no spill slot and no store after its definition, and wherever
no register holds it, moves reload it from the frame and exits find it there
(`code::ValueLocation::Frame`). Code inside a node that published the frames of inlined calls
reads it through the compiled function's frame the entry saved, since the frame register then
holds another frame. The verifier names the value of such a slot by the slot, which holds it
everywhere, and reports stores to it.

A loop leaves values that it only carries through in their stack slots, where they have one anyway or
where the values live in the loop do not all fit in the registers. Otherwise each iteration would
store or load them for nothing.

To be written: the forward walk, spills at definition, merges and their state predecessor, cold
blocks, the verifier.

## 8. Code generation and the runtime interface

The code of blocks is in their linear order, but that of one block that jumps back to a loop header,
if it is not cold, comes right before the code of the header and falls into it where possible
(`codegen::code_order()`), which saves a jump in each iteration.

The VM generates shared stubs for dynamic calls, constructs and register dumps when it
first compiles code (`codegen::generate_*_stub()`, with addresses in `RuntimeInfo`). An exit can
hold values in any register, so the register dump stub preserves all registers except the
pinned scratch register, through which it receives its argument. Without the stub an exit
dumps the registers itself.

On a cached property addition that outgrows the object's storage, generated code calls the
runtime to make room. Storage allocation cannot collect, so the code can finish the store
with the same cache entry and the returned storage pointer.

To be written: per-op lowering, slow path calling conventions and the operand record, the call
stub, cache probes, the allocation contract, the entry and exit stubs.

### 8.1 The calling convention of JIT code

JIT code uses the System V calling convention on every x86-64 target and AAPCS64 on AArch64, which
keeps code generation the same across operating systems. Windows x86-64 is the one target where
that is not what the platform uses, so everything that crosses into or out of JIT code says so
explicitly:

- Native code enters JIT code through `extern "sysv64"` function pointers (`JitEntry`,
  `EntryTrampoline`). The compiler then treats RSI, RDI and XMM6-15, which are callee-saved on
  Windows only, as clobbered by the call, and takes two-register results where System V returns
  them.
- Every function JIT code calls has the `#[jit_abi]` attribute, which makes it `extern "sysv64"` on
  Windows x86-64 and leaves it `extern "C"` elsewhere. Taking the address of a function erases its
  calling convention, so JIT code gets the addresses of these functions from
  `jit_function_address!`, which does not build for a function that lacks the attribute.
- The interpreter calls the runtime functions in `interpreter::runtime_functions` with the Win64
  convention on Windows, so `runtime_function_addresses()` gives JIT code System V forwarders to
  them there.
- Raw native functions have the calling convention of the platform, since embedders write them in
  C++. Where that returns their completion in two registers, JIT code calls them as it calls
  anything else. On Windows and on x86-64 macOS they take a pointer to the completion first
  (`RawNativeResult::Memory`), and `call_with_result_pointer()` makes the call the way the platform
  does: with room for the completion on the stack, and on Windows with the arguments in RCX and RDX
  below the 32 bytes a callee may use.
- Windows has no per-thread write protection for code, unlike the protection keys of Linux and the
  `MAP_JIT` toggle of macOS, and changing page protections around every install costs two system
  calls that interrupt every processor the process runs on. So the pages of JIT code are committed
  writable and executable when code is first written to them, and stay that way
  (`Chunk::commit_pages()` in `jit/executable_memory.rs`), as other engines do there.
- Windows commits a thread's stack as code touches its guard pages, and Linux grows the stack of the
  main thread as code touches the pages below it. So JIT code that moves the stack pointer goes
  through `emit_prologue()` or `allocate_stack()`, which touch the pages on the way down if they
  take 2 KiB or more (with the stack probes in `asm::stack_probes`, which the Wasm JIT shares), on
  every platform. Code that moves it any other way can skip the guard pages. Compiled functions
  check the native stack limit before their prologue moves the stack pointer (`Codegen::emit_prologue()` compares the lowest
  address of the frame with `Vm::jit_native_stack_limit`), so that a frame that does not fit makes
  the code exit instead of touching past the end of the stack.

## 9. Speculation and exits

**Values of bindings.** The snapshot records the object values of global variables, and of the
captured bindings of functions whose lexical environment is always their closure's
(`ExecutableSnapshot::captured_bindings`), while the function has only one closure, so that every
frame running the code reads the same bindings. The builder checks each load of such a binding
against its value (`CheckValue`, exiting with `UnexpectedValue`) and uses the value as a constant
from there on, so checks and calls on the object fold. Assignments and closures created later may
change the binding, which the check catches. The object stays alive while the code embeds it, and
nodes that rely on its state still take the values of their own checks. Where the check exited
before, loads of the binding stay plain loads; for a captured binding, that holds at all of its
loads. Closures are counted where they are created (`SharedFunctionInstanceData::closure_count()`),
so compiled code only copies closure templates of functions that have several closures already.
Captured bindings that keep their value for good (`ExecutableSnapshot::final_bindings`) are constants
without a check, whatever they hold (section 5).

**Imports.** An executable belongs to one module, whose imports name the same bindings for good once
the module is linked, as do the exports of a module namespace object. The snapshot records what each
import that the code reads gives (`ExecutableSnapshot::imports`), and each export that it reads from
an imported namespace object (`ExecutableSnapshot::namespace_exports`), which needs no property
lookup cache. Namespace objects, and the values of initialized immutable bindings, are constants
without any check. A mutable binding, like that of a function declaration, is loaded from the
environment of the module that declares it, as `LoadEnvironmentBinding` of a constant environment,
so that stores of code inlined from that module are known to change it, and an object that it held is
speculated on as above. Reads of bindings that were not initialized yet stay generic.

**Methods of prototypes.** A property lookup cache entry that found an object in a prototype (like
a method) is a constant to the builder. Where the prototype's shape watches the property's slot
(`PropertyCacheEntrySnapshot::prototype_property_watchpoint`), the code depends on the slot's
watchpoint set and loads nothing; otherwise it loads the property and checks it against the
constant. The getter or setter of an accessor in a prototype is a constant in the same way, as
changing it in place fires the set too, and is checked with `CheckAccessorFunction` otherwise.
Slots that property lookup caches write to have no watchpoint set, and neither do slots
whose value was replaced while watched (`Shape::was_slot_replaced()`): the code their replacement
invalidated learned nothing, while a failed check is an exit that the recompile avoids.

**Polymorphic calls.** A call whose callee is a phi of a few function constants, like the methods
that a `GetById` found for the shapes it switched on, inlines each of them (or calls the slow
path for those it cannot inline). Where the phi's block is a join of nothing but the edges that
bring the constants, each inlined call starts on its edges, which keep what the code knew there
(the shape of the receiver); otherwise the code branches on the callee, and calls generically
where it could inline none of them. Callees that are small but for moves and jumps
(`OpCode::is_free_when_inlined()`) are always inlined, whatever the budget, except as cases of
such calls, which may each inline several and nest.

A call whose callee the code does not know, at a site that saw several callees, builds the builtins
among the first callee the site saw (its call feedback's) and the last one (its call cache's) that
have a runtime helper or return their `this` value, where they are of the realm of the code: it
branches on whether the callee is each of them, and makes the call generically for any other
callee, without exits. The call cache holds the last callee anyway, so this costs no memory.

**Enumerating own properties.** When the call site has only seen plain objects without indices
and with one non-dictionary shape, the builder can guard these facts and allocate an array of
the known keys directly. For short lists of values or entries, load each enumerable string slot
before allocating any arrays. Writable properties hold data. A non-writable data property can
become an accessor on the same shape, so check such slots and exit at the call if necessary,
even when only the count is needed.

When only the length of the result of `Object.keys`, `values`,
`entries`, `getOwnPropertyNames`, `getOwnPropertySymbols` or `Reflect.ownKeys` is used, the builder
can call a counting helper in place of the call and length load. For values and entries the
helper checks the property values as well, since those calls must perform any observable gets.
A negative count exits at the call, before any property reads that could run code.

**Fresh closures.** When a call targets a closure allocated in the graph, inlining can also remove
the allocation. If any of the instruction budget remains, the builder can inline such a call even
if the callee uses more than remains. The per-callee size limit still applies and the full cost
counts against the budget for later calls.

**Class fields.** Constructors add private methods and fields with instructions of their own
(`AddPrivateMethods`, `CallFieldInitializer`, `DefineField`), so an exit from an initializer continues
the construct in the interpreter like any other. An inlined construct of a base constructor knows the
shape `this` starts with, so the snapshot works out every addition ahead
(`ConstructTarget::private_methods`, `ConstructTarget::field_definitions`), whatever the caches of the
constructor saw of its other subclasses. Anywhere else, and once an initializer changed the shape of
`this`, `DefineField` goes by its property lookup cache. An entry for a private or computed name has
the constructor as its key, because these names differ between evaluations of the class.

**Shapes the caches learned.** A speculation that failed is never made again at the same place,
with one exception: a `BadShape` exit at an instruction whose property lookup cache the code
speculated on records how many entries the cache had when the code was compiled. Recompiles leave
the exit out of the sites they avoid once the cache has more (`Executable::jit_exit_sites_for_recompile()`),
since the interpreter added the shapes the code did not know. Each such exit needs a larger cache,
and caches stop growing once megamorphic, so this ends.

**One closure, then several.** Code for a call that saw one closure checks for that closure, and
code for a call that saw several closures of one function checks for any of them (`CheckClosure`).
The checks exit with kinds of their own, `BadCallTarget` and `BadClosure`, so a call where the first
failed because of another closure of the function still inlines the function in the next compile.

**Interrupts.** Another thread can stop script on a VM (`Vm::request_interrupt()`). It cannot patch
compiled code the VM's thread is running, so it raises `Vm::jit_native_stack_limit` above every
stack pointer. Every entry of compiled code and every call out of it then takes the path it takes
when the stack is nearly exhausted, to the interpreter, at no cost to running code, since those
paths compare with the limit anyway. A `CheckInterrupt` right before each loop back edge compares
the same limit, for code that never calls, and exits to the back edge. The interrupt also made
every dispatch table entry of the VM the fallback handler, so the interpreter does not run the
back edge: it unwinds (`Vm::handle_exception()` catches nothing on an interrupted VM), and the frame
runs no further script.

A `CheckInterrupt` also exits where the stack really got that deep, which only a frame that entered
compiled code below the limit does; the interpreter then continues the frame, like after any exit.
The exit counts as nothing learned, and not towards discarding the code.

The check is two instructions, which costs a loop of a few instructions up to 18% of them. So
interrupt check elimination removes it from small innermost loops without calls that count: a
branch on every iteration tests an int32 that changes by a constant on every back edge against a
bound in that direction. A loop whose constant start and bound say it runs under 5000 times (V8's
bound for the same thing) goes wherever it is. Any other counting loop ends within 2^32 iterations,
like a builtin that goes through a huge array, and only goes where it has a loop around it: an edge
path from its exits back to its header, whose back edge keeps a check. An interrupt can thus take as
long as one such loop takes to finish, up to seconds for one of 2^31 iterations, but only in a loop
around it. An on-stack replacement entry into an inner loop keeps the outer one from being a natural
loop, which is why this follows edges. Loops with an edge to a block before them, like a `continue`
of the loop around them, keep their check, as that may be the only one of the loop around them.

To be written: exit reasons, recompiles.

## 10. The snapshot and the caches

To be written: what a snapshot captures, the thread rules, the one cache entry form
(`builder/caches.rs`) and its three consumers.

## 11. Testing

- Unit tests: `ninja libjs_jit-test`, per module (`builder/tests.rs`, `passes/tests.rs`, ...).
- IR tests: `Tests/LibJS/JIT/ir`, run by `Tests/LibJS/JIT/irtest.py`.
- `Tests/LibJS/JIT/matrix.py` runs test-js and the programs under every JIT mode and compares the
  results with the interpreter's.
- `Tests/LibJS/JIT/fuzz.py` generates programs and compares the JIT with the interpreter.
- Stress options (`LIBJS_JIT=on,...`, see 13.2): `stress-exits`, `stress-osr`, `stress-registers`,
  `stress-install`, `stress-invalidate`, `random-thresholds`; `verify-ir` checks the graph after
  every pass in release builds.

## 12. Where the ideas come from

To be written: how this design relates to the textbook designs of optimizing compilers.

## 13. Configuration

How to build without the JIT, and how to turn it off and tune it at run time.

### 13.1 Building without the JIT

The `ENABLE_JS_JIT` CMake option builds the JIT. It is on by default on x86-64 and AArch64 Linux and
macOS and on x86-64 Windows, the platforms the JIT generates code for, and off elsewhere. To build
without it:

```bash
cmake --preset Release -DENABLE_JS_JIT=OFF
```

The option maps to the default `jit` feature of the `libjs_rust` crate. Without it, the `libjs_jit`
compiler crate is neither built nor linked, only the plain build of the interpreter is assembled
(not the profiling one, which collects feedback and counts tier-up budgets), and
`Libraries/LibJS/Rust/src/jit/disabled.rs` stands in for the runtime's JIT module. Such builds leave
out the JIT's tests (`test-js-jit`, `test-jit-ir`, `libjs_jit-test`, and the runtime tests in `jit`
directories, which use the `jit` object), and ignore `LIBJS_JIT` with a warning if it asks for the
JIT.

### 13.2 The LIBJS_JIT environment variable

Builds with the JIT run it unless the `LIBJS_JIT` environment variable says otherwise. LibJS reads
it whenever it creates a VM, in every process that runs JavaScript: `js`, `test-js`,
`test262-runner`, and the browser's WebContent processes, to which the browser passes on every
`LIBJS_` variable. Each worker on a thread of a WebContent process has a VM of its own.

`LIBJS_JIT` holds comma-separated options, applied left to right from the defaults. A value with an
unknown option, or with an option written wrong, stops the process with a message that says why.
`LIBJS_JIT=help` lists the options and the values in effect, which also works together with other
options:

```bash
LIBJS_JIT=off ./Build/release/bin/js script.js
LIBJS_JIT=threshold=100,warmup=2 ./Build/release/bin/js script.js
LIBJS_JIT=threshold=100,help ./Build/release/bin/js script.js
```

| Option                  | Default | What it does                                                                                                       |
|-------------------------|---------|--------------------------------------------------------------------------------------------------------------------|
| `on`                    | on      | Compile hot functions.                                                                                             |
| `off`                   |         | Run everything in the interpreter, which then collects no feedback.                                                |
| `help`                  |         | List the options and the values in effect on stderr.                                                               |
| `threshold=N`           | 400     | How many invocations make a function hot, after its warm-up. Loop iterations count as a fraction of an invocation. |
| `warmup=N`              | 8       | How many invocations a function runs before the interpreter collects feedback for it.                              |
| `sync`                  | off     | Compile on the main thread when a function gets hot, at the same points in every run, instead of on a compile thread. |
| `compile-threads=N`     | 0       | How many threads compile hot functions; 0 starts one per processor core but one, up to 8.                         |
| `callee-boost=N`        | 16      | How many invocations a call from compiled code into a function the interpreter runs counts as; 1 for one.          |
| `inline-budget=N`       | 250     | How many bytecode instructions the inlined callees of one compile may have together (see below).                   |
| `inline-max-size=N`     | 30      | How many bytecode instructions one inlined callee may have (see below).                                            |
| `inline-depth=N`        | 5       | How deeply inlined calls may nest; 0 turns inlining off.                                                           |
| `no-hints`              | off     | Do not keep what the JIT learned about the functions of cached scripts, nor use it when they run again. |

The thresholds are the knobs for tuning: `threshold=0,warmup=0` compiles every function at its first
call (without feedback), and larger values compile less and later.

The limits on inlining count instructions of callees that mostly compute with int32 values by what
they cost (`bytecode::InliningCost`): conversions to int32 values, moves and reads of captured
variables count for nothing, and operations with int32 values for a quarter or half of an
instruction, but every eight instructions for one at least. Callees that got other values than
numbers in their arithmetic count with all of their instructions.

Unless `no-hints` is given, the JIT keeps what it learned about the functions of scripts that the
embedder gives a hint key, as the browser does for scripts in its cache of compiled scripts, in one
table per process (`Libraries/LibJS/Rust/src/jit_hints.rs` and `jit/hints.rs`). A hint is found by
the partition of the HTTP cache, a fingerprint of the script's content, the function's row in the
script and its bytecode length, so the same content compiled again in the same partition finds it.
It says whether the function got code, an 11-bit fingerprint of the feedback that code used,
whether compilation was refused, a compile floor, and up to fourteen exit sites. The fingerprint
describes cache tiers, property offsets, call patterns and observed types. It holds no identities.
The invocation finishing warm-up starts collecting feedback. On the next entry the JIT checks for
a match, then checks at increasing intervals if the feedback differs, up to the regular threshold.
Without warm-up, the first check leaves more than one boosted call's worth of profiling budget,
since entry charges the budget before the body runs. A match, including a collision, only changes
when the compiler takes its snapshot. The compiler still needs the current executable's feedback.

The first code leaves out the speculations that exited
before, and a refused function stays refused. Only a refusal for what the code is, like bytecode the
JIT does not handle, goes into the hint, never one for what happened in a run, like too many
discards. The first code of a function leaves out a bad shape speculation at an exit site from a
hint, whatever the property lookup cache there learned before, and later code speculates there again
once the cache has more shapes than both that first code and the largest failed check in the hint.
The hint keeps the count in the site's feedback byte. With `dump-feedback`, a hint
leaves alone when a function is compiled and whether it is refused. When code compiled early from a
hint is discarded because a speculation failed, the floor rises to 100 invocations after the point
where that code was compiled, but not past the tier-up threshold. A floor past 1016 invocations does
not fit, and then the function is never compiled earlier than without the hint. A function with a floor compiles at the floor,
subject to the regular budget. Each successful install replaces the fingerprint and keeps the floor.

Where an exit met a type, element kind or callee that the feedback keeps, the hint also keeps 8
bits of that feedback, which the next run ORs into its own before the first compile, so that its
first code makes the speculation that a recompile made in the last run. The exit is noted before
the interpreter records what it met, so that observation reaches the hint with the next install,
discard or refusal. A run that ends before one of those leaves the site with the feedback from
before the exit, which keeps the failed speculation out all the same.

A hint leaves out exits at code that had no feedback. The next run may compile the function before
that code runs too, and would then compile it without feedback and never learn better.

Property lookup caches that went megamorphic, of the first 16 of a function, start megamorphic in
the next run when the function got code in the last one. A megamorphic cache makes compiled code
look its entries up instead of speculating on a shape, so it causes no exits, and the hint keeps
these bits through discards.

The table has 8192 entries and allocates 192 KiB when the first hint is written. Each entry
keeps its two latest exit sites. Each set has room for twelve older sites shared by its eight
entries. The last entry written with more than two sites gets that space, so a function that
exits on several paths can remember them across runs without enlarging every entry.
It keeps only hints that change something, and a full set of 8 entries forgets a hint of a function
without code first, then the hint used the longest time ago. Functions look for their hint once
they are done warming up, so cold functions spend nothing on hints. A key can find the hint of
another function, so a function checks a found hint against its bytecode before it uses it, and
forgets one that does not fit before it writes its own. WebContent clears the hints when it clears
the HTTP memory caches of all its threads. Hints are never written to disk, hold no pointers, and
only change when functions are compiled and what their code speculates on, never what a program
computes. `hint-stats` prints what they did at powers of two of the evictions, when a VM goes away,
and after `js` ran a script. WebContent destroys the VM of a dedicated worker when the worker
closes, which prints a report, but keeps its window VM until the process exits, like the `js` REPL
keeps its VM, so those print only at evictions.

Options for debugging the JIT:

| Option               | What it does                                                                                    |
|----------------------|-------------------------------------------------------------------------------------------------|
| `dump-ir`            | Print the IR of every compile.                                                                  |
| `dump-passes`        | Print the IR after building it and after every pass.                                            |
| `dump-asm`           | Print the machine code of every compile.                                                        |
| `dump-feedback`      | Print the interpreter feedback of each function the first time it gets hot, which JIT hints then neither move nor prevent. |
| `verify-ir`          | Check the IR, the register allocation and the lowerings (sections 6 and 7), also in release builds.|
| `log-exits`          | Print every exit from compiled code to the interpreter, and every discard of compiled code.     |
| `hint-stats`         | Print what the JIT hints did in one line, at evictions, when a VM goes away and after `js` ran a script (see above). |
| `perf-map`           | Describe compiled code in `/tmp/perf-<pid>.map` for `perf`.                                     |
| `coverage=DIRECTORY` | Write what compiled code contained and did into `DIRECTORY`, one JSON file per VM.              |

Stress options for testing, which make compiled code take its rarely taken paths. With `sync` and
the same `seed`, a run makes the same random choices every time.

| Option                  | What it does                                                                                                   |
|-------------------------|----------------------------------------------------------------------------------------------------------------|
| `seed=N`                | Seed the random choices of the stress options (1 by default).                                                  |
| `stress-exits[=N]`      | Exit from compiled code at a random one of every N checks (20 if bare); 0 never does.                          |
| `stress-osr`            | Give compiled code an on-stack replacement entry at every loop that ran.                                       |
| `stress-registers`      | Let the register allocator use only the registers of call arguments and results.                               |
| `random-thresholds`     | Give each function a random part of its warm-up and threshold.                                                 |
| `stress-install`        | Install the code of asynchronous compiles after a random number of later tier-up checks.                       |
| `stress-invalidate[=N]` | Invalidate code as if a random dependency stopped holding, at a random one of every N tier-up checks (10 if bare); 0 never does. |

`Tests/LibJS/JIT/modes.py` names the combinations the JIT's test tools run, which compare every mode
with `LIBJS_JIT=off`.

The options are defined in one table, `DEFINITIONS` in `Libraries/LibJS/JIT/Rust/src/options.rs`,
which the parser and `help` both use; a new option goes there and in this section.
