(() => {
    const name = location.protocol === "http:" ? "content script" : location.pathname.slice(1);
    const tell = got => top.postMessage({ got: `${got} in ${name}` }, "*");
    browser.runtime.onMessage.addListener(message => {
        if (message.tell) tell(message.tell);
    });
    browser.runtime.onConnect.addListener(port => {
        if (port.name) tell(port.name);
        port.postMessage("connected");
    });
})();
