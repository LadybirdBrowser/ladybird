// NB: A frame that holds a database open keeps its connection until the data of the origin is cleared.
if (location.hash === "#hold") {
    const request = indexedDB.open("held", 1);
    request.onupgradeneeded = () => request.result.createObjectStore("store");
    request.onsuccess = () => {
        // NB: The global keeps the connection from being collected before the origin is cleared.
        window.heldDatabase = request.result;
        parent.postMessage("held", "*");
    };
    request.onerror = () => parent.postMessage(String(request.error), "*");
} else {
    browser.runtime.sendMessage(location.hash.slice(1)).then(
        result => parent.postMessage(result, "*"),
        error => parent.postMessage(String(error), "*")
    );
}
