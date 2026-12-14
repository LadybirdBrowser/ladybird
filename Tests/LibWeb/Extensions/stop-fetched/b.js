// NB: The module that both scripts import is fetched only after this script was, so its request tells the page that
//     this script was fetched.
import "./c.js";

globalThis.order.push("b");
browser.runtime.onMessage.addListener(message => {
    if (message === "ping") return Promise.resolve(`answered after ${globalThis.order.join(",")}`);
});
