// Runs the calls of the cookies API that the test which framed this page asks for, and tells it of cookie changes.
browser.cookies.onChanged.addListener(change => parent.postMessage({ changed: change }, "*"));
addEventListener("message", async event => {
    const { id, call, details } = event.data;
    try {
        const result = await (details === undefined ? browser.cookies[call]() : browser.cookies[call](details));
        parent.postMessage({ id, result }, "*");
    } catch (error) {
        parent.postMessage({ id, error: error.message }, "*");
    }
});
parent.postMessage({ ready: true }, "*");
