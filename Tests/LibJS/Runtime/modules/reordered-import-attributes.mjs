import { liveValue } from "./module-with-default.mjs" with { key: "one", key2: "two" };
export { defaultValue } from "./module-with-default.mjs" with { key2: "two", key: "one" };
export { passed } from "./single-const-export.mjs" with { key: "one", key2: "two" };
export { liveValue };
export { default as other } from "./module-with-default.mjs" with { key: "two", key2: "one" };
