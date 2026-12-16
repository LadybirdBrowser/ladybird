{
    const link = document.querySelector("a");
    const relay = document.querySelector("span");
    const mac = /mac/i.test(navigator.platform);
    const click = () => {
        const mode = link.dataset.mode;
        const init = { bubbles: true, cancelable: true, ctrlKey: !mac, metaKey: mac, shiftKey: mode === "shift" };
        if (mode === "pointer") return new PointerEvent("click", init);
        if (mode === "wheel") return new WheelEvent("click", init);
        if (mode === "drag") return new DragEvent("click", init);
        if (mode === "legacy-reinit") {
            const event = document.createEvent("MouseEvent");
            event.initEvent("click", true, true);
            return event;
        }
        if (mode === "legacy" || mode === "legacy-drag") {
            const event = document.createEvent(mode === "legacy" ? "MouseEvents" : "DragEvent");
            event.initMouseEvent("click", true, true, window, 0, 0, 0, 0, 0, !mac, false, false, mac);
            return event;
        }
        return new MouseEvent("click", init);
    };
    let fromPage;
    relay.addEventListener("click", event => (fromPage = event));
    document.addEventListener("prepare-click", () => relay.dispatchEvent(click()));
    document.addEventListener("follow-link", () => {
        const mode = link.dataset.mode;
        if (mode === "plain") link.dispatchEvent(new MouseEvent("click"));
        else if (mode === "method") link.click();
        else link.dispatchEvent(mode === "from-page" ? fromPage : click());
    });
    document.documentElement.dataset.ready = "yes";
    document.dispatchEvent(new Event("content-ready"));
}
