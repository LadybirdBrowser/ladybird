import * as self from "./setting-namespace-properties.mjs";

function expectError(name, message) {
    let error;
    try {
        self[name] = 1;
    } catch (e) {
        error = e;
    }
    if (!(error instanceof TypeError)) throw new Error(`Setting ${String(name)} did not throw a TypeError`);
    if (error.message !== message) throw new Error(`Expected "${message}", got "${error.message}"`);
}

export let exported = 1;
export { exported as "Symbol(exported)" };
expectError("exported", "Cannot set read-only property 'exported' of [object ModuleNamespaceObject]");
expectError("missing", "Cannot set property 'missing' of [object ModuleNamespaceObject]");
expectError("Symbol(exported)", "Cannot set read-only property 'Symbol(exported)' of [object ModuleNamespaceObject]");
expectError(Symbol("exported"), "Cannot set property 'Symbol(exported)' of [object ModuleNamespaceObject]");

export const passed = true;
