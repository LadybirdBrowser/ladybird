// An asyncBlocking listener answers through the callback that it gets, and what it returns is not its answer.
const seen = [];
browser.webRequest.onAuthRequired.addListener(
    (details, callback) => {
        const name = new URL(details.url).pathname.split("/").pop();
        // NB: An asyncBlocking listener holds the request until it calls the callback.
        if (!name.startsWith("callback")) {
            callback();
            return undefined;
        }
        seen.push(`${name} ${typeof callback}`);
        Promise.resolve().then(() => callback({ authCredentials: { username: "user", password: "secret" } }));
        return { cancel: true };
    },
    { urls: ["*://*.authrequired.localhost/*"] },
    ["asyncBlocking"]
);

browser.runtime.onMessage.addListener(token => {
    const lines = seen.filter(line => line.split(" ")[0].endsWith(token));
    return Promise.resolve(lines.map(line => `async blocking: ${line.replace(`-${token}`, "")}`));
});
