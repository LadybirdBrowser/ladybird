addEventListener("message", async ({ data: url }) => {
    const { getFrameId, getDocumentId } = browser.runtime;
    const lines = [];
    const fails = fn => {
        try {
            fn();
            return false;
        } catch {
            return true;
        }
    };
    try {
        const { id: tabId } = await browser.tabs.getCurrent();
        const ownFrame = getFrameId(window);
        const ownDocument = getDocumentId(window);
        const own = await browser.webNavigation.getFrame({ tabId, frameId: ownFrame });
        lines.push(`parent is top level: ${getFrameId(parent) === 0}`);
        lines.push(`extension frame: ${ownFrame > 0 && own.documentId === ownDocument}`);

        const frame = document.createElement("iframe");
        lines.push(`unattached: ${getFrameId(frame)}, ${fails(() => getDocumentId(frame))}`);
        document.body.appendChild(frame);
        const frameId = getFrameId(frame);
        const initial = getDocumentId(frame);
        lines.push(`initial document: ${frameId > 0 && frameId !== ownFrame && initial !== ownDocument}`);
        lines.push(
            `window matches element: ${getFrameId(frame.contentWindow) === frameId && getDocumentId(frame.contentWindow) === initial}`
        );

        const loaded = new Promise(resolve => (frame.onload = resolve));
        frame.src = url;
        await loaded;
        const documentId = chrome.runtime.getDocumentId(frame);
        lines.push(`after navigation: ${chrome.runtime.getFrameId(frame) === frameId && documentId !== initial}`);
        lines.push(
            `remote window: ${getFrameId(frame.contentWindow) === frameId && getDocumentId(frame.contentWindow) === documentId}`
        );
        const child = await browser.webNavigation.getFrame({ documentId });
        lines.push(`navigation: ${child?.frameId === frameId && child?.parentDocumentId === ownDocument}`);

        const [injection] = await browser.scripting.executeScript({
            target: { tabId, documentIds: [documentId] },
            func: () => [
                browser.runtime.getFrameId(window),
                browser.runtime.getDocumentId(window),
                chrome.runtime.getFrameId(parent),
            ],
        });
        lines.push(`injection: ${injection.frameId === frameId && injection.documentId === documentId}`);
        lines.push(
            `content script: ${injection.result[0] === frameId && injection.result[1] === documentId && injection.result[2] === ownFrame}`
        );

        const remoteWindow = frame.contentWindow;
        frame.remove();
        lines.push(`removed: ${getFrameId(frame)}, ${fails(() => getDocumentId(frame))}`);
        lines.push(`removed remote window: ${getFrameId(remoteWindow)}, ${fails(() => getDocumentId(remoteWindow))}`);

        const local = document.createElement("iframe");
        document.body.appendChild(local);
        const localWindow = local.contentWindow;
        const localId = getFrameId(localWindow);
        local.remove();
        lines.push(
            `removed local window: ${localId > 0}, ${getFrameId(localWindow)}, ${fails(() => getDocumentId(localWindow))}`
        );

        const invalid = [document, document.body, { contentWindow: window }, 0, null, undefined];
        for (const name of ["getFrameId", "getDocumentId"]) {
            const fn = browser.runtime[name];
            lines.push(
                `${name} rejects invalid targets: ${invalid.every(target => fails(() => fn(target))) && fails(() => fn(window, 1))}`
            );
        }
    } catch (error) {
        lines.push(error.message);
    }
    parent.postMessage(lines, "*");
});
