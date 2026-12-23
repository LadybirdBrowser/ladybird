let result;
try {
    result = new Function("return 42")();
} catch (error) {
    result = error.name;
}
document.body.dataset.result = [
    sharedValue,
    typeof pageValue,
    typeof contentValue,
    chrome.runtime.id === browser.runtime.id,
    typeof chrome.runtime.getURL,
    typeof chrome.runtime.connect,
    typeof chrome.storage,
    result,
    setTimeout("void 0", 0) !== 0,
].join(" ");
