const destination = decodeURIComponent(location.hash.slice(1));
const requests = [];
let navigation;
function report() {
    // The request and navigation notifications arrive on different IPC connections.
    if (!navigation || !["onCompleted", "onErrorOccurred"].includes(requests.at(-1)?.event)) return;
    parent.postMessage({ event: navigation, requests: requests.splice(0) }, "*");
    navigation = undefined;
}
for (const event of ["onBeforeRequest", "onBeforeSendHeaders", "onHeadersReceived", "onCompleted", "onErrorOccurred"]) {
    browser.webRequest[event].addListener(
        ({ url, type, initiator, documentUrl, originUrl, requestId, frameId, parentFrameId }) => {
            if (url.split("?")[0] !== destination) return;
            requests.push({ event, type, initiator, documentUrl, originUrl, requestId, frameId, parentFrameId });
            report();
        },
        { urls: ["http://a.dnr.localhost/*"] }
    );
}
for (const event of ["onCompleted", "onErrorOccurred"]) {
    browser.webNavigation[event].addListener(({ url }) => {
        if (url.split("?")[0] !== destination) return;
        navigation = event;
        report();
    });
}
