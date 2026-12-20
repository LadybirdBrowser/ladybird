browser.webRequest.onBeforeSendHeaders.addListener(
    details => {
        const answer = new Promise(resolve => addEventListener("message", () => resolve({}), { once: true }));
        parent.postMessage(
            details.requestHeaders.some(header => header.name.toLowerCase() === "x-test"),
            "*"
        );
        return answer;
    },
    { urls: [`http://a.dnr.localhost/*${location.hash.slice(1)}`] },
    ["blocking", "requestHeaders"]
);
parent.postMessage("ready", "*");
