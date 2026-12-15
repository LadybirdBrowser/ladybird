// Answers a page of the extension with what string compilation gives in the background page.
let result;
try {
    result = new Function('return "allowed"')();
} catch (error) {
    result = error.name;
}
browser.runtime.onMessage.addListener(() => Promise.resolve(result));
