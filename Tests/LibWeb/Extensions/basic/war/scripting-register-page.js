// Registers a content script for the URL that the page that embeds this one names, with the scripting API, opens the URL
// in a tab, and reports what the content script saw there.
addEventListener("message", async event => {
    const { id, url } = event.data;
    const lines = [];
    const scriptId = `registered-${id}`;
    const script = {
        id: scriptId,
        matches: [`*://registered.executescript.localhost/*scripting-registered-${id}*`],
        js: Object.freeze(["./scripting/registered.js"]),
        css: ["/war/scripting/registered.css"],
        cssOrigin: "user",
        persistAcrossSessions: false,
    };
    const before = browser.scripting.getRegisteredContentScripts({ ids: [scriptId] });

    lines.push(`register: ${await describe(browser.scripting.registerContentScripts([script]))}`);
    lines.push(`get before register: ${await describe(before)}`);
    const registrations = browser.scripting.getRegisteredContentScripts({ ids: [scriptId] });
    lines.push(`get by ID: ${await describe(registrations)}`);
    lines.push(`update from get: ${await describe(browser.scripting.updateContentScripts(await registrations))}`);
    lines.push(`register again: ${await describe(browser.scripting.registerContentScripts([script]))}`);
    lines.push(
        `register twice: ${await describe(
            browser.scripting.registerContentScripts([
                { ...script, id: `${scriptId}-2` },
                { ...script, id: `${scriptId}-2` },
            ])
        )}`
    );
    lines.push(`invalid ID: ${await describe(browser.scripting.registerContentScripts([{ ...script, id: "_x" }]))}`);
    lines.push(
        `no files: ${await describe(browser.scripting.registerContentScripts([{ id: `${scriptId}-3`, matches: script.matches }]))}`
    );
    lines.push(
        `file of another: ${await describe(browser.scripting.registerContentScripts([{ ...script, id: `${scriptId}-4`, js: ["https://example.com/a.js"] }]))}`
    );
    lines.push(
        `update: ${await describe(
            browser.scripting.updateContentScripts([
                { id: scriptId, runAt: "document_end", css: ["scripting/registered.css"] },
            ])
        )}`
    );
    lines.push(`update of none: ${await describe(browser.scripting.updateContentScripts([{ id: `${scriptId}-5` }]))}`);
    const [updated] = await browser.scripting.getRegisteredContentScripts({ ids: [scriptId] });
    lines.push(
        `after update: runAt ${updated.runAt}, js ${JSON.stringify(updated.js)}, css ${JSON.stringify(updated.css)}, cssOrigin ${updated.cssOrigin}`
    );

    const seen = new Promise(resolve => {
        browser.runtime.onMessage.addListener(message => {
            if (message?.kind === "registered" && message.href.includes(id)) resolve(message);
        });
    });
    const tab = await browser.tabs.create({ url, active: false });
    const message = await seen;
    lines.push(`content script: color ${message.color}, page global ${message.pageGlobal}`);
    await browser.tabs.remove(tab.id);

    lines.push(
        `unregister of none: ${await describe(browser.scripting.unregisterContentScripts({ ids: [`${scriptId}-6`] }))}`
    );
    for (const [description, method, ...args] of [
        ["unknown key", "registerContentScripts", [{ ...script, id: `${scriptId}-bad`, match: script.matches }]],
        ["unknown key", "updateContentScripts", [{ id: scriptId, runAT: "document_start", allFrames: true }]],
        ["extra argument", "updateContentScripts", [{ id: scriptId, runAt: "document_start" }], []],
        ["unknown key", "getRegisteredContentScripts", { id: scriptId }],
        ["invalid ID", "unregisterContentScripts", { ids: [42] }],
        ["unknown key", "unregisterContentScripts", { id: scriptId }],
        ["Map", "unregisterContentScripts", new Map([["ids", [scriptId]]])],
        ["extra argument", "unregisterContentScripts", null, { ids: [scriptId] }],
    ]) {
        try {
            await browser.scripting[method](...args);
        } catch (error) {
            lines.push(`${method} with ${description}: ${error.name}`);
        }
    }
    await browser.scripting.unregisterContentScripts({ ids: [] });
    const stillRegistered = await browser.scripting.getRegisteredContentScripts({ ids: [scriptId, `${scriptId}-bad`] });
    lines.push(`after bad and empty filters: ${stillRegistered.length}`);
    const [remaining] = stillRegistered;
    lines.push(`unchanged: runAt ${remaining.runAt}, allFrames ${remaining.allFrames}`);
    lines.push(`unregister: ${await describe(browser.scripting.unregisterContentScripts({ ids: [scriptId] }))}`);
    lines.push(
        `get after unregister: ${await describe(browser.scripting.getRegisteredContentScripts({ ids: [scriptId] }))}`
    );
    // NB: The output names the ID of this copy of the test as <id>, so that it is the same for each copy.
    event.source.postMessage(
        lines.map(line => line.replaceAll(id, "<id>")),
        "*"
    );
});
