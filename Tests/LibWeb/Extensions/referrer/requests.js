// Requests url in the given way, and waits until the response is there.
const requestInOneWay = async ({ url, kind, init }) => {
    if (kind === "xhr") {
        await new Promise(resolve => {
            const request = new XMLHttpRequest();
            request.open("GET", url);
            request.onloadend = resolve;
            request.send();
        });
    } else {
        await (await fetch(url, init)).text();
    }
};
