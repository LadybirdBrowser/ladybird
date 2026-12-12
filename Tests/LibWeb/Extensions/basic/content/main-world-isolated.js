// A content script of the extension's own world that runs at document_start in the pages whose path has "main-world"
// in it, before the script of the page's world that comes after it in the manifest.
document.documentElement.dataset.order = `${document.documentElement.dataset.order ?? ""}isolated-start `;
window.isolatedGlobal = "isolated";
