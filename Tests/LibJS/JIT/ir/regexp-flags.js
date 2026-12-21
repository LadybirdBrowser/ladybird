// Reads of the flags of RegExp objects through the getters of
// RegExp.prototype call the runtime helper of the getter, without a native
// frame. The helpers are lookups, which can leave loops that call nothing.

function flags(r) {
    return r.global + r.sticky;
}
jit.prepare(flags);
for (let i = 0; i < 10; ++i) flags(i % 2 ? /a/g : /b/y);
jit.compile(flags);

// CHECK-FUNCTION: flags
// CHECK-PASS: graph building
// CHECK: CallIntrinsic RegExpPrototypeFlag(Global) ({{v[0-9]+}})
// CHECK: CallIntrinsic RegExpPrototypeFlag(Sticky) ({{v[0-9]+}})
// CHECK-COUNT-0: CallNativeAccessor

function countIfGlobal(r, n) {
    let count = 0;
    for (let i = 0; i < n; ++i) if (r.global) ++count;
    return count;
}
jit.prepare(countIfGlobal);
for (let i = 0; i < 10; ++i) countIfGlobal(/a/g, 3);
jit.compile(countIfGlobal);

// CHECK-FUNCTION: countIfGlobal
// CHECK-PASS: loop invariant code motion
// CHECK: CallIntrinsic RegExpPrototypeFlag(Global)
// CHECK: loop:
// CHECK-NOT: CallIntrinsic RegExpPrototypeFlag
// CHECK: Return

console.log(flags(/a/gy), countIfGlobal(/a/g, 5));
