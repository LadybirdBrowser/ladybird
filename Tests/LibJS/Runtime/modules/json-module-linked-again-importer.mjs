import json from "./json-module.json" with { type: "json" };
import * as namespace from "./json-module.json" with { type: "json" };

export const values = [json, namespace.default];
