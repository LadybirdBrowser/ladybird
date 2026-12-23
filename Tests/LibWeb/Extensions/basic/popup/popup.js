// The popup of the extension's toolbar button. It does what the test asks it to over a BroadcastChannel, through the
// relay page of the extension that the test embeds, and answers there. Its URL gets a fragment that is its own, with
// which the test tells it from the popups of other tests, and which it keeps as it goes to another page.
const token = location.hash.substring(1) || crypto.randomUUID();
const channel = new BroadcastChannel("popup");
const box = document.getElementById("box");
const post = message => channel.postMessage({ ...message, token });

browser.runtime.onMessage.addListener((message, sender, sendResponse) => {
    if (message.kind === "to the popup") sendResponse("the popup answered");
});

channel.onmessage = async event => {
    const command = event.data;
    if (command.token !== token) return;
    switch (command.type) {
        case "report":
            post({
                type: "report",
                currentTab: JSON.stringify(await browser.tabs.getCurrent()),
                callbackTab: await new Promise(resolve =>
                    chrome.tabs.getCurrent(tab => resolve(chrome.runtime.lastError?.message ?? JSON.stringify(tab)))
                ),
                processId: internals.webContentProcessId(),
                ping: await browser.runtime.sendMessage({ kind: "ping" }),
                fromBackground: await browser.runtime.sendMessage({ kind: "ask the popup" }),
            });
            return;
        case "resize":
            box.style.width = `${command.width}px`;
            box.style.height = `${command.height}px`;
            return;
        case "build": {
            // NB: A row of boxes that the script builds after the page loaded, whose width nothing fixes but its
            //     content.
            box.style.width = "10px";
            box.style.height = "10px";
            const row = document.createElement("div");
            row.id = "row";
            row.style.display = "flex";
            for (let index = 0; index < 3; ++index) {
                const item = document.createElement("div");
                item.style.flex = "none";
                item.style.width = "80px";
                item.style.height = "40px";
                row.append(item);
            }
            document.body.append(row);
            return;
        }
        case "add pane": {
            const pane = document.createElement("div");
            pane.id = "pane";
            pane.style.flex = "none";
            pane.style.width = "200px";
            pane.style.height = "300px";
            document.getElementById("row").append(pane);
            return;
        }
        case "remove pane":
            document.getElementById("pane").remove();
            return;
        case "position": {
            // NB: Content that is only absolutely positioned, next to an empty box in the flow.
            box.style.display = "none";
            document.getElementById("row").remove();
            document.body.style.position = "relative";
            document.body.append(document.createElement("div"));
            const positioned = document.createElement("div");
            positioned.style.position = "absolute";
            positioned.style.width = "300px";
            positioned.style.height = "120px";
            document.body.append(positioned);
            return;
        }
        case "clip": {
            // NB: A box that is wider than the box that clips it, which is all of the content.
            const container = document.createElement("div");
            container.style.position = "relative";
            container.style.overflow = "hidden";
            container.style.width = "200px";
            container.style.height = "100px";
            const positioned = document.createElement("div");
            positioned.style.position = "absolute";
            positioned.style.width = "700px";
            positioned.style.height = "40px";
            container.append(positioned);
            document.body.replaceChildren(container);
            return;
        }
        case "margin": {
            // NB: Content below a margin at the top of the root.
            document.documentElement.style.marginTop = "30px";
            const content = document.createElement("div");
            content.style.width = "100px";
            content.style.height = "50px";
            document.body.replaceChildren(content);
            return;
        }
        case "offset": {
            // NB: Content that is only absolutely positioned, right of a margin at the left of the root.
            document.documentElement.style.margin = "0 0 0 30px";
            document.body.style.position = "static";
            const positioned = document.createElement("div");
            positioned.style.position = "absolute";
            positioned.style.width = "300px";
            positioned.style.height = "40px";
            document.body.replaceChildren(positioned);
            return;
        }
        case "clip outside": {
            // NB: A box that clips its overflow, which is not in the chain of containing blocks of the absolutely
            //     positioned boxes in it, so it clips none of them.
            document.documentElement.style.margin = "0";
            const outer = document.createElement("div");
            outer.style.cssText = "position: relative; width: 50px; height: 20px";
            const clipping = document.createElement("div");
            clipping.style.cssText = "overflow: hidden; width: 50px; height: 20px";
            const first = document.createElement("div");
            first.style.cssText = "position: absolute; top: 0; left: 0; width: 100px; height: 10px";
            const second = document.createElement("div");
            second.style.cssText = "position: absolute; top: 0; left: 0; width: 150px; height: 200px";
            first.append(second);
            clipping.append(first);
            outer.append(clipping);
            document.body.replaceChildren(outer);
            return;
        }
        case "align right": {
            // Content at the right of the page, whose absolutely positioned box is thus further right in a wider popup.
            document.documentElement.style.cssText = "display: flex; justify-content: flex-end";
            const content = document.createElement("div");
            content.style.cssText = "position: relative; width: 120px; height: 40px";
            const positioned = document.createElement("div");
            positioned.style.cssText = "position: absolute; top: 0; right: 3px; width: 20px; height: 20px";
            content.append(positioned);
            document.body.replaceChildren(content);
            return;
        }
        case "stick out": {
            // The same, with a box that reaches out of the content.
            document.body.firstChild.firstChild.style.right = "-30px";
            return;
        }
        case "stop aligning":
            document.documentElement.style.cssText = "margin: 0";
            return;
        case "background":
            document.documentElement.style.background = "lime";
            return;
        case "hidden content": {
            // Content that the page keeps transparent until it is complete.
            const content = document.createElement("div");
            content.id = "content";
            content.style.cssText = "opacity: 0; width: 200px; height: 60px";
            content.append("content");
            document.body.replaceChildren(content);
            return;
        }
        case "reveal":
            document.getElementById("content").style.cssText = "width: 300px; height: 90px";
            return;
        case "fixed clip": {
            // NB: A fixed box that clips its overflow, whose chain of containing blocks reaches the viewport without the
            //     root.
            const container = document.createElement("div");
            container.style.cssText = "position: fixed; top: 0; left: 0; overflow: hidden; width: 100px; height: 100px";
            const positioned = document.createElement("div");
            positioned.style.cssText = "position: absolute; width: 300px; height: 300px";
            container.append(positioned);
            document.body.replaceChildren(container);
            return;
        }
        case "fixed bottom": {
            // NB: A fixed box at the bottom of the viewport, below content as tall as the height.
            const content = document.createElement("div");
            content.id = "content";
            content.style.cssText = `width: 120px; height: ${command.height}px`;
            const fixed = document.createElement("div");
            fixed.style.cssText = "position: fixed; bottom: 0; left: 0; width: 60px; height: 20px";
            document.body.replaceChildren(content, fixed);
            return;
        }
        case "fixed top": {
            // NB: A fixed box placed below the content.
            const content = document.createElement("div");
            content.style.cssText = "width: 120px; height: 40px";
            const fixed = document.createElement("div");
            fixed.style.cssText = "position: fixed; top: 100px; left: 0; width: 60px; height: 20px";
            document.body.replaceChildren(content, fixed);
            return;
        }
        case "fixed centred": {
            // NB: A modal in the middle of the viewport, over a backdrop that covers it.
            const content = document.createElement("div");
            content.style.cssText = "width: 120px; height: 40px";
            const backdrop = document.createElement("div");
            backdrop.style.cssText = "position: fixed; inset: 0";
            const modal = document.createElement("div");
            modal.style.cssText =
                "position: fixed; top: 50%; left: 50%; transform: translate(-50%, -50%); width: 100px; height: 100px";
            document.body.replaceChildren(content, backdrop, modal);
            return;
        }
        case "fixed in transform": {
            // NB: A fixed box whose containing block is a transformed box that clips its overflow, not the viewport.
            const container = document.createElement("div");
            container.style.cssText = "transform: translateX(0); overflow: hidden; width: 100px; height: 100px";
            const fixed = document.createElement("div");
            fixed.style.cssText = "position: fixed; top: 0; left: 0; width: 300px; height: 300px";
            container.append(fixed);
            document.body.replaceChildren(container);
            return;
        }
        case "zoom":
            internals.setBrowserZoom(command.factor);
            post({ type: "zoomed" });
            return;
        case "fill viewport": {
            // NB: A page as tall as its viewport, with a header over a pane that scrolls, as many popups are.
            document.documentElement.style.height = "100%";
            Object.assign(document.body.style, { height: "100%", display: "flex", flexDirection: "column" });
            const header = document.createElement("header");
            Object.assign(header.style, { flex: "none", width: "200px", height: "40px" });
            const pane = document.createElement("main");
            Object.assign(pane.style, { flex: "1", minHeight: "0", overflow: "auto" });
            box.style.width = "200px";
            box.style.height = "150px";
            pane.append(box);
            document.body.prepend(header, pane);
            return;
        }
        case "viewport": {
            const matches = () => innerWidth === command.width && innerHeight === command.height;
            while (!matches()) await new Promise(resolve => addEventListener("resize", resolve, { once: true }));
            post({ type: "viewport", width: innerWidth, height: innerHeight });
            return;
        }
        case "counter": {
            const counter = document.createElement("div");
            counter.id = "counter";
            counter.style.cssText = "display: flow-root; width: 100%; height: 40px";
            const content = document.createElement("div");
            content.style.cssText = "width: 120px; height: 40px";
            counter.append(content);
            document.body.replaceChildren(counter);
            return;
        }
        case "grow counter":
            document.getElementById("counter").firstChild.style.cssText = "width: 320px; height: 70px";
            return;
        case "svg":
            location.href = `size.svg#${token}`;
            return;
        case "leave":
            location.href = command.url;
            // NB: The answer of the background page comes after the browser heard of the navigation.
            await browser.runtime.sendMessage({ kind: "ping" });
            post({ type: "stayed", url: location.href.replace(location.hash, "") });
            return;
        case "navigate":
            location.href = `popup.html?navigated#${token}`;
            return;
        case "close":
            window.close();
            return;
    }
};
history.replaceState(null, "", `#${token}`);
if (location.search === "?navigated") post({ type: "navigated", historyLength: history.length });
// NB: A new document of the popup takes commands from here on.
post({ type: "ready", path: location.pathname });
