import json from "./json-module.json" with { type: "json" };
import * as namespace from "./json-module.json" with { type: "json" };

// This links the JSON module again, but does not evaluate it again.
let error;
try {
    await import("./json-module-linked-again-failing.mjs");
} catch (e) {
    error = e;
}
if (!(error instanceof SyntaxError)) throw new Error("expected the import to fail");

const valuesAfterFailure = [json, namespace.default];
const { values: valuesOfImporter } = await import("./json-module-linked-again-importer.mjs");
export const values = [...valuesAfterFailure, ...valuesOfImporter, json, namespace.default];
