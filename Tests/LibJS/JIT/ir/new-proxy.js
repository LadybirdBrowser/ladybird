// `new Proxy(target, handler)` of the Proxy constructor makes the proxy through a runtime helper, without a native
// frame: ProxyCreate runs no code.

const handler = {};
function makeProxies(n) {
    let count = 0;
    for (let i = 0; i < n; ++i) if (new Proxy({ y: i }, handler).y === i) ++count;
    return count;
}
jit.prepare(makeProxies);
makeProxies(30);
jit.compile(makeProxies);
if (makeProxies(3) !== 3) throw new Error("wrong count");

// CHECK-FUNCTION: makeProxies
// CHECK-PASS: frame initialization
// CHECK: CallIntrinsic NewProxy
