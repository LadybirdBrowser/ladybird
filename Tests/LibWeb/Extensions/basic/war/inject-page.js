// Puts scripts and style sheets into the tab that the page that embeds this one names, with tabs.executeScript(),
// tabs.insertCSS() and tabs.removeCSS(), and reports what they did.
addEventListener("message", async event => {
    const { id, topPattern } = event.data;
    const lines = [];
    const [tab] = await browser.tabs.query({ url: topPattern });
    const run = (details, tabId = tab.id) => describe(browser.tabs.executeScript(tabId, details));

    await new Promise(resolve => {
        const result = browser.tabs.executeScript(tab.id, { file: "/content/callback.js" }, first => {
            browser.tabs.executeScript(tab.id, { code: "injectedValue + 1" }, second => {
                lines.push(`callbacks: ${JSON.stringify(first)}, ${JSON.stringify(second)}`);
                resolve();
            });
        });
        lines.push(`injection return: ${typeof result}`);
    });

    const rejected = async (method, ...args) => {
        try {
            await browser.tabs[method](tab.id, ...args);
            return false;
        } catch (error) {
            return error instanceof TypeError;
        }
    };
    const changeTitle = { code: "document.title = 'changed'" };
    lines.push(`misspelled frame: ${await rejected("executeScript", { ...changeTitle, frameID: 1 })}`);
    lines.push(`extra argument: ${await rejected("executeScript", changeTitle, {})}`);
    lines.push(`code: ${await run({ code: "document.title" })}`);
    lines.push(`all frames: ${await run({ code: "location.hostname", allFrames: true })}`);
    lines.push(`frame 0: ${await run({ code: "location.hostname", frameId: 0 })}`);
    lines.push(`no such frame: ${await run({ code: "1", frameId: 2 ** 53 })}`);
    const [value] = await browser.tabs.executeScript(tab.id, { code: "undefined" });
    lines.push(`undefined: ${value === undefined}`);
    const [map] = await browser.tabs.executeScript(tab.id, { code: "new Map([[1, new Date(42)]])" });
    lines.push(`cloned result: ${map instanceof Map && map.get(1) instanceof Date && map.get(1).getTime() === 42}`);
    const changePage = "document.body.dataset.count = Number(document.body.dataset.count || 0) + 1; () => 1";
    lines.push(`uncloneable result: ${await run({ code: changePage })}`);
    lines.push(`injection count: ${await run({ code: "Number(document.body.dataset.count)" })}`);
    lines.push(`uncloneable child: ${await run({ code: "window === top ? 42 : () => 1", allFrames: true })}`);
    lines.push(`uncloneable parent: ${await run({ code: "window === top ? document.body : 43", allFrames: true })}`);
    lines.push(`page globals: ${await run({ code: "typeof pageGlobal" })}`);
    lines.push(
        `enums: ${await run({ code: "[browser.runtime.PlatformOs.LINUX, typeof browser.runtime.ContextType, typeof browser.extension.ViewType]" })}`
    );
    // Only the chrome API calls toJSON() on this result. The call navigates the tab.
    const navigatingResult = { code: "({ toJSON() { location.hash = 'x'; return 1; } })" };
    lines.push(`cloned without toJSON: ${await run(navigatingResult)}, hash ${await run({ code: "location.hash" })}`);
    lines.push(`result that navigates: ${await describe(chrome.tabs.executeScript(tab.id, navigatingResult))}`);

    await run({ file: "./scripting/first.js" });
    lines.push(`relative file: ${await run({ file: "scripting/second.js" })}`);

    const fromInjected = new Promise(resolve => {
        browser.runtime.onMessage.addListener(message => {
            if (message?.kind === "injected" && message.id === id) resolve(message.hostname);
        });
    });
    lines.push(`set testId: ${await run({ code: `var testId = ${JSON.stringify(id)};` })}`);
    lines.push(`file: ${await run({ file: "../content/injected.js" })}`);
    lines.push(`message from the injected script: ${await fromInjected}`);
    lines.push(`message to the injected script: ${await describe(browser.tabs.sendMessage(tab.id, `ping ${id}`))}`);

    const color = () => run({ code: "getComputedStyle(document.body).color" });
    const css = { code: "body { color: rgb(1, 2, 3) }" };
    const badSheet = { ...css, allFrame: true };
    lines.push(`invalid insert: ${await rejected("insertCSS", badSheet)}, color ${await color()}`);
    lines.push(`insertCSS: ${await describe(browser.tabs.insertCSS(tab.id, css))}, color ${await color()}`);
    lines.push(`invalid removal: ${await rejected("removeCSS", badSheet)}, color ${await color()}`);
    lines.push(`removeCSS: ${await describe(browser.tabs.removeCSS(tab.id, css))}, color ${await color()}`);
    const sheet = { file: "scripting/registered.css" };
    lines.push(`insertCSS file: ${await describe(browser.tabs.insertCSS(tab.id, sheet))}, color ${await color()}`);
    const sameSheet = { file: "./scripting/registered.css" };
    lines.push(`removeCSS file: ${await describe(browser.tabs.removeCSS(tab.id, sameSheet))}, color ${await color()}`);
    // NB: The page put in a style sheet with this text, which the extension does not take out.
    const background = () => run({ code: "getComputedStyle(document.body).backgroundColor" });
    const pageCss = { code: "body { background-color: rgb(4, 5, 6) }" };
    lines.push(
        `removeCSS of a sheet of another: ${await describe(browser.tabs.removeCSS(tab.id, pageCss))}, background ${await background()}`
    );

    lines.push(`throws: ${await run({ code: "throw new Error('thrown')" })}`);
    lines.push(`code and file: ${await run({ code: "1", file: "../content/injected.js" })}`);
    lines.push(`missing file: ${await run({ file: "../content/missing.js" })}`);
    lines.push(`runAt: ${await run({ code: "1", runAt: "later" })}`);
    const ownTab = await browser.tabs.getCurrent();
    lines.push(`tab without host permission: ${ownTab ? await run({ code: "1" }, ownTab.id) : "not in a tab"}`);
    lines.push(`no tab: ${await run({ code: "1" }, 2 ** 50)}`);

    // NB: document.open() makes the document load again, so a script for when it is idle waits until it goes away.
    lines.push(`document.open: ${await run({ code: "document.open(); 1" })}`);
    const waiting = run({ code: "2", runAt: "document_idle" });
    const waitingCss = describe(
        browser.tabs.insertCSS(tab.id, { code: "body { color: rgb(7, 8, 9) }", runAt: "document_idle" })
    );
    lines.push(`reload: ${await run({ code: "location.reload()", runAt: "document_start" })}`);
    lines.push(`waiting when the document went away: ${await waiting}`);
    lines.push(`insertCSS waiting when the document went away: ${await waitingCss}`);
    event.source.postMessage(lines, "*");
});
