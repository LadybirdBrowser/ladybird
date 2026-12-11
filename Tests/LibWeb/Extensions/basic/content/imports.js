// A content script that imports modules of the extension with specifiers relative to its own URL, and tells the window
// that opened the page what they see. It runs in the pages whose path has "imports" in it.
const describe = async specifier => {
    try {
        const module = await import(specifier);
        return `${specifier}: ${module.describe()}`;
    } catch (error) {
        return `${specifier}: ${error.name}`;
    }
};
(async () => {
    const lines = [];
    for (const specifier of ["/war/content-module.mjs", "../war/content-module.mjs", "/content/not-accessible.mjs"])
        lines.push(await describe(specifier));
    window.opener.postMessage({ script: "imports", lines }, "*");
})();
