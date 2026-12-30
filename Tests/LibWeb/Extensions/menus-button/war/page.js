// Makes menu items for the menu of the toolbar button, and answers the commands of the test that framed this page.
const describe = async promise => {
    try {
        return JSON.stringify(await promise);
    } catch (error) {
        return `error: ${error.message}`;
    }
};

const actionClicks = [];
browser.action.onClicked.addListener(tab => actionClicks.push(tab.id));
browser.menus.onClicked.addListener((info, tab) => {
    // An action command runs before the menu's own click listener.
    const action = actionClicks.splice(0).map(id => (id === tab?.id ? "same tab" : "other tab"));
    parent.postMessage({ clicked: info, tabIsNumber: typeof tab?.id === "number", action }, "*");
});

const commands = {
    async watch() {
        const { id } = await browser.tabs.getCurrent();
        browser.menus.onShown.addListener((info, tab) => {
            info.menuIds.length = 0;
            tab.id = 0;
        });
        chrome.menus.onShown.addListener((info, tab) => {
            if (tab.id === id) parent.postMessage({ shown: info }, "*");
        });
        browser.menus.onHidden.addListener((...args) => parent.postMessage({ hidden: args }, "*"));
        return [];
    },
    async create() {
        const create = properties => new Promise(resolve => browser.menus.create(properties, resolve));
        await create({ id: "box", type: "checkbox", title: "Box", contexts: ["action"] });
        await create({ id: "first", type: "radio", title: "First", contexts: ["action"] });
        await create({ id: "second", type: "radio", title: "Second", contexts: ["action"] });
        await create({ id: "separator", type: "separator", contexts: ["action"] });
        await create({ id: "parent", title: "Parent", contexts: ["action"] });
        await create({ id: "child", parentId: "parent", title: "Child", command: "_execute_action" });
        await create({ id: "off", title: "Off", enabled: false, contexts: ["action"] });
        await create({ id: "hidden", title: "Hidden", visible: false, contexts: ["action"] });
        await create({ id: "page", title: "Page", contexts: ["page"] });
        await create({ id: "tab", title: "This tab", contexts: ["tab"], command: "_execute_browser_action" });
        await create({
            id: "other",
            title: "Other site",
            contexts: ["tab"],
            documentUrlPatterns: ["https://other.example/*"],
        });
        await create({ id: "all", title: "All", contexts: ["all"] });
        await create({ id: "tools", title: "Run extension", contexts: ["tools_menu"], command: "_execute_action" });
        await create({
            id: "other-tool",
            title: "Other site tool",
            contexts: ["tools_menu"],
            documentUrlPatterns: ["https://other.example/*"],
        });
        await create({ id: "browser-action", title: "Browser action", contexts: ["browser_action"] });
        await create({ id: "seventh", title: "Seventh", contexts: ["action"] });
        const error = await new Promise(resolve =>
            browser.menus.create({ title: "No ID", contexts: ["action"] }, () =>
                resolve(browser.runtime.lastError?.message)
            )
        );
        const lines = [`create without an ID: ${error}`];
        for (const options of [
            { context: "tab", tabId: 1 },
            { context: "bookmark", bookmarkId: "toolbar_____" },
        ]) {
            try {
                browser.menus.overrideContext(options);
                lines.push("missing permission accepted");
            } catch (error) {
                lines.push(error.message);
            }
        }
        return lines;
    },
    async update() {
        return [
            `update box: ${await describe(browser.menus.update("box", { title: "Box again" }))}`,
            `remove first: ${await describe(browser.menus.remove("first"))}`,
        ];
    },
    async refresh() {
        return [`refresh: ${await describe(browser.menus.refresh())}`];
    },
    async views() {
        for (const [id, viewTypes] of [
            ["Any", undefined],
            ["Document", ["tab"]],
            ["Panel", ["sidebar", "popup"]],
        ]) {
            await new Promise(resolve =>
                browser.menus.create({ id, title: id, contexts: ["all", "tab"], viewTypes }, resolve)
            );
        }
        return [];
    },
    async changeViews() {
        const lines = [];
        for (const [method, ...args] of [
            ["remove", "Document", "Panel"],
            ["removeAll", "Any"],
            ["refresh", "Document"],
        ]) {
            try {
                await browser.menus[method](...args);
            } catch (error) {
                lines.push(`invalid ${method}(): ${error.name}`);
            }
        }
        return [
            ...lines,
            `add tab view: ${await describe(browser.menus.update("Panel", { viewTypes: ["tab", "popup"] }))}`,
            `no views: ${await describe(browser.menus.update("Document", { viewTypes: [] }))}`,
            `unknown view: ${await describe(browser.menus.update("Panel", { viewTypes: ["background"] }))}`,
        ];
    },
    async icons() {
        // Menu paths are relative to the extension root, even though this page is in war/.
        const packaged = { 16: "war/icon.svg" };
        const green =
            "data:image/svg+xml;charset=utf-8,<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 16 16'><rect width='16' height='16' fill='lime'/></svg>";
        const create = (id, icons) => browser.menus.create({ id, title: id, icons, contexts: ["action"] });
        const id = create("Packaged", packaged);
        create("Inline", { 8: "missing.svg", 32: green });
        create("Missing", { 16: "missing.svg" });
        create("Not an image", { 32: "data:text/plain,no" });
        // The fifth distinct path waits for one of the first batch of reads to finish.
        create("PNG", {
            16: "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAIAAACQd1PeAAAADElEQVR4nGM4YWMDAAMQAUEiFmcFAAAAAElFTkSuQmCC",
        });
        create("Removed", packaged);
        packaged[16] = "changed.svg";
        // The commands must be usable immediately, without waiting for image decoding.
        const renamed = chrome.contextMenus.update(id, { title: "Renamed" });
        const removed = browser.menus.remove("Removed");
        return [`created: ${id}, update: ${await describe(renamed)}, remove: ${await describe(removed)}`];
    },
    async updateIcons() {
        await browser.menus.update("Packaged", { icons: null });
        await browser.menus.update("Inline", { icons: {} });
        const properties = { icons: { 16: "/war/icon.svg" } };
        const updated = browser.menus.update("Missing", properties);
        properties.icons[16] = "missing.svg";
        return [`update icons: ${await describe(updated)}`];
    },
    async removeAll() {
        return [`removeAll: ${await describe(browser.menus.removeAll())}`];
    },
};

addEventListener("message", async event => {
    const command = event.data.command;
    if (!commands[command]) return;
    parent.postMessage({ command, lines: await commands[command]() }, "*");
});
parent.postMessage({ ready: true }, "*");
