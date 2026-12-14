// NB: A synchronous request lets the event loop run, which widens the window for an answer to arrive.
const request2 = new XMLHttpRequest();
request2.open("GET", browser.runtime.getURL("war/order.html"), false);
request2.send();
log.push("s2");
