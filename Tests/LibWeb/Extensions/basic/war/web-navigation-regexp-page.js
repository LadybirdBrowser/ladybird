// Adds onCommitted listeners whose URL filters have regular expressions, makes a frame for the URL that the fragment
// names, and reports which listeners saw it commit.
(async () => {
    const lines = [];
    const url = new URL(location.hash.substring(1));
    const host = url.hostname;
    const seen = new Set();
    // A listener editing its copy of the event should not change what the other matching listeners see.
    browser.webNavigation.onCommitted.addListener(details => (details.frameId = 0), { url: [{ hostEquals: host }] });
    const listen = (name, filters) =>
        browser.webNavigation.onCommitted.addListener(
            details => {
                if (details.frameId !== 0) seen.add(name);
            },
            { url: filters }
        );

    listen("urlMatches", [{ urlMatches: "regexp\\?q=1$" }]);
    listen("urlMatches, no match", [{ urlMatches: "nothing" }]);
    listen("originAndPathMatches", [{ originAndPathMatches: "/regexp$" }]);
    listen("originAndPathMatches, no match", [{ originAndPathMatches: "q=1" }]);
    listen("with hostEquals", [{ hostEquals: host, urlMatches: "regexp" }]);
    listen("with hostEquals, no match", [{ hostEquals: "other.localhost", urlMatches: "regexp" }]);
    listen("two entries", [{ urlMatches: "nothing" }, { originAndPathMatches: "regexp" }]);
    listen("two entries, no match", [{ urlMatches: "nothing" }, { urlMatches: "nothing either" }]);
    listen("entry without a regular expression", [{ hostEquals: host }, { urlMatches: "nothing" }]);
    // NB: The entry is read as it is, and not as its toJSON() would have it.
    listen("entry with toJSON(), no match", [
        { hostEquals: "other.localhost", urlMatches: "regexp", toJSON: () => ({ urlMatches: "regexp" }) },
    ]);

    try {
        browser.webNavigation.onCommitted.addListener(() => {}, { url: [{ urlMatches: "(" }] });
        lines.push("invalid pattern: added");
    } catch (error) {
        lines.push(`invalid pattern: ${error.name}`);
    }
    const tooLong = () => {};
    browser.webNavigation.onCommitted.addListener(tooLong, { url: [{ urlMatches: "a".repeat(4096) }] });

    // NB: The listeners are added once the Hub answers a call that the page makes after them.
    await browser.webNavigation.getAllFrames({ tabId: 1 }).catch(() => {});
    lines.push(`too long pattern: kept ${browser.webNavigation.onCommitted.hasListener(tooLong)}`);

    // NB: A filter whose serialization throws null or undefined still fails.
    for (const thrown of [null, undefined]) {
        const listener = () => {};
        const url = [
            {
                hostEquals: {
                    toJSON: () => {
                        throw thrown;
                    },
                },
            },
        ];
        try {
            browser.webNavigation.onCommitted.addListener(listener, { url });
        } catch {}
        await browser.webNavigation.getAllFrames({ tabId: 1 }).catch(() => {});
        lines.push(`toJSON() throwing ${thrown}: kept ${browser.webNavigation.onCommitted.hasListener(listener)}`);
    }

    const completed = new Promise(resolve =>
        browser.webNavigation.onCompleted.addListener(resolve, { url: [{ hostEquals: host }] })
    );
    await browser.webNavigation.getAllFrames({ tabId: 1 }).catch(() => {});
    const frame = document.createElement("iframe");
    frame.src = url.href;
    document.body.appendChild(frame);
    // NB: onCommitted of the frame comes before its onCompleted.
    await completed;
    for (const name of [...seen].sort()) lines.push(`seen: ${name}`);
    parent.postMessage(lines, "*");
})();
