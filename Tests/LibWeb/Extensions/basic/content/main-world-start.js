// A content script of the page's world that runs at document_start, which shares its globals with the page and gets
// nothing of the extension.
document.documentElement.dataset.order += "main-start ";
window.mainWorldGlobal = "set by the main world";
window.mainWorldSaw = `browser ${typeof browser}, chrome keys [${Object.keys(globalThis.chrome ?? {})}], isolated global ${typeof isolatedGlobal}`;
