// NB: A synchronous request lets the event loop run, which widens the window for an answer to arrive.
const request11 = new XMLHttpRequest();
request11.open("GET", browser.runtime.getURL("war/order.html"), false);
request11.send();
log.push("s11");
