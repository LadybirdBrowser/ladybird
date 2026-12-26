async function testOverrides() {
    const { menus, runtime } = browser;
    const lines = [];
    lines.push(
        `API: ${typeof menus.overrideContext}, ${typeof chrome.menus.overrideContext}, ${typeof browser.contextMenus.overrideContext}`
    );
    const { id } = await runtime.sendMessage("current-tab");
    const tab = { context: "tab", tabId: id };
    const bookmark = { context: "bookmark", bookmarkId: "toolbar_____" };
    const invalid = [
        null,
        { unknown: true },
        { context: "page" },
        { showDefaults: 0 },
        { tabId: id },
        { context: "tab" },
        { ...tab, tabId: -1 },
        { ...tab, bookmarkId: "other" },
        { ...tab, showDefaults: true },
        { context: "bookmark" },
        { ...bookmark, bookmarkId: "" },
    ];
    const rejected = invalid.filter(options => {
        try {
            menus.overrideContext(options);
            return false;
        } catch {
            return true;
        }
    });
    lines.push(`invalid overrides rejected synchronously: ${rejected.length}/${invalid.length}`);
    const create = (id, properties) => new Promise(resolve => menus.create({ id, title: id, ...properties }, resolve));
    await create("Tab", { contexts: ["tab"] });
    await create("Bookmark", { contexts: ["bookmark"] });
    for (const [view, pattern] of [
        ["sidebar", "moz-extension://*/*"],
        ["popup", "moz-extension://*/*"],
        ["sidebar", "https://*/*"],
    ]) {
        await create(`${view} ${pattern}`, {
            contexts: ["tab", "bookmark"],
            viewTypes: [view],
            documentUrlPatterns: [pattern],
        });
    }
    const next = event =>
        new Promise(resolve => {
            const listener = (info, subject) => {
                // Other tests may open menus for their own tabs and bookmarks at the same time.
                if (info.viewType !== "sidebar") return;
                if ((subject || info.bookmarkId) && info.frameUrl !== location.href) return;
                event.removeListener(listener);
                resolve({ info, subject });
            };
            event.addListener(listener);
        });
    const describe = ({ info, subject }) => [
        info.viewType,
        info.frameUrl === location.href,
        info.bookmarkId,
        subject ? subject.id === id : null,
    ];
    const click = () => internals.click(80, 72, 1, internals.BUTTON_RIGHT);
    const check = async (label, override, open = click) => {
        if (override) addEventListener("contextmenu", override, { once: true });
        const shown = next(menus.onShown);
        await open();
        const event = await shown;
        const items = JSON.parse(await internals.extensionMenuItemsForTesting(""));
        lines.push(`${label}: ${event.info.contexts}, ${event.info.menuIds}, ${JSON.stringify(describe(event))}`);
        const clicked = next(menus.onClicked);
        const own = items.find(item => item.extension === runtime.id);
        const error = await internals.extensionMenuItemClickForTesting(own.id);
        if (error) throw new Error(error);
        const selection = await clicked;
        lines.push(`clicked ${selection.info.menuItemId}: ${JSON.stringify(describe(selection))}`);
    };
    lines.push(`outside dispatch: ${menus.overrideContext(tab)}`);
    await check("ordinary");
    await check("tab", () => menus.overrideContext(tab));
    await check(
        "keyboard",
        () => menus.overrideContext(tab),
        () => internals.sendKey(document.body, "Menu")
    );
    await check("last call wins", () => {
        menus.overrideContext(tab);
        menus.overrideContext(bookmark);
    });
    addEventListener(
        "contextmenu",
        event => {
            menus.overrideContext(bookmark);
            event.preventDefault();
        },
        { once: true }
    );
    await click();
    await check("after cancellation");
    await check("show defaults", () => menus.overrideContext({ showDefaults: true }));
    await check("own items", () => menus.overrideContext({}));
    return lines;
}
