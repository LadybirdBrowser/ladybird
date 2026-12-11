// A module script, which only runs as one: it imports another module, and has import.meta.
import { importedValue } from "./imported.js";

let popupRan = false;

browser.runtime.onMessage.addListener(message => {
    if (message === "popup ran") {
        popupRan = true;
        return Promise.resolve();
    }
    if (message === "background")
        return Promise.resolve({ importedValue, hasImportMeta: typeof import.meta.url === "string", popupRan });
});
