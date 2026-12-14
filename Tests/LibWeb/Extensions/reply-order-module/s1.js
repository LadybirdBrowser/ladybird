// NB: A synchronous request lets the event loop run, which widens the window for an answer to arrive.
const request1 = new XMLHttpRequest();
request1.open("GET", browser.runtime.getURL("war/order.html"), false);
request1.send();
log.push("s1");
