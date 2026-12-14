// NB: A synchronous request lets the event loop run, which widens the window for an answer to arrive.
const request6 = new XMLHttpRequest();
request6.open("GET", browser.runtime.getURL("war/order.html"), false);
request6.send();
// NB: The script that this writes loads only once the blocking listener of the first script answers.
document.write('<script src="late.js"></script>');
log.push("s6");
