test("async generators stay usable after a stack overflow while resuming them", () => {
    // These take different amounts of native stack, so that the overflow happens in many places.
    const callbacks = [
        callback => [0].map(callback),
        callback => Reflect.apply(callback, null, []),
        callback => "a".replace("a", callback),
        callback => [0].forEach(callback),
        callback => JSON.stringify({ toJSON: callback }),
        callback => new Proxy({}, { get: callback }).property,
        callback => [0].reduce(callback, 0),
    ];
    const methods = ["next", "return", "throw"];

    const rounds = 300;
    const triesPerRound = 5;
    const generators = Array.from({ length: rounds * triesPerRound }, () => {
        return (async function* () {
            while (true) {
                try {
                    yield 1;
                } catch {}
            }
        })();
    });
    for (const generator of generators) generator.next();
    runQueuedPromiseJobs();

    let seed = 1;
    const random = limit => {
        seed = (seed * 1103515245 + 12345) % 2147483648;
        return Math.floor((seed / 2147483648) * limit);
    };

    const promises = [];
    for (let round = 0; round < rounds; ++round) {
        const calls = Array.from({ length: 12 }, () => callbacks[random(callbacks.length)]);
        let depth = 0;
        let tries = 0;
        function recurse() {
            try {
                calls[depth++ % calls.length](recurse);
            } catch {}
            if (tries === triesPerRound) return 0;
            const index = round * triesPerRound + tries++;
            try {
                promises[index] = generators[index][methods[index % methods.length]]();
            } catch {}
            return 0;
        }
        recurse();
    }

    for (const promise of promises) promise?.catch(() => {});
    runQueuedPromiseJobs();

    let settled = 0;
    for (const generator of generators) {
        generator.next().then(() => ++settled);
    }
    runQueuedPromiseJobs();
    expect(settled).toBe(generators.length);
});
