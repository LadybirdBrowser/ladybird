// Puts scripts and style sheets into the tab that the page that embeds this one names, with the scripting API, and
// reports what they did.
addEventListener("message", async event => {
    const { topPattern } = event.data;
    const lines = [];
    const describe = async promise => {
        try {
            const results = await promise;
            if (!Array.isArray(results) || results.length === 0) return JSON.stringify(results);
            return results
                .map(({ frameId, result, error }) => {
                    const frame = frameId === 0 ? "top" : "frame";
                    if (error !== undefined) return `${frame} threw ${error instanceof Error} ${error.message}`;
                    return `${frame} ${JSON.stringify(result)}`;
                })
                .join(", ");
        } catch (error) {
            return `error: ${error.message}`;
        }
    };
    const [tab] = await browser.tabs.query({ url: topPattern });
    const run = (details, target = {}) =>
        describe(browser.scripting.executeScript({ target: { tabId: tab.id, ...target }, ...details }));

    const rejected = async (method, ...args) => {
        try {
            await browser.scripting[method](...args);
            return false;
        } catch (error) {
            return error instanceof TypeError;
        }
    };
    const changeTitle = { target: { tabId: tab.id }, func: () => (document.title = "changed") };
    const wrongTarget = { tabId: tab.id, frameId: 1 };
    lines.push(`misspelled target: ${await rejected("executeScript", { ...changeTitle, target: wrongTarget })}`);
    lines.push(`unknown option: ${await rejected("executeScript", { ...changeTitle, runAt: "document_idle" })}`);
    lines.push(`extra argument: ${await rejected("executeScript", changeTitle, {})}`);
    lines.push(`func: ${await run({ func: () => document.title })}`);
    lines.push(`args: ${await run({ func: (a, b) => `${a} ${b.x}`, args: [1, { x: "two" }] })}`);
    lines.push(`args of a string: ${await run({ func: (...args) => args, args: "document.title = 'changed'" })}`);
    lines.push(`args of an object: ${await run({ func: (...args) => args, args: { a: 1 } })}`);
    lines.push(`args of source text: ${await run({ func: a => a, args: ["`); document.title = 'changed'; (`"] })}`);
    lines.push(
        `args with __proto__: ${await run({
            func: a => [Object.getPrototypeOf(a) === Object.prototype, Object.keys(a), a.polluted],
            args: [JSON.parse('{"__proto__": {"polluted": true}}')],
        })}`
    );
    lines.push(`title after args: ${await run({ func: () => document.title })}`);
    lines.push(`files: ${await run({ files: ["./scripting/first.js", "/war/scripting/second.js"] })}`);
    lines.push(
        `toJSON of an earlier file: ${await run({ files: ["scripting/to-json.js", "scripting/to-json-ran.js"] })}`
    );
    lines.push(`earlier file throws: ${await run({ files: ["scripting/throws.js", "scripting/second.js"] })}`);
    lines.push(`all frames: ${await run({ func: () => location.hostname }, { allFrames: true })}`);
    const documents = await browser.scripting.executeScript({
        target: { tabId: tab.id, allFrames: true },
        func: async () => (await browser.runtime.sendMessage({ kind: "echo" })).sender.documentId,
    });
    lines.push(
        `documents match senders: ${documents.every(({ documentId, result }) => typeof documentId === "string" && documentId === result)}`
    );
    lines.push(`distinct documents: ${documents[0].documentId !== documents[1].documentId}`);
    const [thrown] = await browser.scripting.executeScript({
        target: { tabId: tab.id },
        func: () => {
            throw new Error("failed");
        },
    });
    lines.push(
        `document on error: ${thrown.error.message}, ${typeof thrown.documentId === "string" && thrown.documentId === documents[0].documentId}`
    );
    const topId = documents[0].documentId;
    const frameDocumentId = documents[1].documentId;
    lines.push(
        `frame document twice: ${await run({ func: () => location.hostname }, { documentIds: [frameDocumentId, frameDocumentId] })}`
    );
    lines.push(`no documents: ${await run({ func: () => 1 }, { documentIds: [] })}`);
    lines.push(`invalid world without documents: ${await run({ func: () => 1, world: "BAD" }, { documentIds: [] })}`);
    lines.push(`bad document ID: ${await run({ func: () => 1 }, { documentIds: ["xyz"] })}`);
    lines.push(
        `missing document: ${await run(
            { func: () => (document.title = "should not run") },
            { documentIds: [topId, "1".repeat(32)] }
        )}`
    );
    lines.push(`title after missing document: ${await run({ func: () => document.title }, { documentIds: [topId] })}`);
    lines.push(`document and frame: ${await run({ func: () => 1 }, { documentIds: [topId], frameIds: [0] })}`);
    lines.push(`document and all frames: ${await run({ func: () => 1 }, { documentIds: [topId], allFrames: true })}`);
    lines.push(`frame 0: ${await run({ func: () => location.hostname }, { frameIds: [0] })}`);
    lines.push(`no frames: ${await run({ func: () => 1 }, { frameIds: [] })}`);
    lines.push(
        `invalid timing without frames: ${await run({ func: () => 1, injectImmediately: "yes" }, { frameIds: [] })}`
    );
    lines.push(`no such frame: ${await run({ func: () => 1 }, { frameIds: [0, 2 ** 53] })}`);
    lines.push(`undefined: ${await run({ func: () => undefined })}`);
    const [cloned] = await browser.scripting.executeScript({
        target: { tabId: tab.id },
        world: "MAIN",
        func: async () => ({ bytes: new Uint8Array([5, 6]), missing: undefined, number: NaN, re: /abc/i, big: 42n }),
    });
    const data = cloned.result;
    lines.push(`bytes: ${data?.bytes instanceof Uint8Array && data.bytes.join(",")}`);
    lines.push(
        `properties: ${!!data && Object.hasOwn(data, "missing")}, ${Number.isNaN(data?.number)}, ${data?.re}, ${data?.big === 42n}`
    );
    lines.push(`uncloneable: ${await run({ func: () => () => null })}`);
    for (const failTop of [false, true]) {
        try {
            const results = await browser.scripting.executeScript({
                target: { tabId: tab.id, allFrames: true },
                func: failTop => ((window === top) === failTop ? () => null : "ok"),
                args: [failTop],
            });
            const failed = results[failTop ? 0 : 1];
            const other = results[failTop ? 1 : 0];
            const matched = results.every(
                ({ frameId, documentId }, i) =>
                    frameId === documents[i].frameId && documentId === documents[i].documentId
            );
            lines.push(
                `uncloneable ${failTop ? "top" : "child"}: ${matched}, ${failed.error instanceof Error}, ${"result" in failed}, ${other.result}`
            );
        } catch (error) {
            lines.push(`lost both results: ${error.message}`);
        }
    }
    const [json] = await chrome.scripting.executeScript({ target: { tabId: tab.id }, func: () => undefined });
    lines.push(`chrome undefined: ${json.result === null}`);
    lines.push(
        `throws: ${await run({
            func: () => {
                throw new Error("thrown");
            },
        })}`
    );
    lines.push(`promise: ${await run({ func: () => new Promise(resolve => setTimeout(() => resolve("later"))) })}`);
    lines.push(`rejected promise: ${await run({ func: () => Promise.reject(new TypeError("rejected")) })}`);
    lines.push(`isolated world: ${await run({ func: () => typeof pageGlobal })}`);
    lines.push(`main world: ${await run({ func: () => typeof pageGlobal, world: "MAIN" })}`);
    lines.push(`main world API: ${await run({ func: () => typeof browser, world: "MAIN" })}`);
    lines.push(`injectImmediately: ${await run({ func: () => 3, injectImmediately: true })}`);

    const color = () => run({ func: () => getComputedStyle(document.body).color });
    const css = { target: { tabId: tab.id }, css: "body { color: rgb(1, 2, 3) }" };
    const wrongFrame = { ...css, target: wrongTarget };
    const emptyTarget = { tabId: tab.id, documentIds: [] };
    const invalidOrigin = { ...css, target: emptyTarget, origin: "BAD" };
    lines.push(`invalid origin without documents: ${await describe(browser.scripting.insertCSS(invalidOrigin))}`);
    lines.push(`invalid insert: ${await rejected("insertCSS", wrongFrame)}, color ${await color()}`);
    lines.push(`insertCSS: ${await describe(browser.scripting.insertCSS(css))}, color ${await color()}`);
    const wrongOrigin = { ...css, cssOrigin: "user" };
    lines.push(`invalid removal: ${await rejected("removeCSS", wrongOrigin)}, color ${await color()}`);
    lines.push(`removeCSS: ${await describe(browser.scripting.removeCSS(css))}, color ${await color()}`);
    const sheet = { target: css.target, files: Object.freeze(["scripting/registered.css"]) };
    lines.push(`insertCSS file: ${await describe(browser.scripting.insertCSS(sheet))}, color ${await color()}`);
    const sameSheet = { target: css.target, files: ["./scripting/registered.css"] };
    lines.push(`removeCSS file: ${await describe(browser.scripting.removeCSS(sameSheet))}, color ${await color()}`);
    const frameCss = { ...css, target: { tabId: tab.id, documentIds: [frameDocumentId] } };
    const colors = () => run({ func: () => getComputedStyle(document.body).color }, { allFrames: true });
    lines.push(`insertCSS by document: ${await describe(browser.scripting.insertCSS(frameCss))}, ${await colors()}`);
    lines.push(`removeCSS by document: ${await describe(browser.scripting.removeCSS(frameCss))}, ${await colors()}`);
    const userCss = { ...css, origin: "USER" };
    lines.push(
        `insertCSS of the user origin: ${await describe(browser.scripting.insertCSS(userCss))}, color ${await color()}`
    );
    lines.push(
        `removeCSS of the author origin: ${await describe(browser.scripting.removeCSS(css))}, color ${await color()}`
    );
    lines.push(
        `removeCSS of the user origin: ${await describe(browser.scripting.removeCSS(userCss))}, color ${await color()}`
    );

    lines.push(`func and files: ${await run({ func: () => 1, files: ["scripting/first.js"] })}`);
    lines.push(`neither: ${await run({})}`);
    lines.push(`args with files: ${await run({ files: ["scripting/first.js"], args: [1] })}`);
    lines.push(`file of another: ${await run({ files: ["https://example.com/a.js"] })}`);
    lines.push(`missing file: ${await run({ files: ["scripting/missing.js"] })}`);
    lines.push(`allFrames and frameIds: ${await run({ func: () => 1 }, { allFrames: true, frameIds: [0] })}`);
    const ownTab = await browser.tabs.getCurrent();
    lines.push(
        `tab without host permission: ${ownTab ? await run({ func: () => 1 }, { tabId: ownTab.id }) : "not in a tab"}`
    );
    lines.push(`no tab: ${await run({ func: () => 1 }, { tabId: 2 ** 50 })}`);
    lines.push(
        `callback: ${await new Promise(resolve => chrome.scripting.executeScript({ target: { tabId: tab.id }, func: () => 4 }, results => resolve(results[0].result)))}`
    );
    event.source.postMessage(lines, "*");
});
