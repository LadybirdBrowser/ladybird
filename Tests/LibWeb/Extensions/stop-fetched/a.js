// When the page asked for it, the first background script stops the background page after the second was fetched. The
// second script still runs, and a message that the page sent while the scripts loaded arrives after it ran.
import "./c.js";

globalThis.order = ["a"];
if (localStorage.getItem("stop")) {
    localStorage.removeItem("stop");
    window.stop();
}
