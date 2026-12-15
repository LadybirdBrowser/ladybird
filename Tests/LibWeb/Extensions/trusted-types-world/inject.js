// Reaches the Trusted Types sinks of the page from the extension's own world, before the first script of the page, and
// leaves the outcomes in attributes of the document element, which the page reads.
const root = document.documentElement;
const sinks = [];
const attempt = (name, steps) => {
    try {
        steps();
        sinks.push(`${name}: ok`);
    } catch (error) {
        sinks.push(`${name}: ${error.name}`);
    }
};

// A script whose text is a text node, in a closed shadow root.
const container = document.createElement("div");
const shadowRoot = container.attachShadow({ mode: "closed" });
root.appendChild(container);
const textNodeScript = document.createElement("script");
textNodeScript.appendChild(document.createTextNode("document.documentElement.dataset.ran += ' text-node';"));
shadowRoot.append(textNodeScript);

attempt("text", () => {
    const script = document.createElement("script");
    script.text = "document.documentElement.dataset.ran += ' text';";
    root.appendChild(script);
});
attempt("textContent", () => {
    const script = document.createElement("script");
    script.textContent = "document.documentElement.dataset.ran += ' textContent';";
    root.appendChild(script);
});
attempt("innerHTML", () => {
    const element = document.createElement("div");
    element.innerHTML = "<b>bold</b>";
});
attempt("src", () => {
    const script = document.createElement("script");
    script.src = URL.createObjectURL(new Blob(["document.documentElement.dataset.blob = 'ran';"]));
    root.appendChild(script);
});

// A script of this world that the page gets with its text unchanged, and one whose text the page changes. Neither runs
// until the page makes it a classic script.
for (const id of ["borrowed-as-is", "borrowed-edited"]) {
    const script = document.createElement("script");
    script.id = id;
    script.type = "text/plain";
    script.appendChild(document.createTextNode(`document.documentElement.dataset.ran += ' ${id}';`));
    root.appendChild(script);
}

root.dataset.sinks = sinks.join(", ");

// Once the page asks, copies or moves the classic scripts that it made, whose text is the page's, and inserts them, and
// does the same with a copy of a script of this world. Only the latter runs.
document.addEventListener("copy-page-scripts", () => {
    const pageScript = name => document.querySelector(`#page-scripts .${name}`);
    const insert = script => {
        script.removeAttribute("type");
        root.appendChild(script);
    };
    insert(pageScript("clone").cloneNode(true));
    insert(pageScript("ancestor-clone").parentNode.cloneNode(true).firstChild);
    insert(document.importNode(pageScript("import"), true));
    const range = document.createRange();
    range.selectNode(pageScript("range-clone"));
    insert(range.cloneContents().firstChild);
    range.selectNode(pageScript("range-extract"));
    insert(range.extractContents().firstChild);
    const otherDocument = document.implementation.createHTMLDocument();
    insert(document.adoptNode(otherDocument.adoptNode(pageScript("adopt"))));
    insert(document.querySelector("#page-scripts template").content.cloneNode(true).firstChild);
    const ownScript = document.createElement("script");
    ownScript.type = "text/plain";
    ownScript.appendChild(document.createTextNode("document.documentElement.dataset.ran += ' own-clone';"));
    insert(ownScript.cloneNode(true));
});

// Once the page has a default policy whose createParserOptions throws, sets innerHTML.
document.addEventListener("page-default-policy", () => {
    try {
        const element = document.createElement("div");
        element.innerHTML = "<b>bold</b>";
        root.dataset.parserOptions = element.innerHTML;
    } catch (error) {
        root.dataset.parserOptions = error.name;
    }
});
