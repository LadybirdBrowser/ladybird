(async () => {
    const isContentScript = location.protocol !== "moz-extension:";
    // The page may belong to a test that loaded another copy of the extension.
    if (isContentScript && new URL(location.href).searchParams.get("id") !== browser.runtime.id) return;
    const sender = isContentScript ? "content script" : location.hash.slice(1);
    const tell = (what, value) => parent.postMessage({ sender, what, value }, "*");

    for (const number of [1, 2]) {
        const message = `message ${number}`;
        browser.runtime.sendMessage({ sender, name: message }).then(
            answer => tell(message, answer),
            error => tell(message, `error: ${error.message}`)
        );
        const name = `port ${number}`;
        const port = browser.runtime.connect({ name: `${sender} ${name}` });
        port.onMessage.addListener(answer => tell(name, answer));
        port.onDisconnect.addListener(() => tell(name, "disconnected"));
        port.postMessage(name);
    }
    // The browser answers this request after it has handled the ones above.
    await browser.storage.local.get();
    tell("sent");

    addEventListener("message", async event => {
        if (event.data === "list") tell("list", await browser.runtime.sendMessage({ sender: "", name: "list" }));
        if (event.data === "stop the next start") {
            localStorage.setItem("stop", "1");
            tell(event.data);
        }
    });
})();
