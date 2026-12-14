// Would answer the requests of the test with a data: URL, but has no access to the page that makes them.
browser.webRequest.onBeforeRequest.addListener(
    details => {
        if (new URL(details.url).pathname.split("/").pop().startsWith("nohosts-"))
            return { redirectUrl: 'data:application/json,{"answer":"from the extension without access"}' };
    },
    { urls: ["*://target.dataredirect.localhost/*"] },
    ["blocking"]
);
