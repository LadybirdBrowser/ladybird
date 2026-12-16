// Fetches each URL that the test that framed this page sends it, with the options that it sends along, if any, as a
// page of the extension, and answers with what it read. A URL sent as `frame` is loaded in a frame of this page instead.
addEventListener("message", async event => {
    if (event.data?.frame) {
        const frame = document.createElement("iframe");
        frame.onload = () => parent.postMessage({ answer: "loaded" }, "*");
        frame.src = event.data.frame;
        document.body.appendChild(frame);
        return;
    }
    const { url, init } = typeof event.data === "string" ? { url: event.data } : event.data;
    let answer;
    try {
        const response = await fetch(url, init);
        answer = `${response.status} ${await response.text()}`;
    } catch (error) {
        answer = `${error.name}: ${error.message}`;
    }
    parent.postMessage({ answer }, "*");
});
parent.postMessage({ answer: "ready" }, "*");
