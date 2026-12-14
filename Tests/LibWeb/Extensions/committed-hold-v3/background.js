// Injects a script at once into the frame of each navigation of the test that loaded this copy of the extension, as
// the navigation commits, from a function or from a file, as its path asks.
browser.webNavigation.onCommitted.addListener(
    details => {
        const url = new URL(details.url);
        if (url.searchParams.get("id") !== browser.runtime.id) return;
        const target = { tabId: details.tabId, frameIds: [details.frameId] };
        if (url.pathname.includes("file")) {
            browser.scripting.executeScript({ target, injectImmediately: true, files: ["file.js"] });
            return;
        }
        browser.scripting.executeScript({
            target,
            injectImmediately: true,
            func: () => {
                window.name = "injected";
            },
        });
    },
    { url: [{ hostSuffix: ".committedhold.localhost" }] }
);
