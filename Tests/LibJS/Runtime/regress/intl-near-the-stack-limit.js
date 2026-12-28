// https://github.com/LadybirdBrowser/ladybird/issues/15779
test("Intl operations near the stack limit throw a catchable error", () => {
    function compare() {
        try {
            compare();
        } catch (e) {}
        "ß".localeCompare("a");
    }
    function format() {
        try {
            format();
        } catch (e) {}
        new Intl.DateTimeFormat().format();
    }
    function formatToParts() {
        try {
            formatToParts();
        } catch (e) {}
        new Intl.DateTimeFormat().formatToParts();
    }
    expect(compare).not.toThrow();
    expect(format).not.toThrow();
    expect(formatToParts).not.toThrow();
});

// https://github.com/LadybirdBrowser/ladybird/issues/20678
test("Intl.DurationFormat operations near the stack limit throw a catchable error", () => {
    // Frames of several sizes make the stack run out at many different points of the operation.
    const callers = [
        callback => [0].forEach(callback),
        callback => Reflect.apply(callback, null, []),
        callback => "x".replace("x", callback),
        callback => [1, 2].sort(callback),
        callback => JSON.stringify({ toJSON: callback }),
    ];
    function runNearTheStackLimit(operation) {
        for (let seed = 0; seed < 20; ++seed) {
            let depth = 0;
            let successes = 0;
            function recurse() {
                const level = depth++;
                try {
                    callers[(level * level + seed * level) % callers.length](recurse);
                } catch (e) {}
                if (successes >= 20) return;
                try {
                    operation();
                    ++successes;
                } catch (e) {}
            }
            recurse();
            expect(successes).toBe(20);
        }
    }

    const digital = new Intl.DurationFormat("en", { style: "digital" });
    const duration = new Temporal.Duration(1, 0, 0, 0, 1);
    runNearTheStackLimit(() => new Intl.DurationFormat("en").format({ years: -14 }));
    runNearTheStackLimit(() => digital.formatToParts({ hours: 1, minutes: 2, seconds: 3 }));
    runNearTheStackLimit(() => duration.toLocaleString("en"));
});
