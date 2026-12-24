import { shared, hidden, ns } from "./star-join.mjs";
import * as source from "./star-source.mjs";

export * as namespace from "./star-cycle.mjs";
export const passed = shared === 1 && hidden === "local" && ns === source;
