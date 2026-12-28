// Duplicates a tab whose frame has pushed entries, and reports where the copy's frame is before and after going back.
addEventListener("message", async ({ data: url }) => {
    const { tabs } = browser;
    const lines = [];
    const state = async id => {
        const results = await tabs.executeScript(id, {
            allFrames: true,
            code: "[top === self, location.hash, history.length, document.title]",
        });
        const frame = results.find(([isTop]) => !isTop);
        return frame
            ? `${results.length} frames, frame at ${frame[1] || "no fragment"}, length ${frame[2]}, title "${frame[3]}"`
            : "no frame";
    };
    const waitForState = async (id, expected) => {
        let last;
        for (const deadline = performance.now() + 5000; performance.now() < deadline; ) {
            last = await state(id).catch(error => error.message);
            if (last === expected) break;
            await new Promise(resolve => setTimeout(resolve, 20));
        }
        return last;
    };

    const tab = await tabs.create({ url, active: false });
    lines.push(`loaded: ${await waitForState(tab.id, '2 frames, frame at no fragment, length 1, title "frame"')}`);
    await tabs.executeScript(tab.id, {
        allFrames: true,
        code: "if (top !== self) postMessage('push', '*');",
    });
    lines.push(`pushed: ${await waitForState(tab.id, '2 frames, frame at #two, length 3, title "pushed"')}`);

    const copy = await tabs.duplicate(tab.id, { active: false });
    lines.push(`copy: ${await waitForState(copy.id, '2 frames, frame at #two, length 3, title "frame"')}`);
    await tabs.goBack(copy.id);
    lines.push(
        `copy after going back: ${await waitForState(copy.id, '2 frames, frame at #one, length 3, title "frame"')}`
    );
    lines.push(`original: ${await state(tab.id)}`);

    await tabs.remove([tab.id, copy.id]);
    parent.postMessage(lines, "*");
});
