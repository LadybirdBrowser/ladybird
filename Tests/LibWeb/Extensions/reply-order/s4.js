// NB: A synchronous request lets the event loop run, which widens the window for an answer to arrive.
const request4 = new XMLHttpRequest();
request4.open("GET", browser.runtime.getURL("war/order.html"), false);
request4.send();
log.push("s4");
