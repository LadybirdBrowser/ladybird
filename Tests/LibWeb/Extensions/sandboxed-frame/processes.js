addEventListener("load", () => parent.postMessage(internals.webContentProcessId(), "*"));
addEventListener("message", event => {
    const { action, url } = event.data;
    if (action === "blank") {
        const popup = window.open("about:blank");
        parent.postMessage(internals.isWindowInThisProcess(popup), "*");
        popup.location.href = url;
    } else if (action === "link") {
        const link = document.createElement("a");
        link.target = "_blank";
        link.href = url;
        document.body.append(link);
        link.click();
    } else if (action === "own") {
        const child = document.createElement("iframe");
        let loads = 0;
        child.onload = () => {
            if (++loads === 2) parent.postMessage("own", "*");
        };
        child.srcdoc = `<meta http-equiv="refresh" content="0;url=${url}">`;
        document.body.append(child);
    } else if (action === "other") {
        const child = document.createElement("iframe");
        let loads = 0;
        child.onload = () => {
            if (++loads === 2) return parent.postMessage("other", "*");
            child.sandbox = "allow-scripts";
            child.contentWindow.postMessage("leave", "*");
        };
        child.src = url;
        document.body.append(child);
    } else if (action === "self") {
        location.href = url;
    } else {
        window.open(url, "_blank", action === "noopener" ? "noopener" : "");
    }
});
