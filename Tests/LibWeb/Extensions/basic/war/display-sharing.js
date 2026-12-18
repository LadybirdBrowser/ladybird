let reportedScreen;

async function report(tab, change) {
    reportedScreen = tab.sharingState?.screen;
    const matched = [];
    for (const screen of [true, false, "Screen", "Window", "Application"]) {
        if ((await browser.tabs.query({ screen })).some(other => other.id === tab.id))
            matched.push(JSON.stringify(screen));
    }
    const lines = [];
    if (change) lines.push(`onUpdated: screen ${change.screen}`);
    lines.push(`screen: ${reportedScreen}, matched by ${matched.join(", ")}`);
    parent.postMessage(lines, "*");
}

addEventListener("message", async () => {
    const current = await browser.tabs.getCurrent();
    // NB: What an earlier test captured can stop while this one runs, which changes the sharing state but not its screen.
    browser.tabs.onUpdated.addListener((id, change, tab) => {
        if (id === current.id && change.sharingState && change.sharingState.screen !== reportedScreen)
            report(tab, change.sharingState);
    });
    await report(current);
});
