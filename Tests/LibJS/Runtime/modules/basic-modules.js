// Because you can't easily load modules directly we load them via here and check
// if they passed by checking the result

function validTestModule(filename) {
    if (!filename.endsWith(".mjs") || !filename.startsWith("./")) {
        throw new ExpectationError(`Expected module name to start with './' and end with '.mjs' but got '${filename}'`);
    }
}

function expectModulePassed(filename, options = undefined) {
    validTestModule(filename);

    let moduleLoaded = false;
    let moduleResult = null;
    let thrownError = null;

    import(filename, options)
        .then(result => {
            moduleLoaded = true;
            moduleResult = result;
            expect(moduleResult).toHaveProperty("passed", true);
        })
        .catch(error => {
            thrownError = error;
        });

    runQueuedPromiseJobs();

    if (thrownError) {
        throw thrownError;
    }

    expect(moduleLoaded).toBeTrue();
    return moduleResult;
}

function expectedModuleToThrowSyntaxError(filename, message) {
    validTestModule(filename);

    let moduleLoaded = false;
    let thrownError = null;

    import(filename)
        .then(() => {
            moduleLoaded = true;
        })
        .catch(error => {
            thrownError = error;
        });

    runQueuedPromiseJobs();

    if (thrownError) {
        expect(() => {
            throw thrownError;
        }).toThrowWithMessage(SyntaxError, message);
    } else {
        throw new ExpectationError(
            `Expected module: '${filename}' to fail to load with a syntax error but did not throw.`
        );
    }
}

describe("testing behavior", () => {
    // To ensure the other tests are interpreter correctly we first test the underlying
    // mechanisms so these tests don't use expectModulePassed.

    test("can load a module", () => {
        let passed = false;
        let error = null;

        import("./empty.mjs")
            .then(() => {
                passed = true;
            })
            .catch(err => {
                error = err;
            });

        runQueuedPromiseJobs();
        if (error) throw error;

        expect(passed).toBeTrue();
    });

    test("can load a module twice", () => {
        let passed = false;
        let error = null;

        import("./empty.mjs")
            .then(() => {
                passed = true;
            })
            .catch(err => {
                error = err;
            });

        runQueuedPromiseJobs();
        if (error) throw error;

        expect(passed).toBeTrue();
    });

    test("can retrieve exported value", () => {
        async function getValue(filename) {
            const imported = await import(filename);
            expect(imported).toHaveProperty("passed", true);
        }

        let passed = false;
        let error = null;

        getValue("./single-const-export.mjs")
            .then(obj => {
                passed = true;
            })
            .catch(err => {
                error = err;
            });

        runQueuedPromiseJobs();

        if (error) throw error;

        expect(passed).toBeTrue();
    });

    test("reads the specifier before evaluating the options", () => {
        let specifier = "./empty.mjs";
        let passed = false;
        let error = null;

        import(specifier, ((specifier = "./does-not-exist.mjs"), undefined))
            .then(() => {
                passed = true;
            })
            .catch(err => {
                error = err;
            });

        runQueuedPromiseJobs();
        if (error) throw error;

        expect(passed).toBeTrue();
    });

    test("expectModulePassed works", () => {
        expectModulePassed("./single-const-export.mjs");
    });

    test("can call expectModulePassed with options", () => {
        expectModulePassed("./single-const-export.mjs", { key: "value" });
        expectModulePassed("./single-const-export.mjs", { key1: "value1", key2: "value2" });
    });
});

