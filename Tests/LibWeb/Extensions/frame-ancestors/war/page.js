// Puts the URL that its parent sends into a frame, and answers whether the document there loaded, which a document that
// may be framed says as it's parsed.
addEventListener("message", event => {
    if (event.source !== parent) return;
    const frame = document.createElement("iframe");
    let loaded = false;
    addEventListener("message", event => {
        if (event.source === frame.contentWindow) loaded = true;
    });
    frame.onload = () => {
        frame.remove();
        parent.postMessage(loaded, "*");
    };
    frame.src = event.data;
    document.documentElement.append(frame);
});
