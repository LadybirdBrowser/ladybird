function matches(pattern, value) {
    return pattern.test(value);
}
jit.prepare(matches);
for (let i = 0; i < 10; ++i) matches(/a/, "a");
jit.compile(matches);

// CHECK-FUNCTION: matches
// CHECK-PASS: graph building
// CHECK: [[RESULT:v[0-9]+]] = CallIntrinsic RegExpPrototypeTest ({{v[0-9]+}}, {{v[0-9]+}})
// CHECK-NEXT: BranchTaggedEquals ([[RESULT]], #empty)
// CHECK-NOT: CallNative

console.log(matches(/b/, "abc"));
