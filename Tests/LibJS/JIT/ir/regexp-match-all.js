// Calls of RegExp.prototype[@@matchAll] and String.prototype.matchAll call
// their runtime helpers without a native frame.

function matchAlls(r, s) {
    return [r[Symbol.matchAll](s), s.matchAll(r), s.matchAll("b")];
}
jit.prepare(matchAlls);
for (let i = 0; i < 10; ++i) matchAlls(/b/g, "abcb");
jit.compile(matchAlls);

// CHECK-FUNCTION: matchAlls
// CHECK-PASS: graph building
// CHECK: CallIntrinsic RegExpPrototypeSymbolMatchAll ({{v[0-9]+}}, {{v[0-9]+}})
// CHECK: CallIntrinsic StringPrototypeMatchAll ({{v[0-9]+}}, {{v[0-9]+}})
// CHECK: CallIntrinsic StringPrototypeMatchAll ({{v[0-9]+}}, {{[^,]+}})
// CHECK-COUNT-0: CallNative

// And through Function.prototype.call.

function matchAllCalls(r, s) {
    return [RegExp.prototype[Symbol.matchAll].call(r, s), String.prototype.matchAll.call(s, r)];
}
jit.prepare(matchAllCalls);
for (let i = 0; i < 10; ++i) matchAllCalls(/b/g, "abcb");
jit.compile(matchAllCalls);

// CHECK-FUNCTION: matchAllCalls
// CHECK-PASS: graph building
// CHECK: CallIntrinsic RegExpPrototypeSymbolMatchAll ({{v[0-9]+}}, {{v[0-9]+}})
// CHECK: CallIntrinsic StringPrototypeMatchAll ({{v[0-9]+}}, {{v[0-9]+}})
// CHECK-COUNT-0: CallNative

// So do calls of the next method of RegExp String iterators.

function step(iterator) {
    return iterator.next().done;
}
jit.prepare(step);
for (let i = 0; i < 10; ++i) step("abcb".matchAll(/b/g));
jit.compile(step);

// CHECK-FUNCTION: step
// CHECK-PASS: graph building
// CHECK: CallIntrinsic RegExpStringIteratorPrototypeNext ({{v[0-9]+}})
// CHECK-COUNT-0: CallNative

// So does next through Function.prototype.call.

const next = Object.getPrototypeOf("".matchAll(/b/g)).next;
function nextCall(iterator) {
    return next.call(iterator).done;
}
jit.prepare(nextCall);
for (let i = 0; i < 10; ++i) nextCall("abcb".matchAll(/b/g));
jit.compile(nextCall);

// CHECK-FUNCTION: nextCall
// CHECK-PASS: graph building
// CHECK: CallIntrinsic RegExpStringIteratorPrototypeNext ({{v[0-9]+}})
// CHECK-COUNT-0: CallNative

console.log(
    matchAlls(/b/g, "abcb").map(iterator => [...iterator].length),
    step("b".matchAll(/b/g))
);
