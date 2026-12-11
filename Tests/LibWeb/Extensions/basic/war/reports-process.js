// Reports which process hosts this extension page: to the page that embeds it, or, from a tab of its own, through the
// test server whose URL the fragment names, along with the ID of the test run.
const processId = internals.webContentProcessId();
if (parent !== self) {
    parent.postMessage({ processId }, "*");
} else {
    const { baseURL, runId } = JSON.parse(decodeURIComponent(location.hash.substring(1)));
    fetch(`${baseURL}/echo`, {
        method: "POST",
        mode: "no-cors",
        body: JSON.stringify({
            method: "GET",
            path: `/echo/extension-tab-process-${runId}`,
            status: 200,
            headers: { "Access-Control-Allow-Origin": "*" },
            body: String(processId),
        }),
    })
        .then(() => fetch(`${baseURL}/unblock/extension-tab-process-${runId}`, { mode: "no-cors" }))
        .then(() => close());
}