describe("in- and exports", () => {
    test("variable and lexical declarations", () => {
        const result = expectModulePassed("./basic-export-types.mjs");
        expect(result).not.toHaveProperty("default", null);
        expect(result).toHaveProperty("constValue", 1);
        expect(result).toHaveProperty("letValue", 2);
        expect(result).toHaveProperty("varValue", 3);

        expect(result).toHaveProperty("namedConstValue", 1 + 3);
        expect(result).toHaveProperty("namedLetValue", 2 + 3);
        expect(result).toHaveProperty("namedVarValue", 3 + 3);
    });

    test("for-in can enumerate module namespace objects", () => {
        const result = expectModulePassed("./basic-export-types.mjs");
        const keys = [];
        for (const key in result) {
            keys.push(key);
        }

        expect(keys).toEqual(Object.keys(result));
    });

    test("default exports", () => {
        const result = expectModulePassed("./module-with-default.mjs");
        expect(result).toHaveProperty("defaultValue");
        expect(result.default).toBe(result.defaultValue);
        expect(result.liveValue).toBe("updated");
    });

    test("an import or re-export can have an empty module specifier", () => {
        const result = expectModulePassed("./empty-specifier/index.mjs");
        expect(result.reexported).toBe(42);
    });

    test("can re-export an imported binding as default", () => {
        const result = expectModulePassed("./re-export-imported-binding-as-default.mjs");
        expect(result.default()).toBe("PASS");
    });

    test("declaration exports which can be used in the module it self", () => {
        expectModulePassed("./declarations-tests.mjs");
    });

    test("functions called by the name of an import or declaration get undefined as this", () => {
        expectModulePassed("./call-imported-function.mjs");
    });

    test("var declarations can repeat a name", () => {
        expectModulePassed("./var-redeclaration.mjs");
    });

    test("string '*' is not a full namespace import", () => {
        expectModulePassed("./string-import-names.mjs");
    });

    test("a name after the empty name keeps its meaning in functions", () => {
        expectModulePassed("./empty-string-export-after-functions.mjs");
    });

    test("string module names preserve trailing NULs", () => {
        const result = expectModulePassed("./trailing-nul-export-names.mjs");
        expect(result.a).toBe(1);
        expect(result["a\0"]).toBe(2);
        expect(result["a\0\0"]).toBe(3);
        expect(result.ab).toBe(1);
        expect(result["ab\0"]).toBe(2);
        expect(result["ab\0\0"]).toBe(3);
        expect(result.b).toBe(4);
        expect(result["b\0\0"]).toBe(2);
        expect(result[""]).toBe(1);
        expect(result["\0"]).toBe(2);
        expect(result["\0\0"]).toBe(3);
        expect(result["only\0\0"]).toBe(3);
        expect(result).not.toHaveProperty("only");
        expect(result.readB()).toBe(4);
        expectModulePassed("./trailing-nul-import-names.mjs");
    });

    test("string module names decode escape sequences", () => {
        const result = expectModulePassed("./escaped-export-names.mjs");
        expect(result.A).toBe(1);
        expect(result["C\nD"]).toBe(2);
        expect(result["😀"]).toBe(3);
        expect(result["😀\t"]).toBe(4);
        expect(result.linecontinuation).toBe(5);
        expect(result).not.toHaveProperty("x41");
    });

    test("can combine string and default exports", () => {
        expectModulePassed("./string-import-namespace.mjs");
    });

    test("can re export string names", () => {
        expectModulePassed("./string-import-namespace-indirect.mjs");
    });

    test("re exporting all-but-default does not export a default value", () => {
        expectedModuleToThrowSyntaxError(
            "./indirect-export-without-default.mjs",
            "Invalid or ambiguous export entry 'default'"
        );
    });

    test("can import with (useless) attributes", () => {
        expectModulePassed("./import-with-attributes.mjs");
    });

    test("import and re-export with the same attributes in different orders", () => {
        const module = expectModulePassed("./reordered-import-attributes.mjs");
        expect(module.liveValue).toBe("updated");
        expect(module.defaultValue).toBe(module.other);
        runAfterMovingCollection(() => {
            test("indirect exports survive a moving collection", () => {
                expect(module.liveValue).toBe("updated");
                expect(module.defaultValue).toBe("Well hello importer :^)");
            });
        });
    });

    test("import attribute keys must be unique", () => {
        expectedModuleToThrowSyntaxError("./duplicate-import-attribute-key.mjs", "Duplicate import attribute key");
    });

    test("imported bindings cannot be redeclared", () => {
        expectedModuleToThrowSyntaxError("./import-redeclared-by-let.mjs", "Identifier 'passed' already declared");
        expectedModuleToThrowSyntaxError("./import-redeclared-by-var.mjs", "Identifier 'passed' already declared");
        expectedModuleToThrowSyntaxError("./import-redeclared-by-function.mjs", "Identifier 'passed' already declared");
        expectedModuleToThrowSyntaxError("./import-redeclaring-class.mjs", "Identifier 'passed' already declared");
        expectedModuleToThrowSyntaxError("./duplicate-import-binding.mjs", "Identifier 'passed' already declared");
    });

    test("namespace has expected ordering", () => {
        expectModulePassed("./namespace-order.mjs");
    });

    test("can have multiple star imports even from the same file", () => {
        expectModulePassed("./multiple-star-imports.mjs");
    });

    test("can export namespace via binding", () => {
        expectModulePassed("./re-export-namespace-via-binding.mjs");
    });

    test("can merge matching namespace re-exports", () => {
        expectModulePassed("./namespace-re-export-entry.mjs");
    });

    test("namespace reads see the current values of bindings", () => {
        expectModulePassed("./namespace-live-bindings.mjs");
    });

    test("setting a property of a namespace says why it fails", () => {
        expectModulePassed("./setting-namespace-properties.mjs");
    });

    test("import variable before import statement behaves as undefined and non mutable variable", () => {
        expectModulePassed("./accessing-var-import-before-decl.mjs");
    });

    test("import lexical binding before import statement behaves as initialized but non mutable binding", () => {
        expectModulePassed("./accessing-lex-import-before-decl.mjs");
    });

    test("exporting anonymous function", () => {
        expectModulePassed("./anon-func-decl-default-export.mjs");
    });

    test("can have top level using declarations which trigger at the end of running a module", () => {
        expectModulePassed("./top-level-dispose.mjs");
    });

    test("module evaluation waits for asynchronous disposal before resolving the import", () => {
        let order = null;
        import("./top-level-async-dispose.mjs").then(module => {
            order = module.order;
            order.push("imported");
        });
        runQueuedPromiseJobs();
        expect(order).toEqual(["body", "before await", "queued", "after await", "sync", "imported"]);
    });

    test("default export of parenthesized named class expression", () => {
        expectModulePassed("./default-export-named-class-expression.mjs");
    });

    test("can export default a RegExp", () => {
        const result = expectModulePassed("./default-regexp-export.mjs");
        expect(result.default).toBeInstanceOf(RegExp);
        expect(result.default.toString()).toBe(/foo/.toString());
    });

    test("hoisted var declarations can be exported", () => {
        const result = expectModulePassed("./hoisted-var-export.mjs");
        expect(result.forVar).toBe(1);
        expect(result.ifVar).toBe(2);
        expect(result.blockVar).toBe(3);
        expect(result.doWhileVar).toBe(5);
        expect(result.tryVar).toBe(6);
        expect(result.finallyVar).toBe(8);
        expect(result.switchVar).toBe(9);
        expect(result.labelVar).toBe(10);
        expect(result.multiA).toBe(11);
        expect(result.multiB).toBe(12);
        expect(result.multiC).toBe(13);
    });

    test("importing a non-existent file results in a SyntaxError", () => {
        expectedModuleToThrowSyntaxError("./i-do-no-exist.mjs", "Cannot find/open module");
    });
});

