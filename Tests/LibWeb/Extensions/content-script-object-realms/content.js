(async () => {
    if (location.search !== "?" + new URL(browser.runtime.getURL("/")).host) return;
    const page = window.wrappedJSObject;
    const tell = (type, text) => {
        document.documentElement.dataset.text = text;
        document.dispatchEvent(new Event(type));
    };
    const say = (name, steps) => {
        tell("case", name);
        try {
            steps();
        } catch (error) {
            page.take(error);
        }
    };
    const realmOf = value => (value instanceof Object ? "its own realm" : "another realm");
    const trapped = () =>
        new Proxy(function () {}, {
            apply(target, self, args) {
                tell("line", `the script's function got arguments of ${realmOf(args)}`);
                return 1;
            },
            construct(target, args) {
                tell("line", `the script's constructor got arguments of ${realmOf(args)}`);
                return {};
            },
        });

    addEventListener("from-page", event => say("detail", () => event.detail));
    addEventListener("message", event => event.origin === "" && say("data", () => event.data));
    addEventListener("error", event => say("error", () => event.error));
    addEventListener("popstate", event => say("state", () => event.state));
    let promise;
    addEventListener("rejectionhandled", event => {
        say("reason", () => event.reason);
        promise = event.promise;
    });
    tell("dispatch", "");
    tell("case", "result of a promise of the page");
    await promise;

    tell("case", "promise callback that the page adds as the script reads its object");
    addEventListener("with-callback", event => event.detail);
    tell("dispatch-with-callback", "");
    await new Promise(resolve => setTimeout(resolve));

    tell("case", "string timer that the page sets as the script reads its object");
    addEventListener("with-timer", event => event.detail);
    const timerRan = new Promise(resolve => document.addEventListener("timer-ran", resolve, { once: true }));
    tell("dispatch-with-timer", "");
    await timerRan;

    const { object, trappedFunction, target } = page;
    say("get", () => object.x);
    say("set", () => (object.x = 1));
    say("call", () => trappedFunction(1));
    say("construct", () => new trappedFunction(1));
    say("method", () => page.list.map(value => value));
    say("iteration", () => [...page.iterable]);
    say("conversion", () => `${page.convertible}`);
    say("then", () => page.promise.then(() => {}));
    say("Object.keys()", () => Object.keys(target));
    say("in", () => "x" in target);
    say("Object.getOwnPropertyDescriptor()", () => Object.getOwnPropertyDescriptor(target, "x"));
    say("Object.defineProperty()", () => Object.defineProperty(target, "y", { value: 1, configurable: true }));
    say("assignment", () => (target.x = 2));
    say("delete", () => delete target.y);
    say("Object.getPrototypeOf()", () => Object.getPrototypeOf(target));
    say("Object.setPrototypeOf()", () => Object.setPrototypeOf(target, null));
    say("Object.preventExtensions()", () => Object.preventExtensions(target));
    say("object of a frame", () => page.frames[0].object.x);
    say("exportFunction() with defineAs", () => exportFunction(() => 1, page.definer, { defineAs: "x" }));

    say("wrong length", () => (page.list.length = -1));
    say("revoked Proxy", () => page.revoked.x);
    say("revoked getter", () => page.withRevokedGetter.x);
    say("error of the page", () => page.fail());

    exportFunction(trapped(), window, { defineAs: "exported" });
    page.cloned = cloneInto({ f: trapped() }, window, { cloneFunctions: true });
    say("functions of the script", () => tell("call", ""));
    const detail = Object.defineProperty({}, "x", { enumerable: true, get: trapped() });
    say("event of the script", () => dispatchEvent(new CustomEvent("from-script", { detail })));
    say("result of a function of the script", () => {
        page.returning = cloneInto({ f: () => detail }, window, { cloneFunctions: true });
        tell("call-returning", "");
    });
    say("upgrade of an element of the page", () =>
        document.body.insertAdjacentHTML("beforeend", "<x-other></x-other>")
    );
    say("callback of an element of the page that is a built-in function", () =>
        document.body.insertAdjacentHTML("beforeend", "<x-built-in></x-built-in>")
    );
    const throwString = () => {
        throw "thrown by the script";
    };
    exportFunction(throwString, window, { defineAs: "throwing" });
    say("string that the page reports after a listener of the script threw an equal one", () => {
        tell("listen-throwing", "");
        tell("run-throwing", "");
        tell("report-same", "");
    });
    tell("finish", "");
})();
