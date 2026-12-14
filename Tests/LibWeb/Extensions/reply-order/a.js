// The first background script calls the API, and listens for an event that it makes happen at once. The answers and
// the event come after all the background scripts ran, however many there are.
globalThis.log = ["a"];
// NB: A blocking listener holds the load of a later script until it answers, so it is told at once.
browser.webRequest.onBeforeRequest.addListener(
    () => {
        log.push("saw late");
        return {};
    },
    { urls: ["moz-extension://*/late.js"] },
    ["blocking"]
);
// NB: Two changes are held. The handler of the first makes a third, and spins the event loop while the second still
//     waits: the events run once each, in the order of the changes.
const changes = [];
const changed = new Promise(resolve =>
    browser.storage.onChanged.addListener(change => {
        const key = Object.keys(change)[0];
        changes.push(key);
        if (key === "first") {
            browser.storage.local.set({ third: 3 });
            const request = new XMLHttpRequest();
            request.open("GET", browser.runtime.getURL("war/order.html"), false);
            request.send();
        }
        if (key === "third") {
            log.push(`storage.onChanged ${changes.join(" ")}`);
            resolve();
        }
    })
);
globalThis.answered = Promise.all([
    browser.tabs.query({}).then(() => log.push("tabs.query")),
    browser.storage.local.get().then(() => log.push("storage.local.get")),
    browser.runtime.getPlatformInfo().then(() => log.push("runtime.getPlatformInfo")),
    browser.storage.local.set({ first: crypto.randomUUID() }),
    browser.storage.local.set({ second: crypto.randomUUID() }),
    changed,
]);
browser.runtime.onMessage.addListener(async () => {
    await answered;
    // NB: Every answer and event comes after the last script; only the answers among themselves arrive in an order of
    //     their own, so they are listed sorted.
    const last = log.indexOf("s12");
    const early = log.findIndex((entry, index) => entry.includes(".") && index < last);
    if (early !== -1) return `${log[early]} came before s12`;
    const answers = log.slice(last + 1).sort();
    return `${log.slice(0, last + 1).join(", ")}, then ${answers.join(", ")}`;
});
