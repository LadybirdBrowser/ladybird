// NB: A synchronous request lets the event loop run, which widens the window for an answer to arrive.
const request5 = new XMLHttpRequest();
request5.open("GET", browser.runtime.getURL("war/order.html"), false);
request5.send();
log.push("s5");
