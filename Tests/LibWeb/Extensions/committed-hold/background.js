// Acts on the commit of each navigation of the test that loaded this copy of the extension, as its path asks: injects a
// script at document_start into the frame, from code or from a file, removes the frame from its parent, has the parent
// open the frame's document and write into it, or reloads the extension. A listener added first throws for the paths
// that ask for it.
browser.webNavigation.onCommitted.addListener(
    details => {
        if (new URL(details.url).pathname.includes("throw")) throw new Error("The listener threw");
    },
    { url: [{ hostSuffix: ".committedhold.localhost" }] }
);
browser.webNavigation.onCommitted.addListener(
    details => {
        const url = new URL(details.url);
        if (url.searchParams.get("id") !== browser.runtime.id) return;
        if (url.pathname.includes("file")) {
            browser.tabs.executeScript(details.tabId, {
                frameId: details.frameId,
                runAt: "document_start",
                file: "/file.js",
            });
        } else if (url.pathname.includes("inject")) {
            browser.tabs.executeScript(details.tabId, {
                frameId: details.frameId,
                runAt: "document_start",
                code: `window.name = "injected";`,
            });
        } else if (url.pathname.includes("remove-frame")) {
            browser.tabs.executeScript(details.tabId, {
                frameId: details.parentFrameId,
                runAt: "document_start",
                code: `document.querySelector("iframe").remove();`,
            });
        } else if (url.pathname.includes("open-frame")) {
            browser.tabs.executeScript(details.tabId, {
                frameId: details.parentFrameId,
                runAt: "document_start",
                code: `const frameDocument = document.querySelector("iframe").contentDocument;
                    frameDocument.open();
                    frameDocument.write("<body>written</body>");
                    frameDocument.close();`,
            });
        } else if (url.pathname.includes("reload")) {
            browser.runtime.reload();
        }
    },
    { url: [{ hostSuffix: ".committedhold.localhost" }] }
);
