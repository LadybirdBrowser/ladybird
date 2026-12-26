// Receive the menu events in an extension frame, then look up the element in the originating document.
(async () => {
    const { id } = await browser.tabs.getCurrent();
    browser.menus.onShown.addListener((shown, tab) => {
        if (tab?.id === id) parent.postMessage({ shown }, "*");
    });
    browser.menus.onClicked.addListener((clicked, tab) => {
        if (tab?.id === id) parent.postMessage({ clicked }, "*");
    });
    await new Promise(resolve =>
        browser.menus.create({ id: "inspect", title: "Inspect target", contexts: ["all"] }, resolve)
    );
    addEventListener("message", async ({ data: { targetElementId, frameId } }) => {
        try {
            const wrongDocument = browser.menus.getTargetElement(targetElementId);
            const [result] = await browser.tabs.executeScript(id, {
                frameId,
                code: `(() => {
                    const target = browser.menus.getTargetElement(${targetElementId});
                    if (target === null) return "none";
                    const fromChrome = chrome.menus.getTargetElement(${targetElementId});
                    return [target.id, target === document.getElementById(target.id), target === fromChrome,
                            typeof browser.menus.create, typeof browser.contextMenus].join(", ");
                })()`,
            });
            parent.postMessage({ result, wrongDocument: wrongDocument === null }, "*");
        } catch (error) {
            parent.postMessage({ result: error.message }, "*");
        }
    });
    let errors = 0;
    for (const args of [[], ["1"], [1.5], [null], [1, null]]) {
        try {
            browser.menus.getTargetElement(...args);
        } catch {
            ++errors;
        }
    }
    parent.postMessage({ ready: true, errors }, "*");
})();
