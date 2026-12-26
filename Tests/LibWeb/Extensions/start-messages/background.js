if (localStorage.getItem("stop")) {
    localStorage.removeItem("stop");
    window.stop();
}
const received = [];
browser.runtime.onMessage.addListener(async ({ sender, name }) => {
    if (name === "list") return received.join(", ");
    received.push(`${sender} ${name}`);
    return `answer to ${name}`;
});
browser.runtime.onConnect.addListener(port => {
    received.push(port.name);
    port.onMessage.addListener(message => port.postMessage(`answer to ${message}`));
});
