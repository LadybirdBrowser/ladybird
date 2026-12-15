// From manifest version 3 on, filters need the webRequestFilterResponse permission.
browser.runtime.onMessage.addListener(() => {
    try {
        browser.webRequest.filterResponseData("1");
        return Promise.resolve(["attached"]);
    } catch (error) {
        return Promise.resolve([`${error.name}: ${error.message}`]);
    }
});
