// A content script of the extension's own world that reads and changes the page's global object through
// wrappedJSObject, and leaves what it saw in the document for the script of the page's world to report. Copies of the
// extension may be loaded at the same time, so it acts only in a page whose path names its own UUID.
if (location.pathname.includes(new URL(browser.runtime.getURL("")).host)) {
    const wrapped = self.wrappedJSObject;
    const seen = [];
    const see = (name, value) =>
        seen.push(`${name}: ${typeof value === "string" ? JSON.stringify(value) : String(value)}`);
    const errorOf = action => {
        try {
            action();
            return "none";
        } catch (error) {
            return error.name;
        }
    };

    see(
        "same on self, window and globalThis",
        window.wrappedJSObject === wrapped && globalThis.wrappedJSObject === wrapped
    );
    see("document has it", "wrappedJSObject" in document);
    see("prototype", Object.getPrototypeOf(wrapped));
    see("number", wrapped.pageNumber);
    see("string", wrapped.pageString);
    see("null", wrapped.pageNull);
    see("bigint", wrapped.pageBigInt);
    see("has number", "pageNumber" in wrapped);
    see("descriptor of string", JSON.stringify(Object.getOwnPropertyDescriptor(wrapped, "pageString")));
    see("object", wrapped.pageObject);
    see("has object", "pageObject" in wrapped);
    see("function", wrapped.pageFunction);
    see("symbol", wrapped.pageSymbol);
    see("getter", wrapped.pageGetter);
    see("descriptor of getter", Object.getOwnPropertyDescriptor(wrapped, "pageGetter"));
    see("getter of Object.prototype", wrapped.inheritedGetter);
    see("getter of the global's prototype", wrapped.prototypeGetter);
    see("missing", wrapped.missing);
    see("own keys", Reflect.ownKeys(wrapped).length);
    see(
        "strict set",
        errorOf(() => {
            "use strict";
            wrapped.pageNumber = 1;
        })
    );
    see(
        "define",
        errorOf(() => Object.defineProperty(wrapped, "added", { value: 1 }))
    );
    see(
        "set prototype",
        errorOf(() => Object.setPrototypeOf(wrapped, {}))
    );
    see(
        "prevent extensions",
        errorOf(() => Object.preventExtensions(wrapped))
    );
    see("delete number", delete wrapped.pageNumber);
    see("number after delete", wrapped.pageNumber);
    see("delete object", delete wrapped.pageObject);
    see("delete missing", delete wrapped.missing);
    see("delete non-configurable", delete wrapped.pageFixed);

    // Runs code in the page's world with an inline script in a closed shadow root, and checks that it ran.
    const marker = "markerOfTheInlineScript";
    see("marker before", wrapped[marker]);
    const host = document.createElement("div");
    const root = host.attachShadow({ mode: "closed" });
    document.documentElement.append(host);
    const script = document.createElement("script");
    script.textContent = `self.${marker} = true;`;
    root.append(script);
    see("marker after", wrapped[marker]);
    see("delete marker", delete wrapped[marker]);
    see("marker after delete", wrapped[marker]);
    host.remove();

    document.documentElement.dataset.wrapped = JSON.stringify(seen);
}
