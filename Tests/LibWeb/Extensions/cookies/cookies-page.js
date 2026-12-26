// Runs the calls of the cookies API that the test which framed this page asks for, and tells it of cookie changes.
// The second listener should see the original cookie.
browser.cookies.onChanged.addListener(change => (change.cookie.value = "edited"));
browser.cookies.onChanged.addListener(change => parent.postMessage({ changed: change }, "*"));
addEventListener("message", async event => {
    const { id, call, details, extra } = event.data;
    try {
        const args = details === undefined ? extra : [details, ...extra];
        const result = await browser.cookies[call](...args);
        parent.postMessage({ id, result }, "*");
    } catch (error) {
        parent.postMessage({ id, error: error.message }, "*");
    }
});
parent.postMessage({ ready: true }, "*");
