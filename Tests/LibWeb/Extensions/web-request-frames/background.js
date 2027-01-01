// Keeps what webRequest and webNavigation tell of each URL of the test, by the last part of its path.
const requests = new Map();
const committed = new Map();
const nameOf = url => new URL(url).pathname.split("/").pop();

browser.webRequest.onBeforeRequest.addListener(
    details => {
        if (nameOf(details.url).startsWith("frames-")) requests.set(nameOf(details.url), details);
    },
    { urls: ["*://*.webrequest.localhost/*"] }
);
browser.webNavigation.onCommitted.addListener(details => {
    if (details.url.startsWith("http")) committed.set(nameOf(details.url), details);
});

browser.runtime.onMessage.addListener(token => {
    const request = name => requests.get(`frames-${name}-${token}`);
    const navigation = name => committed.get(`frames-${name}-${token}`);
    const lines = [];
    const top = request("top");
    lines.push(`top: ${top.type} frameId ${top.frameId} parentFrameId ${top.parentFrameId}`);
    lines.push(`    tab as webNavigation: ${top.tabId === navigation("top").tabId && top.tabId > 0}`);
    for (const name of ["same", "cross", "nested"]) {
        const details = request(name);
        const parent = name === "nested" ? request("cross").frameId : 0;
        lines.push(`${name}: ${details.type}`);
        lines.push(`    frameId as webNavigation: ${details.frameId === navigation(name).frameId}`);
        lines.push(`    frameId of its own: ${details.frameId > 0}`);
        lines.push(`    parentFrameId: ${details.parentFrameId === parent}`);
        lines.push(`    tab: ${details.tabId === top.tabId}`);
    }
    const image = request("image");
    lines.push(`image of the cross-site frame: ${image.type}`);
    lines.push(`    frameId: ${image.frameId === request("cross").frameId}`);
    lines.push(`    parentFrameId: ${image.parentFrameId === 0}`);
    for (const name of ["worker", "innerworker", "fetched"]) {
        const details = request(name);
        lines.push(`${name} of the cross-site frame: ${details.type}`);
        lines.push(`    frameId: ${details.frameId === request("cross").frameId}`);
        lines.push(`    parentFrameId: ${details.parentFrameId === 0}`);
        lines.push(`    tab: ${details.tabId === top.tabId}`);
    }
    return Promise.resolve(lines);
});
