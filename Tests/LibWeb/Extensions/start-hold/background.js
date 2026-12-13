browser.webRequest.onBeforeRequest.addListener(() => ({ cancel: true }), { urls: ["*://*/*start-hold-blocked-*"] }, [
    "blocking",
]);
