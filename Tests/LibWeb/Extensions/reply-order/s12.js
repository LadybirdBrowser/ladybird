// NB: A synchronous request lets the event loop run, which widens the window for an answer to arrive.
const request12 = new XMLHttpRequest();
request12.open("GET", browser.runtime.getURL("war/order.html"), false);
request12.send();
log.push("s12");
