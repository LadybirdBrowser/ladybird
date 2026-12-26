addEventListener("message", async ({ data }) => {
    if (data === "query") {
        const [short, long] = await Promise.all([
            browser.idle.queryState(15),
            new Promise(resolve => chrome.idle.queryState(60, resolve)),
        ]);
        parent.postMessage({ result: [short, long] }, "*");
    }
});
parent.postMessage({ ready: true }, "*");
