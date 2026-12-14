// A synchronous request lets the event loop run, which must not run an inserted script in the middle of this one.
const request = new XMLHttpRequest();
request.open("GET", browser.runtime.getURL("war/order.html"), false);
request.send();
order.push("b");
