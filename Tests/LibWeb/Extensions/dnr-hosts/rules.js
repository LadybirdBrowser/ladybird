addEventListener("message", async event => {
    const { method, addRules } = event.data;
    try {
        await browser.declarativeNetRequest[method]({ removeRuleIds: [1], addRules });
        parent.postMessage("ok", "*");
    } catch (error) {
        parent.postMessage(String(error), "*");
    }
});
