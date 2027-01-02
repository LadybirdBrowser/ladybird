// Compiled code while a debugger is attached: it keeps running, execution pauses at debugger statements, and the
// debugger sees the variables of the frames that compiled code runs, also of inlined calls.

describe("compiled code with a debugger", () => {
    function pause() {
        debugger;
    }
    function nothing() {}
    for (const f of [pause, nothing]) jit.neverCompile(f);

    function inner(value, action) {
        let object = { value };
        let half = value / 2;
        action();
        return object.value + half;
    }
    function outer(count, action) {
        let sum = 0;
        let box = [count];
        for (let i = 0; i < count; ++i) {
            let result = inner(i, action);
            sum += result;
        }
        return sum + box.length;
    }

    function compileAll() {
        for (const f of [outer, inner]) jit.prepare(f);
        for (let i = 0; i < 20; ++i) {
            outer(3, nothing);
            outer(3, () => 1);
        }
        for (const f of [inner, outer]) jit.compile(f);
        if (!jit.forcesDiscards) expect(jit.isCompiled(outer)).toBe(jit.enabled);
    }

    function withDebugger(onPause, body) {
        jit.attachDebugger(onPause);
        try {
            return body();
        } finally {
            jit.detachDebugger();
        }
    }

    function checkPause(frames, count, i, sum) {
        expect(frames.slice(0, 3).map(frame => frame.function)).toEqual(["pause", "inner", "outer"]);
        expect(frames[1].variables.object).toEqual({ value: i });
        expect(frames[1].variables.half).toBe(i / 2);
        expect(frames[2].variables.count).toBe(count);
        expect(frames[2].variables.sum).toBe(sum);
        expect(frames[2].variables.box).toEqual([count]);
        expect(frames[2].variables.i).toBe(i);
    }

    test("frames of compiled code show their variables", () => {
        const pauses = [];
        const result = withDebugger(
            frames => pauses.push(frames),
            () => {
                compileAll();
                return outer(4, pause);
            }
        );
        expect(result).toBe(10);
        expect(pauses).toHaveLength(4);
        [0, 0, 1.5, 4.5].forEach((sum, i) => checkPause(pauses[i], 4, i, sum));
    });

    test("compiled code sees what the debugger did to its objects", () => {
        const result = withDebugger(
            frames => {
                frames[1].variables.object.value = 100;
                gc();
            },
            () => {
                compileAll();
                return outer(4, pause);
            }
        );
        expect(result).toBe(404);
    });

    test("attaching and detaching while compiled code runs", () => {
        compileAll();
        const pauses = [];
        const actions = [
            pause,
            () => jit.attachDebugger(frames => pauses.push(frames)),
            pause,
            () => jit.detachDebugger(),
            pause,
            () => jit.attachDebugger(frames => pauses.push(frames)),
            pause,
        ];
        let next = 0;
        const act = () => actions[next++]();
        jit.neverCompile(act);
        try {
            expect(outer(7, act)).toBe(32.5);
        } finally {
            jit.detachDebugger();
        }
        expect(pauses.map(frames => frames.slice(0, 4).map(frame => frame.function))).toEqual([
            ["pause", "act", "inner", "outer"],
            ["pause", "act", "inner", "outer"],
        ]);
        expect(outer(4, pause)).toBe(10);
    });

    test("debugger statements in compiled code", () => {
        function hot(count, pauseAt) {
            let sum = 0;
            for (let i = 0; i < count; ++i) {
                if (i === pauseAt) debugger;
                sum += i;
            }
            return sum;
        }
        const pauses = [];
        withDebugger(
            frames => pauses.push(frames[0].variables),
            () => {
                jit.prepare(hot);
                for (let i = 0; i < 20; ++i) hot(10, 5);
                expect(pauses).toHaveLength(20);
                jit.compile(hot);
                expect(hot(100, 60)).toBe(4950);
                if (!jit.forcesDiscards) expect(jit.isCompiled(hot)).toBe(jit.enabled);
            }
        );
        expect(pauses.at(-1)).toEqual({ count: 100, pauseAt: 60, sum: 1770, i: 60 });
    });

    // Runs `body` with a debugger that evaluates the next of `evaluations` at each pause, and returns its result and the
    // variables of the frame that each was evaluated in.
    function evaluateAtPauses(hot, warmUp, body, ...evaluations) {
        const variables = [];
        const result = withDebugger(
            frames => {
                const evaluation = evaluations.shift();
                variables.push(frames[evaluation[0]].variables);
                return [evaluation];
            },
            () => {
                jit.prepare(hot);
                for (let i = 0; i < 50; ++i) warmUp();
                jit.compile(hot);
                if (!jit.forcesDiscards) expect(jit.isCompiled(hot)).toBe(jit.enabled);
                return body();
            }
        );
        expect(evaluations).toHaveLength(0);
        return { result, variables };
    }

    const quiet = { valueOf: () => 1 };
    const pausing = {
        valueOf() {
            debugger;
            return 1;
        },
    };

    // Compiled code that converts this to a number calls its valueOf() through the runtime, which is never inlined, so
    // that code compiled while that does nothing keeps running while it pauses.
    let whenCalled = nothing;
    const callOut = {
        valueOf() {
            whenCalled();
            return 0;
        },
    };
    function calling(act, body) {
        whenCalled = act;
        try {
            return body();
        } finally {
            whenCalled = nothing;
        }
    }

    test("assigned values survive collections", () => {
        function hot() {
            let a = { value: 0 };
            let b = { value: 0 };
            let c = { value: 0 };
            let d = { value: 0 };
            +callOut;
            return [a, b, c, d];
        }
        // NB: Overwrites what the debugger left on the native stack, which also keeps objects alive.
        function useNativeStack(depth) {
            if (depth > 0) Reflect.apply(useNativeStack, undefined, [depth - 1]);
        }
        const others = [];
        function act() {
            // NB: The first assignments discard the code. The second ones come after a collection, so the next one only
            //     sees them if they are recorded.
            pause();
            gc();
            pause();
            useNativeStack(60);
            gcYoung();
            // NB: These take the memory of objects that the collection freed.
            for (let i = 0; i < 20000; ++i) others.push({ value: [-i] });
        }
        for (const f of [useNativeStack, act]) jit.neverCompile(f);
        const assignments = value => `[a, b, c, d] = [1, 2, 3, 4].map(i => ({ value: [i, ${value}] }))`;
        const { result } = evaluateAtPauses(
            hot,
            () => hot(),
            () => calling(act, () => hot()),
            [3, assignments(1)],
            [3, assignments(2)]
        );
        expect(result.map(object => object.value)).toEqual([
            [1, 2],
            [2, 2],
            [3, 2],
            [4, 2],
        ]);
    });

    test("operands that an instruction reads and writes", () => {
        function hot(object) {
            let value = object;
            value++;
            return value;
        }
        const { result, variables } = evaluateAtPauses(
            hot,
            () => hot(quiet),
            () => hot(pausing),
            [1, "0"]
        );
        expect(result).toBe(2);
        expect(variables[0].value).toBe(pausing);
    });

    test("operands that an instruction reads and writes in an inlined call", () => {
        function inlined(object) {
            let value = object;
            value++;
            let copy = value;
            return copy;
        }
        function hot(object) {
            return inlined(object) + 1;
        }
        jit.prepare(inlined);
        const { result, variables } = evaluateAtPauses(
            hot,
            () => hot(quiet),
            () => hot(pausing),
            [1, "0"]
        );
        expect(result).toBe(3);
        expect(variables[0].value).toBe(pausing);
    });

    test("an instruction overwrites what the debugger assigned to its outputs", () => {
        function hot(object) {
            let value = object;
            let old = value++;
            return [old, value];
        }
        const { result } = evaluateAtPauses(
            hot,
            () => hot(quiet),
            () => hot(pausing),
            [1, "value = 100, old = 200"]
        );
        expect(result).toEqual([1, 2]);

        function catching(object) {
            let value = object;
            let other = 0;
            try {
                value++;
            } catch {
                return [value, other];
            }
        }
        const throwing = {
            valueOf() {
                debugger;
                throw 1;
            },
        };
        expect(
            evaluateAtPauses(
                catching,
                () => catching(quiet),
                () => catching(throwing),
                [1, "value = 100, other = 200"]
            ).result
        ).toEqual([throwing, 200]);
    });

    test("changes to an arguments object that the code never created", () => {
        function sloppy(parameter) {
            let object = arguments;
            +callOut;
            return object[0];
        }
        function strict(parameter) {
            "use strict";
            let object = arguments;
            +callOut;
            +callOut;
            return object[0] + parameter;
        }
        const first = evaluateAtPauses(
            sloppy,
            () => sloppy(1),
            () => calling(pause, () => sloppy(1)),
            [2, "object[0] = 5"]
        );
        expect(first.result).toBe(5);
        const second = evaluateAtPauses(
            strict,
            () => strict(1),
            () => calling(pause, () => strict(1)),
            [2, "object[0] = 5"],
            [2, "parameter = object[0] * 2"]
        );
        expect(second.result).toBe(15);

        function caller() {
            return strict(1) + 1;
        }
        jit.prepare(strict);
        const third = evaluateAtPauses(
            caller,
            () => caller(),
            () => calling(pause, () => caller()),
            [2, "object[0] = 5"],
            [2, "0"]
        );
        expect(third.result).toBe(7);
    });
});
