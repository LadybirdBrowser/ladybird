export const value = "imported " + (await import("./imported-by-module.mjs")).value;
