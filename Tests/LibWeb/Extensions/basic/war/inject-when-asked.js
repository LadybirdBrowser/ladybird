// Runs tabs.executeScript() with the details that the page that embeds this one gives, in the tab that it names, and
// tells that page the result.
addEventListener("message", async event => {
    const { topPattern, details } = event.data;
    const [tab] = await browser.tabs.query({ url: topPattern });
    let result;
    try {
        result = JSON.stringify(await browser.tabs.executeScript(tab.id, details));
    } catch (error) {
        result = `error: ${error.message}`;
    }
    event.source.postMessage({ injected: result }, "*");
});
