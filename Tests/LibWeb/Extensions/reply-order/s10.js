// NB: A synchronous request lets the event loop run, which widens the window for an answer to arrive.
const request10 = new XMLHttpRequest();
request10.open("GET", browser.runtime.getURL("war/order.html"), false);
request10.send();
log.push("s10");
