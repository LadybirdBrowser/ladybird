// Requests each URL that the test which opened this page sends it, as a page of the extension, with fetch(),
// XMLHttpRequest, a worker, an image or a frame, and answers with the cookies that the response says the request carried.
const cookiesOf = text => {
    const headers = JSON.parse(text);
    return (headers["Cookie"] ?? headers["cookie"] ?? ["(none)"]).join("; ");
};
const xhr = url =>
    new Promise((resolve, reject) => {
        const request = new XMLHttpRequest();
        request.open("GET", url);
        request.onload = () => resolve(request.responseText);
        request.onerror = () => reject(new TypeError("XMLHttpRequest failed"));
        request.send();
    });
const image = url =>
    new Promise(resolve => {
        const element = new Image();
        element.onload = element.onerror = () => resolve("{}");
        element.src = url;
    });
const inWorker = url =>
    new Promise((resolve, reject) => {
        const worker = new Worker("credentials-worker.js");
        worker.onmessage = event => {
            worker.terminate();
            if (event.data.error) reject(new TypeError("The worker's fetch() failed"));
            else resolve(event.data.text);
        };
        worker.postMessage(url);
    });
// NB: Framed by a page of another site in a top-level page of the extension, it fetches the URL that it was given and
//     answers that page.
const nestedURL = new URLSearchParams(location.search).get("nested");
const answerOfFetch = async url => cookiesOf(await (await fetch(url)).text());
const framed = url =>
    new Promise(resolve => {
        addEventListener("message", function listener(event) {
            if (event.data?.nested === undefined) return;
            removeEventListener("message", listener);
            resolve(JSON.stringify({ Cookie: [event.data.nested] }));
        });
        const frame = document.createElement("iframe");
        frame.src = url;
        document.body.appendChild(frame);
    });
addEventListener("message", async event => {
    if (nestedURL !== null || event.data?.url === undefined) return;
    const { url, kind, credentials } = event.data;
    let answer;
    try {
        let text;
        if (kind === "xhr") text = await xhr(url);
        else if (kind === "image") text = await image(url);
        else if (kind === "frame") text = await framed(url);
        else if (kind === "worker") text = await inWorker(url);
        else text = await (await fetch(url, { credentials })).text();
        answer = cookiesOf(text);
    } catch (error) {
        answer = error.name;
    }
    opener.postMessage({ answer }, "*");
});
if (nestedURL !== null)
    answerOfFetch(nestedURL).then(
        nested => top.postMessage({ nested }, "*"),
        error => top.postMessage({ nested: error.name }, "*")
    );
else opener.postMessage({ answer: "ready" }, "*");
