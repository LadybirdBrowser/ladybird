// When the page asked for it, the first background script stops the background page while the load of the second is
// held. The parser reached the end already, so the second script never runs, and the answers and events that the page
// holds until its scripts ran must arrive all the same.
if (localStorage.getItem("stop")) {
    localStorage.removeItem("stop");
    window.stop();
    browser.runtime.sendMessage("stopped");
}
browser.runtime.onMessage.addListener(message => {
    if (message === "ping") return Promise.resolve(`answered, late ran: ${globalThis.lateRan === true}`);
});
