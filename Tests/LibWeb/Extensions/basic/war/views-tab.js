// Tells the page that opened this tab that it loaded.
new BroadcastChannel(location.search).postMessage("ready");
