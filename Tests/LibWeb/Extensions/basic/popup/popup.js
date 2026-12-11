// The popup of the extension's toolbar button. It does what the test asks it to over a BroadcastChannel, through the
// relay page of the extension that the test embeds, and answers there. Its URL gets a fragment that is its own, with
// which the test tells it from the popups of other tests, and which it keeps as it goes to another page.
const token = location.hash.substring(1) || crypto.randomUUID();
const channel = new BroadcastChannel("popup");
const box = document.getElementById("box");
const post = message => channel.postMessage({ ...message, token });

browser.runtime.onMessage.addListener((message, sender, sendResponse) => {
    if (message.kind === "to the popup") sendResponse("the popup answered");
});

channel.onmessage = async event => {
    const command = event.data;
    if (command.token !== token) return;
    switch (command.type) {
        case "report":
            post({
                type: "report",
                processId: internals.webContentProcessId(),
                ping: await browser.runtime.sendMessage({ kind: "ping" }),
                fromBackground: await browser.runtime.sendMessage({ kind: "ask the popup" }),
            });
            return;
        case "resize":
            box.style.width = `${command.width}px`;
            box.style.height = `${command.height}px`;
            return;
        case "leave":
            location.href = command.url;
            // NB: The answer of the background page comes after the browser heard of the navigation.
            await browser.runtime.sendMessage({ kind: "ping" });
            post({ type: "stayed", url: location.href.replace(location.hash, "") });
            return;
        case "navigate":
            location.href = `popup.html?navigated#${token}`;
            return;
        case "close":
            window.close();
            return;
    }
};
history.replaceState(null, "", `#${token}`);
if (location.search === "?navigated") post({ type: "navigated", historyLength: history.length });
