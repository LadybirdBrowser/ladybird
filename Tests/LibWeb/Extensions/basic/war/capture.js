async function report(tab, change) {
    const matches = async query => (await browser.tabs.query(query)).some(other => other.id === tab.id);
    const lines = [];
    if (change) lines.push(`onUpdated: camera ${change.camera}, microphone ${change.microphone}`);
    for (const key of ["camera", "microphone"]) {
        const active = await matches({ [key]: true });
        const inactive = await matches({ [key]: false });
        lines.push(`${key}: ${tab.sharingState?.[key]}, matches true: ${active}, matches false: ${inactive}`);
    }
    parent.postMessage(lines, "*");
}

addEventListener("message", async () => {
    const current = await browser.tabs.getCurrent();
    browser.tabs.onUpdated.addListener((id, change, tab) => {
        if (id === current.id && change.sharingState) report(tab, change.sharingState);
    });
    await report(current);
});
