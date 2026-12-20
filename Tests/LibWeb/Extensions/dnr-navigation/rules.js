addEventListener("message", async event => {
    const { urlFilter, header, tabId, url } = event.data;
    try {
        if (tabId !== undefined) {
            await browser.tabs.update(tabId, { url });
        } else {
            const rule = {
                id: 1,
                priority: 1,
                action: {
                    type: "modifyHeaders",
                    requestHeaders: [{ header, value: "test-token", operation: "set" }],
                },
                condition: { urlFilter, resourceTypes: ["main_frame", "xmlhttprequest"] },
            };
            await browser.declarativeNetRequest.updateDynamicRules({ removeRuleIds: [1], addRules: [rule] });
        }
        parent.postMessage("ok", "*");
    } catch (error) {
        parent.postMessage(String(error), "*");
    }
});
