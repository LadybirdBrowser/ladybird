// Fetches each URL that the test sends it, as a page of the extension or in a worker of that page, and answers the top
// page, which is the test, with what it read, or loads the URL in a frame. The test either frames this page or frames a page that does.
const read = async url => {
    try {
        const response = await fetch(url);
        return `${response.status} ${await response.text()}`;
    } catch (error) {
        return `${error.name}: ${error.message}`;
    }
};
if (self.document) {
    const worker = new Worker("page.js");
    addEventListener("message", async event => {
        const { url, inWorker, inFrame } = event.data;
        // The framed document answers the test itself.
        if (inFrame) {
            const frame = document.createElement("iframe");
            frame.src = url;
            document.documentElement.appendChild(frame);
            return;
        }
        let answer;
        if (inWorker) {
            worker.postMessage(url);
            answer = await new Promise(resolve => (worker.onmessage = answer => resolve(answer.data)));
        } else {
            answer = await read(url);
        }
        top.postMessage({ answer }, "*");
    });
    top.postMessage({ answer: "ready" }, "*");
} else {
    addEventListener("message", async event => postMessage(await read(event.data)));
}
