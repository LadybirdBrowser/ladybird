(async () => {
    if (location.search !== "?" + new URL(browser.runtime.getURL("/")).host) return;
    const page = window.wrappedJSObject;
    const lines = [];
    const say = (name, f) => {
        try {
            lines.push(`${name}: ${f()}`);
        } catch (e) {
            lines.push(`${name}: threw ${e.name}: ${e.message}`);
        }
    };
    const add = (parent, name) => parent.appendChild(document.createElement(name));

    for (const mode of ["open", "closed"]) {
        const root = add(document.body, "div").attachShadow({ mode });
        const target = add(root, "p");
        const sheet = new CSSStyleSheet();
        sheet.replaceSync("p { color: rgb(1, 2, 3) }");
        say(`style sheet for a ${mode} shadow root`, () => {
            root.wrappedJSObject.adoptedStyleSheets.push(sheet);
            return `${root.adoptedStyleSheets[0] === sheet} ${getComputedStyle(target).color}`;
        });
        say(`node of a ${mode} shadow root`, () => page.describe(target));
        say(`${mode} shadow root`, () => page.describe(root));
    }
    const own = document.createElement("div");
    own.id = "own";
    own.secret = "of the content script";
    say("appendChild()", () => page.document.body.appendChild(own) && own.isConnected);
    say("same node", () => page.isOwn(own));
    say("property that the content script gave the node", () => page.secretOf(own));
    say("this value", () => page.thisIsOwn.call(own));
    say("property of the page", () => {
        page.kept = own;
        return page.keptIsOwn();
    });
    say("body, window, and document", () => page.areGlobals(document.body, window, document));
    say("range", () => {
        const range = document.createRange();
        range.selectNode(own);
        return page.describe(range);
    });
    say("event", () => {
        let count = 0;
        document.addEventListener("own-event", () => ++count);
        page.document.dispatchEvent(new Event("own-event"));
        return count;
    });
    say("event with a detail", () => page.describeDetail(new CustomEvent("x", { detail: cloneInto([1], window) })));
    say("URL and Blob", () => `${page.describe(new URL("http://a.test/"))}, ${page.describe(new Blob(["x"]))}`);
    say("object that is no DOM object", () => page.describe({ a: 1 }));
    say("object that holds a node", () => page.describe({ node: own }));

    page.document.body.pageProperty = "of the page";
    say("property that the page gave its node", () => {
        let node;
        document.addEventListener("target", event => (node = event.target), { once: true });
        document.dispatchEvent.call(document.body, new Event("target", { bubbles: true }));
        return `${node === document.body} ${node.pageProperty}`;
    });

    const load = src =>
        new Promise(resolve => {
            const frame = document.createElement("iframe");
            frame.onload = () => resolve(frame);
            if (src) frame.src = src;
            document.body.append(frame);
        });
    const other = await load(document.documentElement.dataset.otherOrigin);
    say("window of another origin", () => page.readDocument(other.contentWindow));
    say("the same window", () => page.isLastFrame(other.contentWindow));
    const child = await load();
    const childNode = child.contentDocument.body;
    child.remove();
    say("node of a removed frame", () => page.describe(childNode));

    parent.postMessage(lines.join("\n"), "*");
})();
