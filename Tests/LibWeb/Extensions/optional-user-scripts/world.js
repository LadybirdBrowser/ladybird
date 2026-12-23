const report = result => parent.postMessage(result, "*");
const permission = { permissions: ["userScripts"] };
const token = location.hash.slice(1);
const common = { includeGlobs: [`*://${token}.*`], allFrames: true };
addEventListener("click", async () => {
    try {
        await chrome.permissions.request(permission);
        await chrome.userScripts.unregister();
        await chrome.userScripts.register([
            { ...common, id: "start", runAt: "document_start", js: [{ code: "var sharedValue = 17;" }] },
            { ...common, id: "end", runAt: "document_end", js: [{ file: "end.js" }] },
        ]);
        report("registered");
    } catch (error) {
        report(String(error));
    }
});
addEventListener("message", async event => {
    if (event.source !== parent) return;
    if (event.data === "remove") {
        await browser.permissions.remove(permission);
        report("revoked " + typeof browser.userScripts);
    } else {
        await browser.userScripts.configureWorld({ csp: event.data });
        report("configured");
    }
});
report("ready");
