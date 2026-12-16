describe("basic behavior", () => {
    test("can import json modules (with import function)", () => {
        let passed = false;
        let error = null;
        let result = null;

        import("./json-module.json", { with: { type: "json" } })
            .then(jsonObj => {
                passed = true;
                result = jsonObj;
            })
            .catch(err => {
                error = err;
            });

        runQueuedPromiseJobs();

        if (error) throw error;

        console.log(JSON.stringify(result));
        expect(passed).toBeTrue();

        expect(result).not.toBeNull();
        expect(result).not.toBeUndefined();

        const jsonResult = result.default;
        expect(jsonResult).not.toBeNull();
        expect(jsonResult).not.toBeUndefined();

        expect(jsonResult).toHaveProperty("value", "value");
        expect(jsonResult).toHaveProperty("array", [1, 2, 3]);
        expect(jsonResult).toHaveProperty("map", { innerValue: "innerValue" });
    });

    test("can import json modules (with import statement)", () => {
        let passed = false;
        let error = null;
        let result = null;

        import("./json-module.mjs")
            .then(jsonObj => {
                passed = true;
                result = jsonObj;
            })
            .catch(err => {
                error = err;
            });

        runQueuedPromiseJobs();

        if (error) throw error;

        console.log(JSON.stringify(result));
        expect(passed).toBeTrue();

        expect(result).not.toBeNull();
        expect(result).not.toBeUndefined();

        const jsonResult = result.default;
        expect(jsonResult).not.toBeNull();
        expect(jsonResult).not.toBeUndefined();

        expect(jsonResult).toHaveProperty("value", "value");
        expect(jsonResult).toHaveProperty("array", [1, 2, 3]);
        expect(jsonResult).toHaveProperty("map", { innerValue: "innerValue" });
    });

    test("json modules keep their value when other modules import them", () => {
        let error = null;
        let result = null;

        import("./json-module-linked-again.mjs")
            .then(module => {
                result = module;
            })
            .catch(err => {
                error = err;
            });

        runQueuedPromiseJobs();

        if (error) throw error;

        expect(result).not.toBeNull();
        expect(result.values).toHaveLength(6);
        for (const value of result.values) {
            expect(value).toBe(result.values[0]);
            expect(value).toHaveProperty("value", "value");
        }
    });
});
