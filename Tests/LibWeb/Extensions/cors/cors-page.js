// Fetches each URL that the test that framed this page sends it, as a page of the extension, and answers with what it
// read.
addEventListener("message", async event => {
    let answer;
    try {
        const response = await fetch(event.data);
        answer = `${response.status} ${await response.text()}`;
    } catch (error) {
        answer = `${error.name}: ${error.message}`;
    }
    parent.postMessage({ answer }, "*");
});
parent.postMessage({ answer: "ready" }, "*");
