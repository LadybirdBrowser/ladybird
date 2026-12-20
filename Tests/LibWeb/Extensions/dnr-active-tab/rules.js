const { header, redirect, target } = JSON.parse(decodeURIComponent(location.hash.slice(1)));
const condition = url => ({ urlFilter: new URL(url).pathname, resourceTypes: ["xmlhttprequest"] });
browser.declarativeNetRequest
    .updateSessionRules({
        addRules: [
            {
                id: 1,
                condition: condition(header),
                action: {
                    type: "modifyHeaders",
                    responseHeaders: [{ header: "X-Active-Tab", operation: "set", value: "granted" }],
                },
            },
            { id: 2, condition: condition(redirect), action: { type: "redirect", redirect: { url: target } } },
        ],
    })
    .then(
        () => parent.postMessage("ready", "*"),
        error => parent.postMessage(String(error), "*")
    );
