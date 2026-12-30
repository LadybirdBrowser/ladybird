// Makes menu items through both names of the API, and answers the commands of the test that framed this page.
const lines = [];
const report = line => lines.push(line);
const describe = async promise => {
    try {
        return JSON.stringify(await promise);
    } catch (error) {
        return `error: ${error.message}`;
    }
};

const request = () => describe(browser.permissions.request({ permissions: ["cookies"] }));
browser.browserAction.onClicked.addListener(async () => parent.postMessage({ action: await request() }, "*"));

const onclick = name => info => {
    info.modifiers.push("edited");
    if (name === "page") request().then(result => parent.postMessage({ itemRequest: result }, "*"));
    parent.postMessage({ onclick: name }, "*");
};

// Neither the item's onclick nor an earlier listener should change the event below.
browser.menus.onClicked.addListener((info, tab) => {
    if (tab) tab.id = "edited";
});
browser.menus.onClicked.addListener((info, tab) => {
    if (info.menuItemId === "box" || info.menuItemId === "page")
        request().then(result => parent.postMessage({ menuRequest: result }, "*"));
    if (info.bookmarkId !== undefined) {
        if (info.bookmarkId === browser.runtime.id)
            parent.postMessage({ bookmarkClicked: info, noTab: tab === undefined }, "*");
        return;
    }
    parent.postMessage({ clicked: info, tabIsNumber: typeof tab?.id === "number" }, "*");
});

