// Runs the calls that the test that framed this page sends: at once, or from the next click on the page, which gives
// the page user activation. Each message names the page by the query of its URL.
const from = location.search;
const post = message => parent.postMessage({ ...message, from }, "*");
let getPermissionLevel;
const run = async command => {
    try {
        switch (command.call) {
            case "fetch":
                await (await fetch(command.url)).text();
                return { result: "read" };
            case "register": {
                // NB: A content script or a user script that runs before the scripts of the page tells the test where
                //     it ran.
                const register = command.userScript ? browser.userScripts.register : browser.contentScripts.register;
                const key = command.userScript ? "injectedUserScript" : "injected";
                const registered = await register({
                    matches: [command.match],
                    js: [{ code: `parent.postMessage({ ${key}: location.pathname }, "*");` }],
                    runAt: "document_start",
                    allFrames: true,
                });
                if (!command.keep) await registered.unregister();
                return { result: "registered" };
            }
            case "block":
                browser.webRequest.onBeforeRequest.addListener(() => ({ cancel: true }), { urls: [command.match] }, [
                    "blocking",
                ]);
                return { result: "listening" };
            case "requestThenCookies": {
                // NB: The namespace of a permission comes as it is granted, in the page that asked for it too.
                const granted = await browser.permissions.request(command.permissions);
                const cookies = await browser.cookies.getAll({});
                return { result: [granted, Array.isArray(cookies), typeof chrome.cookies] };
            }
            case "self": {
                const info = await browser.management.getSelf();
                const cookies = info.permissions.includes("cookies");
                const host = info.hostPermissions.includes("*://other.localhost/*");
                return { result: [cookies, host] };
            }
            case "cookies":
                return { result: [typeof browser.cookies, typeof chrome.cookies] };
            case "hold":
                browser.webRequest.onBeforeRequest.addListener(
                    () => {
                        post({ held: true });
                        return new Promise(() => {});
                    },
                    { urls: [command.match] },
                    ["blocking"]
                );
                return { result: "holding" };
            case "filter":
                browser.webRequest.onBeforeRequest.addListener(
                    details => {
                        // NB: The filter keeps what it reads, so the response waits for it.
                        const filter = browser.webRequest.filterResponseData(details.requestId);
                        filter.ondata = () => post({ filtering: command.match });
                        filter.onerror = () => post({ filterError: filter.error, match: command.match });
                        return {};
                    },
                    { urls: [command.match] },
                    ["blocking"]
                );
                return { result: "filtering" };
            case "notificationLevel":
                getPermissionLevel ??= browser.notifications.getPermissionLevel;
                return { result: await getPermissionLevel() };
            case "chromeNotificationLevel":
                return { result: await new Promise(resolve => chrome.notifications.getPermissionLevel(resolve)) };
            case "hideCurrent": {
                const { id } = await browser.tabs.getCurrent();
                const hidden = await browser.tabs.hide([id]);
                await browser.tabs.show(id);
                return { result: hidden };
            }
            case "hideArguments": {
                const results = [];
                for (const method of ["hide", "show"]) {
                    for (const args of [[[null]], [[], null], [[], () => {}]]) {
                        try {
                            const result = browser.tabs[method](...args);
                            results.push("returned");
                            await result?.catch(() => {});
                        } catch (error) {
                            results.push(error.name);
                        }
                    }
                }
                return { result: results };
            }
            case "hideMissing":
                return { result: await browser.tabs.hide(999999) };
            case "showMissing":
                return { result: await chrome.tabs.show([999999]) };
            case "hide":
                return { result: [typeof browser.tabs.hide, typeof chrome.tabs.hide] };
            default:
                return {
                    result: await browser.permissions[command.call](command.permissions, ...(command.extra ?? [])),
                };
        }
    } catch (error) {
        return { error: error.message };
    }
};
let commandOnClick = null;
document.addEventListener("click", async () => {
    const command = commandOnClick;
    commandOnClick = null;
    post({ answer: await run(command) });
});
addEventListener("message", async event => {
    if (event.data.onClick) {
        commandOnClick = event.data.command;
        post({ armed: true });
        return;
    }
    post({ answer: await run(event.data.command) });
});
// An earlier listener changing the lists should not affect the event we post.
browser.permissions.onAdded.addListener(change => change.permissions.push("edited"));
browser.permissions.onRemoved.addListener(change => change.origins.push("edited"));
browser.permissions.onAdded.addListener(permissions => post({ event: "onAdded", permissions }));
browser.permissions.onRemoved.addListener(permissions => post({ event: "onRemoved", permissions }));
// NB: The events of the permissions still fire in a page that froze its browser namespace.
if (from.endsWith("frozen")) {
    Object.freeze(browser);
    Object.freeze(browser.tabs);
}
post({ ready: true, hasCookies: browser.cookies !== undefined });
