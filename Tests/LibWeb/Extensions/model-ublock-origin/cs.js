const uuid = new URL(browser.runtime.getURL("")).hostname;
if (location.pathname.includes(`/ubo-${uuid}/`)) {
    if (location.pathname.endsWith("top.html")) {
        document.addEventListener("tabs-request", async event => {
            const reply = await browser.runtime.sendMessage({ type: event.detail });
            document.documentElement.dataset.tabsReply = JSON.stringify(reply ?? null);
            document.dispatchEvent(new CustomEvent("tabs-reply"));
        });
    }
    browser.runtime.sendMessage({ type: "cosmetic" }).then(() => {
        document.documentElement.dataset.cosmeticApplied = "1";
        if (location.pathname.endsWith("top.html")) {
            document.documentElement.dataset.contentScriptReady = "1";
            document.dispatchEvent(new CustomEvent("content-script-ready"));
        }
    });
}
