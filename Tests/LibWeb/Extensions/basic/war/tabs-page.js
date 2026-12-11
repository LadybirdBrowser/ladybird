// Opens, loads, reloads and closes tabs, with the URLs that the page that embeds this one gives, and reports what it
// sees of them.
addEventListener("message", async event => {
    const { id, first, second, hidden } = event.data;
    const lines = [];
    const report = line => lines.push(line);
    const describe = async promise => {
        try {
            return await promise;
        } catch (error) {
            return `error: ${error.message}`;
        }
    };
    const sleep = () => new Promise(resolve => setTimeout(resolve, 10));
    // NB: Other copies of this page may open tabs at the same time, so each copy looks only at the tabs it opened.
    const loaded = async (tabId, url) => {
        for (;;) {
            const tab = await browser.tabs.get(tabId);
            if (tab.status === "complete" && tab.url === url) return tab;
            await sleep();
        }
    };

    const current = await browser.tabs.getCurrent();
    report(`getCurrent: tab ${typeof current.id}, url ${"url" in current ? "seen" : "hidden"}`);

    const tab = await browser.tabs.create({ url: first, active: false });
    report(`create: ${typeof tab.id}, ${typeof tab.index}, ${typeof tab.windowId}`);
    report(`loaded: ${(await loaded(tab.id, first)).title.replace(id, "ID")}`);

    const byUrl = await browser.tabs.query({ url: "*://a.webrequest.localhost/*" });
    const byTitle = await browser.tabs.query({ title: `${id} *` });
    report(
        `query: by URL ${byUrl.filter(each => each.id === tab.id).length}, by title ${byTitle.map(each => each.id === tab.id)}`
    );

    const updated = await browser.tabs.update(tab.id, { url: second });
    report(`update: ${updated.id === tab.id}`);
    report(`updated: ${(await loaded(tab.id, second)).title.replace(id, "ID")}`);
    report(`reload: ${await describe(browser.tabs.reload(tab.id))}`);

    // NB: The extension has no host permission for the URL of this tab.
    const hiddenTab = await browser.tabs.create({ url: hidden, active: false });
    const hiddenDetails = await browser.tabs.get(hiddenTab.id);
    report(`hidden: url ${"url" in hiddenDetails}, title ${"title" in hiddenDetails}`);

    await browser.tabs.remove([tab.id, hiddenTab.id]);
    for (;;) {
        const result = await describe(browser.tabs.get(tab.id));
        if (typeof result === "string") {
            report(`get removed: ${result.replace(tab.id, "N")}`);
            break;
        }
        await sleep();
    }

    report(`get not a tab: ${await describe(browser.tabs.get(-5))}`);
    report(`create javascript: ${await describe(browser.tabs.create({ url: "javascript:void 0" }))}`);
    report(`query bad status: ${await describe(browser.tabs.query({ status: "done" }))}`);
    report(`TAB_ID_NONE: ${browser.tabs.TAB_ID_NONE}`);
    parent.postMessage(lines, "*");
});
