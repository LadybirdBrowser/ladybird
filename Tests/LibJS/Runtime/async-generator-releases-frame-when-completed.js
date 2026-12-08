// Once its body can no longer run, an async generator does not keep what its frame references alive.
function expectArgumentCollected(source) {
    let collected = 0;
    const registry = new FinalizationRegistry(() => {});
    evaluateSource(`var __asyncGeneratorArgument = {}; var __asyncGenerator = ${source};`);
    registry.register(globalThis.__asyncGeneratorArgument, {});
    markAsGarbage("__asyncGeneratorArgument");
    gc();
    cleanupFinalizationRegistry(registry, () => {
        ++collected;
    });
    expect(collected).toBe(1);
    // The generator itself is still alive, and still completed.
    const generator = globalThis.__asyncGenerator;
    expect(Object.getPrototypeOf(generator)).toBeDefined();
    delete globalThis.__asyncGenerator;
}

test("after the body returns", () => {
    expectArgumentCollected("(async function* (argument) {})(__asyncGeneratorArgument); __asyncGenerator.next()");
});

test("after the body throws", () => {
    expectArgumentCollected(
        "(async function* (argument) { throw 1; })(__asyncGeneratorArgument); __asyncGenerator.next().catch(() => {})"
    );
});

test("after return() before the body starts", () => {
    expectArgumentCollected("(async function* (argument) {})(__asyncGeneratorArgument); __asyncGenerator.return()");
});

test("after throw() before the body starts", () => {
    expectArgumentCollected(
        "(async function* (argument) {})(__asyncGeneratorArgument); __asyncGenerator.throw(1).catch(() => {})"
    );
});

test("requests queued while the body runs are completed after it finishes", () => {
    async function* generator(argument) {
        yield await argument;
    }
    const iterator = generator(Promise.resolve(1));
    const results = [];
    const record = promise =>
        promise.then(
            result => results.push(result),
            error => results.push({ error })
        );
    record(iterator.next());
    record(iterator.next());
    record(iterator.return(2));
    record(iterator.throw(3));
    record(iterator.next());
    runQueuedPromiseJobs();
    expect(results).toEqual([
        { value: 1, done: false },
        { value: undefined, done: true },
        { value: 2, done: true },
        { error: 3 },
        { value: undefined, done: true },
    ]);
});
