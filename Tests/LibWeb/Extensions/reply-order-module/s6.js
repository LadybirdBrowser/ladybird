// NB: A synchronous request lets the event loop run, which widens the window for an answer to arrive.
const request6 = new XMLHttpRequest();
request6.open("GET", browser.runtime.getURL("war/order.html"), false);
request6.send();
log.push("s6");
