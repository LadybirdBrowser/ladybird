addEventListener(
    "message",
    async event => {
        const api = browser.declarativeNetRequest;
        if (!api) return parent.postMessage("missing namespace", "*");
        const { target, navigation } = event.data;
        const token = new URL(target).pathname.split("/").pop();
        const condition = { requestDomains: ["dnr.localhost"], excludedRequestDomains: ["excluded.dnr.localhost"] };
        const redirect = { type: "redirect", redirect: { url: target } };
        const rules = [
            { id: 1, action: redirect, condition: { ...condition, urlFilter: `/redirect/${token}|` } },
            { id: 2, action: { type: "allow" }, condition: { urlFilter: `/allow/${token}|` } },
            { id: 3, action: { type: "block" }, condition: { urlFilter: `/block/${token}|` } },
            {
                id: 4,
                action: { type: "redirect", redirect: { extensionPath: "/target.html" } },
                condition: {
                    ...condition,
                    resourceTypes: ["main_frame", "websocket"],
                    urlFilter: `/navigate/${token}|`,
                },
            },
        ];
        await api.updateSessionRules({ addRules: rules });
        browser.webRequest.onBeforeRequest.addListener(
            details => (details.url.includes("/block/") ? { redirectUrl: target } : { cancel: true }),
            { urls: [`http://a.dnr.localhost/*/${token}`], types: ["xmlhttprequest"] },
            ["blocking"]
        );
        browser.webRequest.onBeforeRequest.addListener(
            () => ({ cancel: true }),
            { urls: [`ws://a.dnr.localhost/cancel/*/${token}`], types: ["websocket"] },
            ["blocking"]
        );
        const tab = await browser.tabs.create({ url: "about:blank", active: false });
        const completed = new Promise(resolve => {
            browser.tabs.onUpdated.addListener((id, change, info) => {
                if (id === tab.id && change.status === "complete" && info.url !== "about:blank") resolve(info.url);
            });
        });
        await browser.tabs.update(tab.id, { url: navigation });
        const result = (await completed) === browser.runtime.getURL("target.html");
        await browser.tabs.remove(tab.id);
        parent.postMessage(`extension page: ${result}`, "*");
    },
    { once: true }
);
