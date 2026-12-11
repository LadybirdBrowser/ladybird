// Relays between the page that embeds this one and the extension's popup, which only a page of the extension can reach
// over a BroadcastChannel. It also reports which process hosts the extension's pages.
const channel = new BroadcastChannel("popup");
channel.onmessage = event => parent.postMessage(event.data, "*");
addEventListener("message", event => channel.postMessage(event.data));
parent.postMessage({ type: "relay ready", processId: internals.webContentProcessId() }, "*");
