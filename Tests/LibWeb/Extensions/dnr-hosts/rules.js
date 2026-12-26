if (window.opener) window.opener.postMessage(location.href, "*");

addEventListener("message", async event => {
    const { method, addRules, options, callback } = event.data;
    try {
        if (method === "isRegexSupported") {
            const result = callback
                ? await new Promise(resolve => chrome.declarativeNetRequest.isRegexSupported(options, resolve))
                : await browser.declarativeNetRequest.isRegexSupported(options);
            parent.postMessage(result, "*");
            return;
        }
        await browser.declarativeNetRequest[method]({ removeRuleIds: [1], addRules });
        parent.postMessage("ok", "*");
    } catch (error) {
        parent.postMessage(String(error), "*");
    }
});