describe("loops", () => {
    test("import and export from own file", () => {
        expectModulePassed("./loop-self.mjs");
    });

    test("entry module can import itself before evaluation", () => {
        evaluateModule("./modules/entry-self-import.mjs");
    });

    test("entry module can dynamically import itself during evaluation", () => {
        evaluateModule("./modules/dynamic-self-import-default-export.mjs");
        expect(globalThis.dynamicSelfImportDefaultExportPassed).toBeTrue();
    });

    test("async parent modules execute in evaluation order", () => {
        expectModulePassed("./async-evaluation-order.mjs");
    });

    test("import something which imports a cycle", () => {
        expectModulePassed("./loop-entry.mjs");
    });
});

describe("failing modules cascade", () => {
    let failingModuleError = "postfix";
    test("importing a file with a SyntaxError results in a SyntaxError", () => {
        expectedModuleToThrowSyntaxError("./failing.mjs", failingModuleError);
    });

    test("importing a file without a syntax error which imports a file with a syntax error fails", () => {
        expectedModuleToThrowSyntaxError("./importing-failing-module.mjs", failingModuleError);
    });

    test("importing a file which re exports a file with a syntax error fails", () => {
        expectedModuleToThrowSyntaxError("./exporting-from-failing.mjs", failingModuleError);
    });

    test("importing a file re exports nothing from a file with a syntax error fails", () => {
        expectedModuleToThrowSyntaxError("./exporting-nothing-from-failing.mjs", failingModuleError);
    });
});

