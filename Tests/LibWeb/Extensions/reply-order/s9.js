// NB: A synchronous request lets the event loop run, which widens the window for an answer to arrive.
const request9 = new XMLHttpRequest();
request9.open("GET", browser.runtime.getURL("war/order.html"), false);
request9.send();
log.push("s9");
