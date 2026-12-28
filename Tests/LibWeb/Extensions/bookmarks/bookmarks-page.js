// Runs the calls of the bookmarks API that the test which framed this page asks for.
const events = ["onCreated", "onChanged", "onMoved", "onRemoved"];
for (const name of events) {
    const event = browser.bookmarks[name];
    if (!event) continue;
    event.addListener((id, info) => (info.title = "edited by another listener"));
    event.addListener((id, info) => parent.postMessage({ event: name, id, info }, "*"));
}
addEventListener("message", async event => {
    const { id, call, args } = event.data;
    try {
        // Functions cannot cross postMessage, so install the hook in the extension.
        for (const value of Array.isArray(args[0]) ? args[0] : [args[0]]) {
            if (value?.serializeAs) value.toJSON = () => value.serializeAs;
        }
        const details = args.at(-1);
        for (const field of ["url", "parentId", "title", "type"]) {
            if (details?.[field]?.omitFromJSON) details[field].toJSON = () => undefined;
        }
        parent.postMessage({ id, result: await browser.bookmarks[call](...args) }, "*");
    } catch (error) {
        parent.postMessage({ id, error: error.message }, "*");
    }
});
parent.postMessage(
    {
        ready: true,
        events: events.every(name => browser.bookmarks[name]),
        types: browser.bookmarks.BookmarkTreeNodeType,
        unmodifiable: chrome.bookmarks.BookmarkTreeNodeUnmodifiable,
    },
    "*"
);
