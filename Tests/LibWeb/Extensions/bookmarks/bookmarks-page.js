// Runs the calls of the bookmarks API that the test which framed this page asks for.
addEventListener("message", async event => {
    const { id, call, args } = event.data;
    try {
        parent.postMessage({ id, result: await browser.bookmarks[call](...args) }, "*");
    } catch (error) {
        parent.postMessage({ id, error: error.message }, "*");
    }
});
parent.postMessage({ ready: true }, "*");
