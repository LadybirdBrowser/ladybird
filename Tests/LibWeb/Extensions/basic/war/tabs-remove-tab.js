// A tab that either keeps a beforeunload handler, or removes itself and the other tab, and tells of the answer.
const channel = new BroadcastChannel(location.search);
const [role, otherTabId] = location.hash.substring(1).split(",");
if (role === "guarded") {
    addEventListener("beforeunload", () => {});
    channel.postMessage("ready");
} else {
    (async () => {
        const ownTab = await browser.tabs.getCurrent();
        const answer = await browser.tabs.remove([ownTab.id, Number(otherTabId)]).then(
            () => "removed",
            error => `error: ${error.message}`
        );
        channel.postMessage(answer);
    })();
}
