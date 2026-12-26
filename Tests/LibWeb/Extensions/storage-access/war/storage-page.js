// Runs the storage calls that the test that framed this page sends it, as a page of the extension, and answers each.
addEventListener("message", async event => {
    const [area, functionName, ...args] = event.data;
    let value;
    try {
        value = `resolved ${JSON.stringify(await chrome.storage[area][functionName](...args))}`;
    } catch (error) {
        value = `rejected: ${error.message}`;
    }
    parent.postMessage({ answer: value }, "*");
});
const levels = browser.storage.AccessLevel;
parent.postMessage(
    { answer: "ready", levels: `${levels?.TRUSTED_AND_UNTRUSTED_CONTEXTS}, ${levels?.TRUSTED_CONTEXTS}` },
    "*"
);
