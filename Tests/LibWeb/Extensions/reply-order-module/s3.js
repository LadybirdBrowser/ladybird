// NB: A synchronous request lets the event loop run, which widens the window for an answer to arrive.
const request3 = new XMLHttpRequest();
request3.open("GET", browser.runtime.getURL("war/order.html"), false);
request3.send();
log.push("s3");
