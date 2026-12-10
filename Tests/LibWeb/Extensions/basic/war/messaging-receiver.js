// A page of the extension that takes away the built-ins of arrays that a surface script could use, and still gets the
// messages of the page that embeds it, whose ID the fragment names.
const page = location.hash.substring(1);
for (const name of ["includes", "indexOf", "push", "slice", "splice"]) delete Array.prototype[name];
delete Array.prototype[Symbol.iterator];

browser.runtime.onMessage.addListener((message, sender, sendResponse) => {
    if (message?.page !== page) return;
    if (message.kind === "receiver") sendResponse("received without the iterator of arrays");
    // NB: The page keeps these messages waiting until it goes away.
    if (message.kind === "hold") return true;
});
parent.postMessage("receiver ready", "*");