const commands = {
    async watch() {
        const { id } = await browser.tabs.getCurrent();
        browser.menus.onShown.addListener((info, tab) => {
            if (tab?.id === id) parent.postMessage({ shown: info }, "*");
            if (info.bookmarkId === browser.runtime.id)
                parent.postMessage({ bookmarkShown: info, noTab: tab === undefined }, "*");
        });
    },
    async create() {
        report(`same API: ${browser.menus.onClicked === browser.contextMenus.onClicked}`);
        report(`override without permission: ${typeof browser.menus.overrideContext}`);
        report(`page: ${browser.menus.create({ id: "page", title: "Page item", onclick: onclick("page") })}`);
        await new Promise(resolve =>
            chrome.contextMenus.create({ id: "link", title: "Open %s", contexts: ["link", "selection"] }, resolve)
        );
        browser.menus.create({ id: "bookmark", title: "Bookmark item", contexts: ["bookmark"] });
        browser.menus.create({ id: "parent", title: "Parent", contexts: ["image"] });
        browser.menus.create({ id: "child", parentId: "parent", title: "Child" });
        browser.menus.create({ id: "box", type: "checkbox", title: "Box", contexts: ["selection"] });
        report(`separator ID: ${typeof browser.menus.create({ type: "separator", contexts: ["selection"] })}`);
        browser.menus.create({ id: "other", title: "Other site", documentUrlPatterns: ["https://other.example/*"] });
        // Tree Style Tab supplies the title only when it needs to show the item.
        browser.menus.create({ id: "hidden", visible: false });
        browser.menus.create({
            id: "framed",
            title: "In a frame",
            contexts: ["frame"],
            documentUrlPatterns: ["*://other.localhost/*"],
        });
        report(
            `duplicate: ${await new Promise(resolve => chrome.contextMenus.create({ id: "page", title: "Again" }, () => resolve(chrome.runtime.lastError?.message)))}`
        );
        report(
            `no title: ${await new Promise(resolve => chrome.contextMenus.create({ id: "untitled" }, () => resolve(chrome.runtime.lastError?.message)))}`
        );
        for (const context of ["tab", "bookmark"]) {
            const id = browser.contextMenus.create({ id: `probe-${context}`, contexts: [context] });
            report(`probe ${context}: ${await describe(browser.contextMenus.remove(id))}`);
        }
        report(`update missing: ${await describe(browser.menus.update("missing", { title: "M" }))}`);
        report(`getTargetElement: ${browser.menus.getTargetElement(1)}`);

        // Invalid properties must not add an unintended page item or rename an existing one.
        const badItem = { title: "Wrong menu", id: "extra" };
        const renamed = { title: "Wrong title" };
        for (const [label, invoke] of [
            ["unknown context", () => browser.menus.create({ ...badItem, context: "link" })],
            ["numeric id", () => chrome.contextMenus.create({ ...badItem, id: 123 })],
            ["invalid callback", () => browser.contextMenus.create({ ...badItem, id: "bad" }, {})],
            ["extra callback", () => browser.menus.create({ ...badItem, id: "more" }, null, null)],
            ["update ID", () => browser.menus.update("page", { ...renamed, id: "other" })],
            ["unknown update key", () => chrome.contextMenus.update("page", { ...renamed, context: undefined })],
            ["extra update argument", () => browser.menus.update("page", renamed, {})],
            ["extra argument before callback", () => browser.menus.update("page", renamed, null, () => {})],
            ["invalid icons", () => browser.menus.create({ ...badItem, id: "icons", icons: "file.png" })],
            ["bad icon size", () => browser.menus.update("page", { ...renamed, icons: { "01": "file.png" } })],
            [
                "symbol icon size",
                () => browser.menus.update("page", { ...renamed, icons: { [Symbol("16")]: "file.png" } }),
            ],
            ["missing icon path", () => browser.menus.update("page", { ...renamed, icons: { 16: undefined } })],
            ["array", () => browser.menus.update("page", [])],
        ]) {
            try {
                await invoke();
                report(`${label}: accepted`);
            } catch (error) {
                report(`${label}: ${error.name}`);
            }
        }
        report(`omitted callback: ${await describe(browser.menus.update("page", {}, null))}`);
    },
    async update() {
        report(`show without title: ${await describe(browser.menus.update("hidden", { visible: true }))}`);
        report(`reveal: ${await describe(browser.menus.update("hidden", { title: "Revealed", visible: true }))}`);
        report(`update: ${await describe(browser.menus.update("page", { title: "Renamed", enabled: false }))}`);
    },
    async remove() {
        report(`remove revealed: ${await describe(browser.menus.remove("hidden"))}`);
        report(`remove parent: ${await describe(browser.menus.remove("parent"))}`);
        report(`update removed child: ${await describe(browser.menus.update("child", { title: "C" }))}`);
    },
    async generated() {
        // NB: Each frame of this page makes an item without an ID, which all frames of the extension tell apart.
        let error;
        const id = await new Promise(resolve => {
            const id = browser.menus.create({ title: "Generated", contexts: ["video"] }, () => {
                error = chrome.runtime.lastError?.message;
                resolve(id);
            });
        });
        report(`generated: ${typeof id}, error: ${error}`);
        return id;
    },
    async order() {
        // Moving an item without specifying contexts picks up the contexts of its new parent.
        browser.menus.create({ id: "first", title: "First", contexts: ["video"] });
        browser.menus.create({ id: "second", title: "Second", contexts: ["audio"] });
        report(`move first: ${await describe(browser.menus.update("first", { parentId: "second" }))}`);
    },
    async onclicks() {
        // NB: The update is answered after the create, so its onclick is the one that stays.
        browser.menus.create({ id: "callback", title: "Callback", contexts: ["audio"], onclick: onclick("A") });
        report(`update onclick: ${await describe(browser.menus.update("callback", { onclick: onclick("B") }))}`);
        report(
            `failed update: ${await describe(browser.menus.update("callback", { type: "invalid", onclick: null }))}`
        );
        browser.menus.create({ id: "p2", title: "P2", contexts: ["audio"] });
        browser.menus.create({ id: "c2", parentId: "p2", title: "C2", onclick: onclick("C2") });
        report(`remove p2: ${await describe(browser.menus.remove("p2"))}`);
        await new Promise(resolve =>
            browser.menus.create({ id: "c2", title: "C2 again", contexts: ["audio"] }, resolve)
        );
    },
    async takeOnclick() {
        report(`take onclick: ${await describe(browser.menus.update("callback", { onclick: onclick("taken") }))}`);
    },
    async ownPages() {
        const { protocol } = new URL(browser.runtime.getURL(""));
        for (const [title, host] of [
            ["Any extension", "*"],
            ["Another extension", "12345678-1234-1234-1234-123456789012"],
        ]) {
            const error = await new Promise(resolve =>
                chrome.contextMenus.create(
                    { id: title, title, contexts: ["frame"], documentUrlPatterns: [`${protocol}//${host}/*`] },
                    () => resolve(chrome.runtime.lastError?.message)
                )
            );
            report(`${title}: ${error}`);
        }
    },
    async removeAll() {
        report(`removeAll: ${await describe(browser.contextMenus.removeAll())}`);
    },
};

addEventListener("message", async event => {
    const command = event.data.command;
    if (!commands[command]) return;
    lines.length = 0;
    const result = await commands[command]();
    parent.postMessage({ command, lines: [...lines], result }, "*");
});
parent.postMessage({ ready: true }, "*");
