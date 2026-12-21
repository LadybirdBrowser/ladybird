// `new RegExp(pattern, flags)` of a string pattern calls the runtime helper
// that makes the RegExp object, without a native frame.

function make(p, f) {
    return new RegExp(p, f).lastIndex + new RegExp(p).lastIndex;
}
jit.prepare(make);
for (let i = 0; i < 10; ++i) make("a", "g");
jit.compile(make);

// CHECK-FUNCTION: make
// CHECK-PASS: graph building
// CHECK: CallIntrinsic NewRegExpObject ({{[^,]+}}, {{v[0-9]+}}, {{v[0-9]+}})
// CHECK: CallIntrinsic NewRegExpObject ({{[^,]+}}, {{v[0-9]+}}, #empty)
// CHECK-COUNT-0: CallNative

// So do calls of RegExp with a string pattern.

function call(p, f) {
    return RegExp(p, f).lastIndex + RegExp(p).lastIndex;
}
jit.prepare(call);
for (let i = 0; i < 10; ++i) call("a", "g");
jit.compile(call);

// CHECK-FUNCTION: call
// CHECK-PASS: graph building
// CHECK: CallIntrinsic RegExpConstructor ({{[^,]+}}, {{v[0-9]+}}, {{v[0-9]+}})
// CHECK: CallIntrinsic RegExpConstructor ({{[^,]+}}, {{v[0-9]+}}, #empty)
// CHECK-COUNT-0: CallNative

console.log(make("a", "g"), call("a", "g"));
