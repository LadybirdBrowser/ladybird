// A module that content scripts import, which tells in which world it runs.
export function describe() {
    return `API ${typeof browser}, content script value ${window.contentScriptValue}, URL ${import.meta.url.endsWith("/war/content-module.mjs")}`;
}
