// These run as strict mode scripts, whose global-looking assignment targets are resolved before the right-hand side
// is evaluated.
function runStrictScript(source) {
    return new Function(`"use strict"; ${source}`)();
}

test("assignments to declared globals", () => {
    globalThis.strictGlobalCounter = 0;
    runStrictScript("for (let i = 0; i < 10; ++i) strictGlobalCounter = strictGlobalCounter + 1;");
    expect(globalThis.strictGlobalCounter).toBe(10);
    delete globalThis.strictGlobalCounter;
});

test("assignments to unresolvable references that the right-hand side creates", () => {
    delete globalThis.strictGlobalLater;
    runStrictScript("strictGlobalLater = (globalThis.strictGlobalLater = 1, 2);");
    expect(globalThis.strictGlobalLater).toBe(2);

    delete globalThis.strictGlobalLater;
    (() => {
        "use strict";
        strictGlobalLater = ((globalThis.strictGlobalLater = 3), 4);
    })();
    expect(globalThis.strictGlobalLater).toBe(4);

    delete globalThis.strictGlobalLater;
    expect(() => runStrictScript("strictGlobalLater = 5;")).toThrowWithMessage(
        ReferenceError,
        "'strictGlobalLater' is not defined"
    );
    expect(() => {
        "use strict";
        strictGlobalLater = 6;
    }).toThrowWithMessage(ReferenceError, "'strictGlobalLater' is not defined");
    expect(globalThis.strictGlobalLater).toBeUndefined();
});

test("assignments to unresolvable references that appear on a with object", () => {
    let appeared = false;
    const scope = new Proxy({}, { has: (target, key) => key === "strictWithLater" && appeared });
    const runInWith = new Function(
        "scope",
        "appear",
        'with (scope) { (function () { "use strict"; strictWithLater = (appear(), 1); })(); }'
    );
    expect(() => runInWith(scope, () => (appeared = true))).toThrowWithMessage(
        ReferenceError,
        "'strictWithLater' is not defined"
    );
    expect(globalThis.strictWithLater).toBeUndefined();
});

test("bindings deleted by the right-hand side", () => {
    globalThis.strictGlobalDeleted = 1;
    expect(() =>
        runStrictScript("strictGlobalDeleted = (delete globalThis.strictGlobalDeleted, 2);")
    ).toThrowWithMessage(ReferenceError, "'strictGlobalDeleted' is not defined");
    expect(globalThis.strictGlobalDeleted).toBeUndefined();
});

test("read-only and accessor globals", () => {
    Object.defineProperty(globalThis, "strictGlobalReadOnly", { value: 1, writable: false, configurable: true });
    expect(() => runStrictScript("strictGlobalReadOnly = 2;")).toThrow(TypeError);
    delete globalThis.strictGlobalReadOnly;

    let stored;
    Object.defineProperty(globalThis, "strictGlobalAccessor", {
        set(value) {
            stored = value;
        },
        configurable: true,
    });
    runStrictScript("strictGlobalAccessor = 3; strictGlobalAccessor = 4;");
    expect(stored).toBe(4);
    delete globalThis.strictGlobalAccessor;
});
<<<<<<< HEAD
=======

test("compound assignments and updates of unresolvable references throw before the right-hand side", () => {
    "use strict";
    const originalPrototype = Object.getPrototypeOf(globalThis);
    let rightHandSideEvaluations = 0;
    const rightHandSide = () => {
        ++rightHandSideEvaluations;
        return 1;
    };
    // NB: Unlike the body of a Function constructor, these reach globals directly.
    const readModifyWrites = [
        () => (strictGlobalAppearing ??= rightHandSide()),
        () => (strictGlobalAppearing ||= rightHandSide()),
        () => (strictGlobalAppearing &&= rightHandSide()),
        () => (strictGlobalAppearing += rightHandSide()),
        () => strictGlobalAppearing++,
        () => --strictGlobalAppearing,
    ];
    // The binding is missing whenever it is looked for, but looking for it makes it appear.
    Object.setPrototypeOf(
        globalThis,
        new Proxy(originalPrototype, {
            has(target, key) {
                if (key === "strictGlobalAppearing") {
                    Object.defineProperty(globalThis, key, { value: 2, writable: true, configurable: true });
                    return false;
                }
                return Reflect.has(target, key);
            },
        })
    );
    try {
        for (const readModifyWrite of readModifyWrites) {
            delete globalThis.strictGlobalAppearing;
            expect(readModifyWrite).toThrowWithMessage(ReferenceError, "'strictGlobalAppearing' is not defined");
        }
    } finally {
        Object.setPrototypeOf(globalThis, originalPrototype);
        delete globalThis.strictGlobalAppearing;
    }
    expect(rightHandSideEvaluations).toBe(0);
});

test("compound assignments to bindings deleted by the right-hand side", () => {
    globalThis.strictGlobalCompound = 1;
    expect(() =>
        runStrictScript("strictGlobalCompound += (delete globalThis.strictGlobalCompound, 1);")
    ).toThrowWithMessage(ReferenceError, "'strictGlobalCompound' is not defined");
    expect(globalThis.strictGlobalCompound).toBeUndefined();

    globalThis.strictGlobalCompound = null;
    expect(runStrictScript("return strictGlobalCompound ??= 3;")).toBe(3);
    expect(runStrictScript("return strictGlobalCompound++;")).toBe(3);
    expect(globalThis.strictGlobalCompound).toBe(4);
    delete globalThis.strictGlobalCompound;
});

test("var declarations of globals that are missing before the initializer", () => {
    // NB: Declaring the var leaves a configurable property of the global object as it is, so it can be deleted.
    globalThis.strictGlobalDeclared = 0;
    evaluateSource(
        '"use strict"; delete globalThis.strictGlobalDeclared; var strictGlobalDeclared = (globalThis.strictGlobalDeclared = 1, 2);'
    );
    expect(globalThis.strictGlobalDeclared).toBe(2);

    expect(() =>
        evaluateSource('"use strict"; delete globalThis.strictGlobalDeclared; var strictGlobalDeclared = 3;')
    ).toThrowWithMessage(ReferenceError, "'strictGlobalDeclared' is not defined");
    expect(globalThis.strictGlobalDeclared).toBeUndefined();
});
>>>>>>> b04cc3b2 (LibJS: Allow strict assignments to globals that their value creates)
