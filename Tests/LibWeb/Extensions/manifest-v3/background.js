// A module script, which only runs as one: it imports another module, and has import.meta.
import { importedValue } from "./imported.js";

browser.runtime.onMessage.addListener(message => {
    if (message === "background")
        return Promise.resolve({ importedValue, hasImportMeta: typeof import.meta.url === "string" });
});
