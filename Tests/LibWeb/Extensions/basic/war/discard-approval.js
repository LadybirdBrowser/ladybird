addEventListener("message", async ({ data: { url, id, key } }) => {
    const { tabs } = browser;
    const lines = [];
    const select = async current => {
        const report = { window: key, tabs: ["this", id], current, updateVisibility: true };
        JSON.parse(await internals.reportWindowForTesting(JSON.stringify(report)));
    };
    const run = async code => (await tabs.executeScript(id, { code }))[0];
    try {
        await loadTab(id, url, () => tabs.update(id, { url }));
        await duringDiscard(id, () => select(1));
        lines.push(`discarded after selecting: ${(await tabs.get(id)).discarded}`);
        await select(0);

        lines.push(`before request: ${await run("scrollTo(0, 250); scrollY")}`);
        await duringDiscard(id, async () => {
            lines.push(`before approval: ${await run("scrollTo(0, 750); scrollY")}`);
        });
        const { discarded } = await tabs.get(id);
        lines.push(`discarded after approval: ${discarded}`);
        if (!discarded) return;
        await loadTab(id, url, () => tabs.reload(id));
        lines.push(`after reload: ${await run("scrollY")}`);
    } catch (error) {
        lines.push(error.message);
    } finally {
        await tabs.remove(id);
        parent.postMessage(lines, "*");
    }
});
