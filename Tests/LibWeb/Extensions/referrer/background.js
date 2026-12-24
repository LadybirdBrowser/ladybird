browser.webRequest.onBeforeSendHeaders.addListener(
    ({ requestHeaders }) => ({
        requestHeaders: [
            ...requestHeaders.filter(({ name }) => name.toLowerCase() !== "referer"),
            { name: "Referer", value: "http://set.referrer.localhost/" },
        ],
    }),
    { urls: ["*://*.referrer.localhost/*set-by-listener*"] },
    ["blocking", "requestHeaders"]
);
browser.runtime.onMessage.addListener(message => requestInOneWay(message));
