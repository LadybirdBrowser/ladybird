(async () => {
    const send = data => parent.postMessage(data, "*");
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
            ]) {
                try {
                    await request();
                } catch (error) {
                    lines.push(error.message);
                }
            }
            await commands.update({ name: "toggle", shortcut: "" });
            await show();
            await commands.update({ name: "toggle", shortcut: "Alt+Shift+D" });
            await commands.reset("toggle");
            await show();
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
