const add = (label, set) => {
    const frame = document.createElement("iframe");
    frame.name = label;
    set(frame);
    document.body.append(frame);
};
addEventListener("DOMContentLoaded", () => {
    add("ext-plain", frame => (frame.src = "probe.html"));
    add("ext-sandboxed", frame => {
        frame.sandbox = "allow-scripts";
        frame.src = "probe.html";
    });
    add("ext-private-page", frame => (frame.src = "private.html"));
    add("ext-sandboxed-private-page", frame => {
        frame.sandbox = "allow-scripts";
        frame.src = "private.html";
    });
    add("ext-srcdoc", frame => (frame.srcdoc = '<script src="probe.js"></script>'));
    add("ext-srcdoc-sandboxed", frame => {
        frame.sandbox = "allow-scripts";
        frame.srcdoc = '<script src="probe.js"></script>';
    });
});
addEventListener("message", event => {
    if (event.data === "reload") (globalThis.browser ?? globalThis.chrome).runtime.reload();
});
