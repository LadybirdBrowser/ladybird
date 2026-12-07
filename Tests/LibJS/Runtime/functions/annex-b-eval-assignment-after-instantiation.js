// NB: A global cannot become extensible again, so the evals run once and every repeat of the test checks what they saw.
const annexProbeCalls = (() => {
    const calls = [];
    Object.defineProperty(Object.getPrototypeOf(globalThis), "annexProbe", {
        configurable: true,
        set(value) {
            calls.push(typeof value);
        },
    });
    try {
        (0, eval)(`
            delete globalThis.annexProbe;
            Object.preventExtensions(globalThis);
            { function annexProbe() {} }
        `);
        const afterFirstEval = [...calls];
        (0, eval)("{ function annexProbe() {} }");
        return { afterFirstEval, afterSecondEval: [...calls] };
    } finally {
        delete Object.getPrototypeOf(globalThis).annexProbe;
    }
})();

test("an eval block function keeps the assignment enabled at declaration instantiation", () => {
    expect(annexProbeCalls.afterFirstEval).toEqual(["function"]);
    // A second eval starts with a non-extensible global, so this assignment is disabled.
    expect(annexProbeCalls.afterSecondEval).toEqual(["function"]);
});
