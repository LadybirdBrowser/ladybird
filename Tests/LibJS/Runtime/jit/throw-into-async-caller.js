// A compiled function throws into an async function that runs in the interpreter, which returns a rejected promise.

describe("throwing from compiled code into an async caller", () => {
    let other = null;

    function allocateDeep(depth) {
        const array = [depth];
        return depth ? allocateDeep(depth - 1) + array.length : 0;
    }

    function fail(forgetOther) {
        if (forgetOther) other = null;
        allocateDeep(30);
        throw new Error("failed");
    }

    async function callAsync(callee, mode) {
        const result = callee(mode);
        return result;
    }

    function callFromInterpreter(callee, mode) {
        const promise = callAsync(callee, mode);
        return promise;
    }

    [allocateDeep, fail, callAsync, callFromInterpreter].forEach(jit.neverCompile);

    function makeCompiledFunction() {
        const read = mode => {
            const value = other.y;
            if (mode) fail(mode === 2);
            return value;
        };
        jit.prepare(read);
        other = createRealm().eval("({ x: 1, y: 2 })");
        for (let i = 0; i < 40; ++i) {
            read(0);
            expect(() => read(1)).toThrow(Error);
        }
        expect(jit.compile(read)).toBe(jit.enabled);
        expect(read(0)).toBe(2);
        return read;
    }

    test("a collection while the promise is made", () => {
        for (let i = 0; i < 4; ++i) {
            const read = makeCompiledFunction();
            allocateDeep(80);

            let error = null;
            const promise = collectGarbageOnEveryAllocation(() => callFromInterpreter(read, 2));
            promise.catch(reason => {
                error = reason;
            });
            runQueuedPromiseJobs();
            expect(error.message).toBe("failed");
        }
    });
});
