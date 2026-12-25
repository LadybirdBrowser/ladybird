// Registers a content script with contentScripts.register() for the URL that the page that embeds this one names, and
// reports the color of the page at the URL as a script that the scripting API registered sees it.
addEventListener("message", async event => {
    const { id, url } = event.data;
    const lines = [];
    const describe = async promise => {
        try {
            const result = await promise;
            return result === undefined ? "undefined" : JSON.stringify(Object.keys(result));
        } catch (error) {
            return `error: ${error.message}`;
        }
    };
    const matches = [`*://registered.executescript.localhost/*content-scripts-registered-${id}*`];
    await browser.scripting.registerContentScripts([
        { id: `reporter-${id}`, matches, js: ["war/scripting/registered.js"], persistAcrossSessions: false },
    ]);
    let loads = 0;
    const colorOfPage = async () => {
        const load = ++loads;
        const seen = new Promise(resolve => {
            const listener = message => {
                if (message?.kind === "registered" && message.href.endsWith(`${id}?${load}`)) {
                    browser.runtime.onMessage.removeListener(listener);
                    resolve(message.color);
                }
            };
            browser.runtime.onMessage.addListener(listener);
        });
        const tab = await browser.tabs.create({ url: `${url}?${load}`, active: false });
        const color = await seen;
        await browser.tabs.remove(tab.id);
        return color;
    };

    const options = { matches, css: [{ code: "body { color: rgb(7, 8, 9); }" }] };
    const registering = browser.contentScripts.register(options);
    lines.push(`register: ${await describe(registering)}`);
    lines.push(`color: ${await colorOfPage()}`);
    const script = await registering;
    const first = describe(script.unregister());
    const second = describe(script.unregister());
    lines.push(`unregister: ${await first}`);
    lines.push(`unregister while pending: ${await second}`);
    lines.push(`unregister again: ${await describe(script.unregister())}`);
    lines.push(`color after unregister: ${await colorOfPage()}`);

    const file = await browser.contentScripts.register({ matches, css: [{ file: "war/scripting/registered.css" }] });
    lines.push(`color of a file: ${await colorOfPage()}`);
    let withFunction;
    try {
        withFunction = await describe(file.unregister(() => {}));
    } catch (error) {
        withFunction = `threw: ${error.message}`;
    }
    lines.push(`unregister with a function: ${withFunction}`);
    lines.push(`unregister after that: ${await describe(file.unregister())}`);
    lines.push(
        `host without permission: ${await describe(browser.contentScripts.register({ ...options, matches: ["https://example.com/*"] }))}`
    );
    lines.push(
        `file of another: ${await describe(browser.contentScripts.register({ matches, js: [{ file: "https://example.com/a.js" }] }))}`
    );
    lines.push(
        `code and file: ${await describe(browser.contentScripts.register({ matches, js: [{ file: "a.js", code: "1" }] }))}`
    );
    lines.push(`bad pattern: ${await describe(browser.contentScripts.register({ ...options, matches: ["nope"] }))}`);
    lines.push(
        `cookie store: ${await describe(browser.contentScripts.register({ ...options, cookieStoreId: "firefox-container-1" }))}`
    );
    await browser.scripting.unregisterContentScripts({ ids: [`reporter-${id}`] });
    event.source.postMessage(lines, "*");
});
