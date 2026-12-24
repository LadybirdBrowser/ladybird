if (
    Object.keys(chrome).join() !== "runtime" ||
    Object.keys(chrome.runtime).sort().join() !== "connect,id,lastError,onConnect,onMessage,sendMessage"
)
    throw new Error("Unexpected user script API");
var shared = new Function("return 42")();
