// hasOwnProperty.call and Array.isArray take the call's slow path for proxies once they exited for one, which runs
// the traps and throws for revoked proxies.

const log = [];
function attempt(f) {
    try {
        return f();
    } catch (error) {
        return error.name;
    }
}

const hasOwnProperty = Object.prototype.hasOwnProperty;
function owns(object, key) {
    return hasOwnProperty.call(object, key);
}
function ownsMethod(object, key) {
    return object.hasOwnProperty(key);
}
function isArray(value) {
    return Array.isArray(value);
}
const loud = new Proxy(
    { a: 1 },
    {
        getOwnPropertyDescriptor(target, key) {
            log.push("gopd " + String(key));
            return Reflect.getOwnPropertyDescriptor(target, key);
        },
    }
);
const throwing = new Proxy(
    {},
    {
        getOwnPropertyDescriptor() {
            throw new RangeError("trap");
        },
    }
);
const revocable = Proxy.revocable([], {});
const revoked = Proxy.revocable({}, {});
revoked.revoke();
const results = [];
for (let i = 0; i < 300; ++i) {
    const plain = i % 3 ? { a: i } : [i];
    results.push(owns(plain, "a"), ownsMethod(plain, "0"), isArray(plain));
    if (i % 50 === 49) {
        results.push(
            owns(loud, "a"),
            owns(loud, "b"),
            attempt(() => owns(throwing, "x"))
        );
        results.push(
            attempt(() => owns(revoked.proxy, "x")),
            attempt(() => ownsMethod(revoked.proxy, "x"))
        );
        results.push(
            isArray(revocable.proxy),
            isArray(loud),
            attempt(() => isArray(revoked.proxy))
        );
    }
}
revocable.revoke();
results.push(
    attempt(() => isArray(revocable.proxy)),
    attempt(() => owns(revocable.proxy, "length"))
);
console.log(results.join());
console.log(log.join());

// Replaced builtins are what the calls call, also once the sites took their slow paths.
const originalIsArray = Array.isArray;
Array.isArray = value => "replaced " + typeof value;
console.log(isArray([]), isArray(loud));
Array.isArray = originalIsArray;
Object.prototype.hasOwnProperty = () => "replaced";
console.log(owns({ a: 1 }, "a"), ownsMethod({ a: 1 }, "a"));
Object.prototype.hasOwnProperty = hasOwnProperty;
console.log(owns({ a: 1 }, "a"), ownsMethod({ a: 1 }, "a"), isArray([]));
