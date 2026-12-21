// Calls of the symbol methods of RegExp.prototype call their runtime helpers
// without a native frame.

function symbols(r, s) {
    return r[Symbol.search](s) + r[Symbol.replace](s, "-") + r[Symbol.split](s).length + r[Symbol.match](s).length;
}
jit.prepare(symbols);
for (let i = 0; i < 10; ++i) symbols(/b/g, "abcb");
jit.compile(symbols);

// CHECK-FUNCTION: symbols
// CHECK-PASS: graph building
// CHECK: CallIntrinsic RegExpPrototypeSymbolSearch ({{v[0-9]+}}, {{v[0-9]+}})
// CHECK: CallIntrinsic RegExpPrototypeSymbolReplace ({{v[0-9]+}}, {{v[0-9]+}}, {{[^,]+}})
// CHECK: CallIntrinsic RegExpPrototypeSymbolSplit ({{v[0-9]+}}, {{v[0-9]+}}, #empty)
// CHECK: CallIntrinsic RegExpPrototypeSymbolMatch ({{v[0-9]+}}, {{v[0-9]+}})
// CHECK-NOT: CallNative

// So do calls of the symbol methods through Function.prototype.call, as the
// program tests make them.

const P = RegExp.prototype;
function symbolCalls(r, s) {
    return [
        P[Symbol.match].call(r, s),
        P[Symbol.search].call(r, s),
        P[Symbol.replace].call(r, s, "-"),
        P[Symbol.split].call(r, s, 2),
    ];
}
jit.prepare(symbolCalls);
for (let i = 0; i < 10; ++i) symbolCalls(/b/g, "abcb");
jit.compile(symbolCalls);

// CHECK-FUNCTION: symbolCalls
// CHECK-PASS: graph building
// CHECK: CallIntrinsic RegExpPrototypeSymbolMatch ({{v[0-9]+}}, {{v[0-9]+}})
// CHECK: CallIntrinsic RegExpPrototypeSymbolSearch ({{v[0-9]+}}, {{v[0-9]+}})
// CHECK: CallIntrinsic RegExpPrototypeSymbolReplace ({{v[0-9]+}}, {{v[0-9]+}}, {{[^,]+}})
// CHECK: CallIntrinsic RegExpPrototypeSymbolSplit ({{v[0-9]+}}, {{v[0-9]+}}, {{[^,]+}})
// CHECK-NOT: CallNative

console.log(symbols(/b/g, "abcb"));
