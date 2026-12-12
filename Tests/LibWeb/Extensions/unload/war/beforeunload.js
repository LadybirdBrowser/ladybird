// A page of the extension that asks to stay open as it would unload, as a page with unsaved changes would.
addEventListener("beforeunload", event => {
    event.preventDefault();
    event.returnValue = "Stay";
});
internals.grantTransientActivation();
opener.postMessage({ id: browser.runtime.id, step: "beforeunload page", value: "ready" }, "*");
