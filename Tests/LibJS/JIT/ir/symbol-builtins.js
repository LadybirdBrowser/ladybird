// Symbol(description) and Symbol.prototype.toString call the runtime
// helpers of the builtins, without a native frame.

function make(description) {
    return Symbol(description).toString();
}
jit.prepare(make);
for (let i = 0; i < 10; ++i) make("a");
jit.compile(make);

// CHECK-FUNCTION: make
// CHECK-PASS: graph building
// CHECK: CallIntrinsic SymbolConstructor (#undefined, {{v[0-9]+}})
// CHECK: CallIntrinsic SymbolPrototypeToString
// CHECK-COUNT-0: CallNative

function makeAbsent() {
    return Symbol();
}
jit.prepare(makeAbsent);
for (let i = 0; i < 10; ++i) makeAbsent();
jit.compile(makeAbsent);

// CHECK-FUNCTION: makeAbsent
// CHECK-PASS: graph building
// CHECK: CallIntrinsic SymbolConstructor (#undefined, #empty)
// CHECK-COUNT-0: CallNative

console.log(make("b"), makeAbsent().toString());
