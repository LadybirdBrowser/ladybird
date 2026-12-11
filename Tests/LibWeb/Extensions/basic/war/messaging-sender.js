// A page of the extension that sends as many messages as a page may keep waiting, which the receiver of the page that
// embeds it, whose ID the fragment names, holds. Then the page that embeds it takes it away.
const page = location.hash.substring(1);
for (let i = 0; i < 1024; ++i) browser.runtime.sendMessage({ kind: "hold", page }).catch(() => {});
parent.postMessage("sender done", "*");
