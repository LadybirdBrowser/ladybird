// The first background script calls the API, and listens for an event that it makes happen at once. The answers and
// the event come after all the background scripts ran, however many there are.
globalThis.log = ["a"];
const changed = new Promise(resolve =>
    browser.storage.onChanged.addListener(() => {
        log.push("storage.onChanged");
        resolve();
    })
);
globalThis.answered = Promise.all([
    browser.tabs.query({}).then(() => log.push("tabs.query")),
    browser.storage.local.get().then(() => log.push("storage.local.get")),
    browser.runtime.getPlatformInfo().then(() => log.push("runtime.getPlatformInfo")),
    browser.storage.local.set({ started: crypto.randomUUID() }),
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
