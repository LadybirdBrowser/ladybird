async function setup() {
    const popup = browser.runtime.getURL("war/popup-menu.html");
    const create = (title, pattern, target = false) =>
        new Promise(resolve =>
            browser.menus.create(
                {
                    id: title,
                    title,
                    contexts: [target ? "link" : "selection"],
                    [target ? "targetUrlPatterns" : "documentUrlPatterns"]: [pattern],
                },
                () => resolve(browser.runtime.lastError?.message)
            )
        );
    const errors = [];
    for (const [title, pattern] of [
        ["Exact", popup],
        ["Path", browser.runtime.getURL("war/pop*")],
        ["Any", "moz-extension://*/*"],
        ["Other", "moz-extension://other/*"],
        ["Elsewhere", browser.runtime.getURL("elsewhere.html")],
    ]) {
        const error = await create(title, pattern);
        if (error) errors.push(title);
    }
    if (await create("Target", "moz-extension://other/*", true)) errors.push("Target");
    if (await create("Other scheme", "chrome-extension://*/*", true)) errors.push("Other scheme");
    await browser.browserAction.setPopup({ popup });
    browser.runtime.onMessage.addListener(message => parent.postMessage(message, "*"));
    parent.postMessage({ errors }, "*");
}

async function checkPopup() {
    const text = document.querySelector("p");
    getSelection().selectAllChildren(text);
    const rect = text.getBoundingClientRect();
    internals.click(rect.x + 2, rect.y + rect.height / 2, 1, internals.BUTTON_RIGHT);
    let items;
    do {
        await new Promise(resolve => setTimeout(resolve, 10));
        items = JSON.parse(await internals.extensionMenuItemsForTesting(""));
    } while (!items.length);
    browser.menus.onClicked.addListener(info => {
        browser.runtime.sendMessage({
            titles: items.map(item => item.title),
            selection: info.selectionText,
            viewType: info.viewType,
        });
    });
    await internals.extensionMenuItemClickForTesting(items[0].id);
}

if (window === top) addEventListener("load", checkPopup);
else setup();
