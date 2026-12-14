// NB: A synchronous request lets the event loop run, which widens the window for an answer to arrive.
const request7 = new XMLHttpRequest();
request7.open("GET", browser.runtime.getURL("war/order.html"), false);
request7.send();
log.push("s7");