describe("scoping in modules", () => {
    test("functions within functions", () => {
        expectModulePassed("./function-in-function.mjs");
    });

    test("nested functions read and write module-level bindings", () => {
        const result = expectModulePassed("./module-level-bindings.mjs");
        expect(result.valuesBeforeWrite).toEqual([1, 2, 3, "shadowed undefined", "function", undefined]);
        expect(result.valuesAfterWrite).toEqual([11, 22, 3, "shadowed undefined", "function", undefined]);
        expect(result.readBeforeInitializationThrows).toBeTrue();
        expect(result.laterBindingValue).toBe("initialized");
        expect(result.constantAssignmentThrows).toBeTrue();
        expect(result.classValues).toEqual([22, 3, 1]);
        expect(result.importedValues).toEqual([true, "object"]);
        expect(result.bindingsByName).toEqual([11, 22, 3, "function", true, "object"]);
        expect(result.default).toBe("11,22");
    });

    test("nested functions read imported bindings", () => {
        const result = expectModulePassed("./imported-bindings.mjs");
        expect(result.valuesBeforeIncrement).toEqual([0, 0, "number", "default value", true]);
        expect(result.incrementThisValue).toBeUndefined();
        expect(result.valuesAfterIncrement).toEqual([1, 1, "number", "default value", true]);
        expect(result.assignmentThrows).toBeTrue();
        expect(result.readBeforeInitializationThrows).toBeTrue();
        expect(result.readAlias()).toBeTrue();
    });

    test("eval reads live imports by name and cannot assign to them", () => {
        const result = expectModulePassed("./imported-bindings.mjs");
        expect(result.errorsBeforeInitialization).toEqual(["ReferenceError", "TypeError"]);
        const read = result.evaluateInModule("() => [counter, source.counter, nestedNamespace.passed, alias]");
        expect(read()).toEqual([1, 1, true, true]);
        expect(result.evaluateInModule("increment()")).toBeUndefined();
        expect(() => result.evaluateInModule("counter = 10")).toThrow(TypeError);
        expect(() => result.evaluateInModule("source = null")).toThrow(TypeError);
        expect(read()).toEqual([2, 2, true, true]);
    });

    test("module-level bindings stay reachable across top-level await", () => {
        const result = expectModulePassed("./module-level-bindings-with-top-level-await.mjs");
        expect(result.counterAfterAwait).toBe(11);
    });

    test("direct eval at the top level of a module with top-level await is not in a function", () => {
        const result = expectModulePassed("./eval-with-top-level-await.mjs");
        expect(result.errors).toEqual(["SyntaxError", "SyntaxError", "SyntaxError", "SyntaxError"]);
        expect(result.thisValues).toEqual([undefined, undefined]);
    });
});

