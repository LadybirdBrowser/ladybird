const destination = decodeURIComponent(location.hash.slice(1));
const requests = [];
for (const event of ["onBeforeRequest", "onBeforeSendHeaders", "onHeadersReceived", "onCompleted", "onErrorOccurred"]) {
    browser.webRequest[event].addListener(
        ({ url, type, initiator, documentUrl, originUrl }) => {
            if (url === destination) requests.push({ event, type, initiator, documentUrl, originUrl });
        },
        { urls: ["http://a.dnr.localhost/*"] }
    );
}
for (const event of ["onCompleted", "onErrorOccurred"]) {
    browser.webNavigation[event].addListener(({ url }) => {
        if (url === destination) parent.postMessage({ event, requests: requests.splice(0) }, "*");
    });
}
