(async () => {
    const lines = [];
    const report = line => lines.push(line);
    report(`history API: ${typeof browser.history}`);
    report(`topSites API: ${typeof browser.topSites}`);
    if (browser.topSites) {
        const get = (...args) => browser.topSites.get(...args);
        const grouped = await get();
        for (const { url, title, type, favicon } of grouped)
            report(`${new URL(url).pathname}: ${title}, ${type}, ${favicon}`);
        // The four most visited pages all count as one site.
        const pair = await get({ limit: 2 });
        report(`next site after repeated hosts: ${pair.map(site => new URL(site.url).pathname).join(", ")}`);
        const newTab = await get({ newtab: true, onePerDomain: false, includePinned: true, limit: 100 });
        report(`new tab groups by host: ${newTab.length === grouped.length}`);
        const all = await new Promise(resolve =>
            chrome.topSites.get({ onePerDomain: false, includeFavicon: true, limit: 100 }, resolve)
        );
        report(`all pages: ${all.map(site => new URL(site.url).pathname).join(", ")}`);
        report(`first icon: ${all[0].favicon}`);
        report(`others have no icon: ${all.slice(1).every(site => site.favicon === null)}`);
        report(`limit: ${(await get({ limit: 1 }, null)).length}`);
        for (const args of [
            [{ limit: 0 }],
            [{ limit: 101 }],
            [{ limit: 1.5 }],
            [{ includeFavicon: "yes" }],
            [{ onePerHost: false }],
            [{}, {}],
        ]) {
            try {
                await get(...args);
                report("unexpected success");
            } catch (error) {
                report(error.message);
            }
        }
    }
    parent.postMessage(lines, "*");
})().catch(error => parent.postMessage([error.message], "*"));
