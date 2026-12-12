// Runs the storage calls that the test that framed this page sends it, as a page of the extension, and answers each.
addEventListener("message", async event => {
    const [area, functionName, argument] = event.data;
    let value;
    try {
        value = `resolved ${JSON.stringify(await chrome.storage[area][functionName](argument))}`;
    } catch (error) {
        value = `rejected: ${error.message}`;
    }
    parent.postMessage({ answer: value }, "*");
});
parent.postMessage({ answer: "ready" }, "*");
