import { value } from "./imported-by-module.mjs";
postMessage(`${self.origin} ${value}`);
