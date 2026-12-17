import defaultValue, { counter, increment, nestedNamespace } from "./imported-bindings-source.mjs";
import * as source from "./imported-bindings-source.mjs";
import { passed as alias } from "./imported-bindings.mjs";

function readImports() {
    return () => [counter, source.counter, typeof counter, defaultValue, nestedNamespace.passed];
}

export const valuesBeforeIncrement = readImports()();
export const incrementThisValue = (() => increment())();
export const valuesAfterIncrement = readImports()();

export const assignmentThrows = (() => {
    try {
        counter = 1;
    } catch (error) {
        return error instanceof TypeError;
    }
    return false;
})();

export function readAlias() {
    return alias;
}

export const readBeforeInitializationThrows = (() => {
    try {
        readAlias();
    } catch (error) {
        return error instanceof ReferenceError;
    }
    return false;
})();

export function evaluateInModule(code) {
    return eval(code);
}

export const errorsBeforeInitialization = ["typeof alias", "alias = false"].map(code => {
    try {
        return evaluateInModule(code);
    } catch (error) {
        return error.name;
    }
});

export const passed = true;