describe("top-level await", () => {
    test("await continuations interleave with chained promise reactions", () => {
        const result = expectModulePassed("./top-level-await-job-order.mjs");
        const ticksFirst = ["tick 1", "await 1", "tick 2", "await 2", "tick 3", "await 3", "tick 4", "await 4"];
        for (const order of result.ordersAfterAwait) {
            expect(order).toEqual(ticksFirst);
        }
        expect(result.orderBeforeAwait).toEqual([
            "await 1",
            "tick 1",
            "await 2",
            "tick 2",
            "await 3",
            "tick 3",
            "await 4",
            "tick 4",
        ]);
    });

    test("for await at the top level", () => {
        const result = expectModulePassed("./top-level-for-await.mjs");
        expect(result.result).toEqual([1, 2, "a", "b", "closed", "first", "iterator failed", "1x", "2x"]);
    });
});

describe("synchronous throw after an async dependency", () => {
    function importAndCollectError(filename) {
        let thrownError = null;
        let moduleLoaded = false;

        import(filename)
            .then(() => {
                moduleLoaded = true;
            })
            .catch(error => {
                thrownError = error;
            });

        runQueuedPromiseJobs();

        expect(moduleLoaded).toBeFalse();
        return thrownError;
    }

    test("async dependency fulfills after a later dependency threw", () => {
        const error = importAndCollectError("./throw-after-async-dependency.mjs");
        expect(error).toBeInstanceOf(TypeError);
        expect(error.message).toBe("thrown after async dependency");
        expect(globalThis.throwAfterAsyncDependencyLeafDone).toBeTrue();

        expect(importAndCollectError("./throw-after-async-dependency.mjs")).toBe(error);
    });

    test("async dependency rejects after a later dependency threw", () => {
        const error = importAndCollectError("./throw-after-async-dependency-rejecting.mjs");
        expect(error).toBeInstanceOf(TypeError);
        expect(error.message).toBe("thrown after async dependency");

        const leafError = importAndCollectError("./throw-after-async-dependency-rejecting-leaf.mjs");
        expect(leafError).toBeInstanceOf(RangeError);
    });

    test("async dependency fulfills after a cycle member threw", () => {
        const error = importAndCollectError("./throw-after-async-dependency-cycle-entry.mjs");
        expect(error).toBeInstanceOf(TypeError);
        expect(globalThis.throwAfterAsyncDependencyCycleLeafDone).toBeTrue();

        expect(importAndCollectError("./throw-after-async-dependency-cycle-a.mjs")).toBe(error);
        expect(importAndCollectError("./throw-after-async-dependency-cycle-b.mjs")).toBe(error);
    });
});

describe("star export resolution", () => {
    test("eight paths at each of ten successive renames", () => {
        expectModulePassed("./star-many-paths.mjs");
    });

    test("a cycle beside two paths to the same binding", () => {
        expectModulePassed("./star-named.mjs");
    });

    test("a namespace excludes conflicting bindings and default", () => {
        const { namespace } = expectModulePassed("./star-named.mjs");
        expect(Object.keys(namespace)).toEqual(["hidden", "ns", "other", "shared"]);
        expect(namespace.hidden).toBe("local");
        expect(namespace.ns.default).toBe(3);
    });

    test("a cycle of indirect exports has no binding", () => {
        expectedModuleToThrowSyntaxError("./star-indirect-cycle.mjs", "Invalid or ambiguous export entry 'first'");
    });

    test("a default export never follows a star", () => {
        expectedModuleToThrowSyntaxError("./star-default.mjs", "Invalid or ambiguous export entry 'default'");
    });

    test("indirect exports are checked before imports, each in source order", () => {
        expectedModuleToThrowSyntaxError("./star-invalid-export.mjs", "Invalid or ambiguous export entry 'alias'");
        expectedModuleToThrowSyntaxError("./star-ambiguous.mjs", "Invalid or ambiguous export entry 'conflict'");
        expectedModuleToThrowSyntaxError("./star-missing.mjs", "Invalid or ambiguous export entry 'missing'");
    });
});
