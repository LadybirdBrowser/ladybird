if (location.search === "?" + new URL(browser.runtime.getURL("/")).host) {
    document.addEventListener("arm", () => {
        const page = window.wrappedJSObject;
        const doc = document.wrappedJSObject;
        const object = page.object;
        const view = XPCNativeWrapper(object);
        const fn = page.fn;
        const data = document.body.dataset;
        function probe(kind) {
            const results = [];
            for (const use of [
                () => (page.a = page.value),
                () => (doc.b = doc.value),
                () => (object.c = object.value),
                () => (view.d = view.value),
                () => fn(),
                () => new fn(),
                () => window.wrappedJSObject.value,
                () => typeof document.body.wrappedJSObject,
                () => XPCNativeWrapper(object).value,
                () => structuredClone(object).value,
                () => cloneInto({}, window) && "cloned",
            ]) {
                try {
                    results.push(`${use()}`);
                } catch (error) {
                    results.push(`${error.name}: ${error.message}`);
                }
            }
            data[kind] = new Set(results).size === 1 ? results[0] : results.join(", ");
        }

        document.addEventListener("probe", () => probe("event"));
        new MutationObserver(() => probe("mutation")).observe(document.body, { attributeFilter: ["data-go"] });
        document.body.getAnimations()[0].finished.then(() => probe("promise"));
        requestAnimationFrame(function frame() {
            if (data.go) probe("frame");
            else requestAnimationFrame(frame);
        });
        const timer = setInterval(() => {
            if (!data.go) return;
            clearInterval(timer);
            probe("timer");
        }, 0);
        data.armed = "yes";
    });
}
