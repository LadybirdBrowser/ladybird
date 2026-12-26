(async () => {
    const send = data => parent.postMessage(data, "*");
    if (location.search === "?dispatch") return testDispatch(send);
    const { commands } = browser;
    const lines = [];
    const changes = [];
    commands.onChanged.addListener(({ name, oldShortcut, newShortcut }) =>
        changes.push(`${name}: "${oldShortcut}" to "${newShortcut}"`)
    );
    const show = async () => {
        const [first] = await commands.getAll();
        lines.push(`${first.name}: "${first.description}", "${first.shortcut}"`);
    };
    try {
        await show();
        if (location.search === "?api") {
            await commands.update({ name: "toggle", shortcut: "Ctrl+T" });
            await commands.update({ name: "toggle", shortcut: "Ctrl+T" });
            await commands.update({ name: "toggle", description: "Changed" });
            await show();
            for (const request of [
                () => commands.reset("unknown"),
                () => commands.update({ name: "toggle", shortcut: "Shift+Y" }),
                () => commands.update({ name: "toggle", shortcut: "Ctrl+MediaStop" }),
                () => commands.getAll("toggle"),
                () => commands.openShortcutSettings({}),
                () => commands.openShortcutSettings(null),
                () => commands.openShortcutSettings(() => {}),
                () => commands.update({ name: "toggle", shortcut: "Alt+Z", desc: "Typo" }),
                () => commands.update({ name: "toggle", shortcut: "Alt+Z" }, {}),
                () => commands.reset("toggle", "_execute_action"),
                () => commands.update({ name: "toggle", shortcut: "Alt+Z" }, null),
                () => chrome.commands.reset("toggle", null, () => {}),
                () => commands.update({ name: "toggle", shortcut: { toJSON: () => "Alt+Z" } }),
                () => commands.update({ name: "toggle", description: () => "", shortcut: "Alt+Z" }),
                () => commands.reset({ toJSON: () => "toggle" }),
            ]) {
                try {
                    await request();
                } catch (error) {
                    lines.push(error.message);
                }
            }
            await commands.update({ name: "toggle", description: null, shortcut: null });
            await show();
            await commands.update({ name: "toggle", shortcut: "" });
            await show();
            await commands.update({ name: "toggle", shortcut: "Alt+Shift+D" });
            await commands.reset("toggle");
            await show();
            for (const shortcut of ["MediaNextTrack", "MediaPrevTrack", "MediaPlayPause", "MediaStop"]) {
                await commands.update({ name: "toggle", shortcut });
                await show();
            }
            await commands.reset("toggle");
            const names = await new Promise(resolve =>
                chrome.commands.getAll(all => resolve(all.map(entry => entry.name)))
            );
            lines.push(names.join(", "), ...changes);
        }
        send({ lines });
    } catch (error) {
        send({ lines: [error.message] });
    }
})();

async function testDispatch(send) {
    const current = await browser.tabs.getCurrent();
    addEventListener("message", async ({ data }) => {
        if (data !== "disable" && data !== "enable") return;
        await browser.action[data](current.id);
        send({ actionEnabled: data === "enable" });
    });
    const key = String.fromCharCode(65 + (current.id % 26));
    const events = [];
    const commandsForClick = async () => {
        await browser.commands.update({ name: "toggle", shortcut: "" });
        await browser.commands.update({ name: "_execute_action", shortcut: `Alt+Shift+${key}` });
    };
    // Each listener gets its own tab.
    browser.commands.onCommand.addListener((name, tab) => (tab.id = -1));
    browser.action.onClicked.addListener(tab => (tab.id = -1));
    browser.commands.onCommand.addListener(async (name, tab) => {
        events.push([name, tab.id === current.id, tab.active, !!tab.url]);
        try {
            const [, permission] = await Promise.all([
                browser.sidePanel.open({ windowId: tab.windowId }),
                browser.permissions.request({ permissions: ["cookies"] }).catch(error => error.message),
            ]);
            await commandsForClick();
            send({ command: true, gesture: true, permission });
        } catch {
            send({ command: true, gesture: false });
        }
    });
    browser.action.onClicked.addListener(tab => send({ clicked: tab.id === current.id, events }));
    await browser.commands.update({ name: "toggle", shortcut: `Alt+Shift+${key}` });
    await browser.commands.update({ name: "_execute_page_action", shortcut: `Alt+${key}` });
    send({ key, visible: !!current.url });
}
