// Inserts a frame as soon as it hears of the one that the parser inserts.
const lines = [];
new MutationObserver(records => {
    for (const node of records.flatMap(record => [...record.addedNodes])) {
        if (node.id !== "parsed") continue;
        lines.push(`parsed frame: browser ${typeof node.contentWindow?.browser}`);
        const inserted = document.createElement("iframe");
        node.before(inserted);
        lines.push(`inserted frame: browser ${typeof inserted.contentWindow?.browser}`);
    }
}).observe(document.body, { childList: true, subtree: true });
