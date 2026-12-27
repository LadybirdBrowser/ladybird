addEventListener("message", async ({ data: ids }) => {
    const lines = [];
    const [a, b, c, d, e, other] = ids;
    // The first window has tabs A through E. The last tab is in a separate window.
    const links = async () => {
        const name = id => "ABCDE"[ids.indexOf(id)] ?? "other";
        const tabs = await Promise.all(ids.map(id => browser.tabs.get(id)));
        return tabs
            .filter(tab => tab.successorTabId !== -1)
            .map(tab => `${name(tab.id)}->${name(tab.successorTabId)}`)
            .join(", ");
    };
    const move = async (label, ...args) => {
        await browser.tabs.moveInSuccession(...args);
        lines.push(`${label}: ${await links()}`);
    };
    const chain = [a, b, c];
    chain.toJSON = () => [a, c];
    await move("chain", chain, d);
    await move("insert after B", [e], b, { append: true, insert: true });
    await move("put D before B", [d], b, { insert: true });
    await move("append to A", [c], a, { append: true });
    await move("skip missing and other window", [a, 999999999, other, c], e);
    await move("cycle", [a, b, c], a);
    await move("no reference", [d, a], { insert: true });
    await move("clear", [a], browser.tabs.TAB_ID_NONE);
    await move("insert an existing successor", [d, b], c, { append: true, insert: true });
    for (const [label, args] of [
        ["duplicate", [[d, a, d]]],
        ["reference in list", [[d, a], a, { append: true }]],
        ["no tabs", [[]]],
        ["invalid option", [[a], b, { insert: "yes" }]],
    ]) {
        let rejected = false;
        try {
            await browser.tabs.moveInSuccession(...args);
        } catch {
            rejected = true;
        }
        lines.push(`${label} rejected: ${rejected}`);
    }
    lines.push(`unchanged: ${await links()}`);
    // Like Firefox, appending replaces the reference's successor even if every
    // member was ignored. Inserting keeps the old end of the chain.
    await move("insert missing tab", [999999999], b, { append: true, insert: true });
    await move("append missing tab", [999999999], b, { append: true });
    await move("append tab in another window", [other], c, { append: true });
    await browser.tabs.remove(ids);
    parent.postMessage(lines, "*");
});
