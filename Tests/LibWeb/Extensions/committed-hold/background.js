// Acts on the commit of each navigation of the test that loaded this copy of the extension, as its path asks: injects a
// script at document_start into the frame, from code or from a file, or one that adds a script element to it, removes
// the frame from its parent, has the parent open the frame's document and write into it, or reloads the extension. A
// listener added first throws for the paths that ask for it. On another host, a listener whose filter is a regular
// expression injects, and one whose regular expression matches no navigation of the test is never called. An
// about:srcdoc frame gets a script through the page that it inherits its origin from.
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
        if (url.pathname.includes("add-script")) {
            browser.tabs.executeScript(details.tabId, {
                frameId: details.frameId,
                runAt: "document_start",
                code: `const script = document.createElement("script");
                    script.textContent = "window.name = 'added';";
                    (document.head ?? document.documentElement).appendChild(script);`,
            });
        } else if (url.pathname.includes("file")) {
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
browser.webNavigation.onCommitted.addListener(
    details => {
        browser.tabs.executeScript(details.tabId, {
            frameId: details.frameId,
            runAt: "document_start",
            code: `window.name = "regexp";`,
        });
    },
    { url: [{ hostEquals: "page.regexphold.localhost", urlMatches: "/committed-hold-regexp-match-" }] }
);
browser.webNavigation.onCommitted.addListener(
    details => {
        browser.tabs.executeScript(details.tabId, {
            frameId: details.frameId,
            runAt: "document_start",
            code: `window.name = "called";`,
        });
    },
    { url: [{ urlMatches: "regexphold\\.localhost/never-" }] }
);
browser.webNavigation.onCommitted.addListener(
    details => {
        browser.tabs.executeScript(details.tabId, {
            frameId: details.frameId,
            runAt: "document_start",
            matchAboutBlank: true,
            code: `window.name = "srcdoc";`,
        });
    },
    { url: [{ urlEquals: "about:srcdoc" }] }
);
