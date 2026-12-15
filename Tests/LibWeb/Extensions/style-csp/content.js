// Adds style elements to a page that names this extension: one in a closed shadow root, and one in the head that the
// page then changes. Tells the page what the shadow root's style did.
if (new URL(location.href).searchParams.get("id") === browser.runtime.id) {
    const host = document.createElement("div");
    const root = host.attachShadow({ mode: "closed" });
    const style = document.createElement("style");
    style.textContent = "p { color: rgb(0, 0, 255); }";
    const paragraph = document.createElement("p");
    root.append(style, paragraph);
    document.body.appendChild(host);
    document.documentElement.dataset.shadowColor = getComputedStyle(paragraph).color;

    const headStyle = document.createElement("style");
    headStyle.id = "extension-style";
    headStyle.textContent = "#target { color: rgb(0, 0, 255); }";
    document.head.appendChild(headStyle);
    document.dispatchEvent(new Event("extension-styles-added"));
}
