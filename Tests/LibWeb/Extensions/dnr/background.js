browser.runtime.onConnect.addListener(port => {
    if (port.name === "reload") browser.runtime.reload();
});
