addEventListener("DOMContentLoaded", () => {
    const frame = document.createElement("iframe");
    frame.name = "web-sandboxed-ext-nested";
    frame.src = "probe.html";
    document.body.append(frame);
});
