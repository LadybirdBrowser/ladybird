/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The frame of the developer tools: the bar, the panels, the drawer and the prompt.
//
// A panel is a module that loads when it first shows. It exports `create(shell)`, which gives, now or later, an object:
// - `element`: what the panel shows
// - `onTarget(target)`, if it has one: runs before the panel shows with a target that it has not seen, and at once when
//   the target changes while it shows
// - `show()` and `hide()`, if it has them: run when the panel comes into view and leaves it
// - `reveal(details)`: shows something in the panel, as a DOM node, for `shell.showPanel(id, details)`
// - `find()`: puts the keyboard's focus in the panel's search field
// - `dispose()`: runs when the session ends
//
// A panel gets everything else from the shell: `session`, `target`, `debugger`, `settings`, and the public methods of
// `Shell`.

import {
    Completions,
    SplitView,
    TabBar,
    copyText,
    element,
    emptyState,
    fill,
    hasCommandKey,
    icon,
    installTooltips,
    setPressed,
    shortcutText,
    showMenu,
    text,
    toolButton,
} from "./dom.js";
import { Debugger, PausedBar } from "./debugger.js";
import { valueElement } from "./grip.js";
import { Connection, LadybirdTransport, isGone } from "./protocol.js";
import { TabSession } from "./target.js";

const PANELS = [
    { id: "elements", label: "Elements", load: () => import("./panel-elements.js") },
    { id: "console", label: "Console", load: () => import("./panel-console.js") },
    { id: "network", label: "Network", load: () => import("./panel-network.js") },
    { id: "sources", label: "Sources", load: () => import("./panel-sources.js") },
    { id: "storage", label: "Storage", load: () => import("./panel-storage.js") },
    { id: "layers", label: "Layers", load: () => import("./panel-layers.js") },
];

const SETTINGS_KEY = "developer-tools";
const MAXIMUM_HISTORY_LENGTH = 200;
// A long input is there to recall for as long as the tools are open.
const MAXIMUM_SAVED_INPUT_LENGTH = 5000;
const MAXIMUM_SAVED_HISTORY_LENGTH = 200000;
const NOTIFICATION_DURATION = 4000;

/** Choices that last, as the sizes of areas. Where the page has no storage of its own, the browser's window keeps them. */
class Settings {
    #values = {};
    #transport;
    #storage = null;

    constructor(transport, storage = null) {
        this.#transport = transport;
        try {
            this.#storage = storage ?? localStorage;
            this.load(this.#storage.getItem(SETTINGS_KEY));
        } catch {}
    }

    load(content) {
        try {
            const values = JSON.parse(content);
            if (typeof values === "object" && values !== null && !Array.isArray(values)) this.#values = values;
        } catch {}
    }

    get(key) {
        return this.#values[key];
    }

    set(key, value) {
        if (Object.is(this.#values[key], value)) return;
        this.update(key, () => value);
    }

    /** Sets a value to what `change` makes of the present one, which may come from the tools of another tab. */
    update(key, change) {
        try {
            this.load(this.#storage.getItem(SETTINGS_KEY));
        } catch {}
        this.#values[key] = change(this.#values[key]);
        const content = JSON.stringify(this.#values);
        try {
            this.#storage.setItem(SETTINGS_KEY, content);
        } catch {
            this.#transport.sendMessage("save-settings", { settings: content });
        }
    }
}

/** The line for input below every panel. */
class Prompt {
    #shell;
    #history = [];
    #ownHistory = [];
    #historyIndex = 0;
    #draft = "";
    #tokenizer = null;
    #serial = 0;

    constructor(shell) {
        this.#shell = shell;
        this.input = element("textarea", {
            class: "prompt-input",
            rows: "1",
            "aria-label": "Run JavaScript",
            autocomplete: "off",
            autocapitalize: "off",
            spellcheck: "false",
            oninput: () => this.#paint(),
            oncompleted: () => this.#paint(),
            onkeydown: event => this.#onKeyDown(event),
        });
        this.colors = element("div", { class: "prompt-colors", "aria-hidden": "true" });
        this.result = element("button", {
            type: "button",
            class: "prompt-result",
            tabindex: "-1",
            "aria-live": "polite",
            onclick: () => shell.openDrawer(),
        });
        new Completions(this.input, {
            above: true,
            complete: (value, cursor) => shell.session?.complete(value, cursor) ?? null,
        });
        this.element = element(
            "div",
            { class: "prompt mono", onclick: event => event.target === this.element && this.focus() },
            element("span", { class: "caret" }, icon("chevron")),
            element("div", { class: "prompt-field" }, this.colors, this.input),
            this.result
        );
    }

    focus() {
        this.input.focus({ preventScroll: true });
    }

    /** Takes up what ran on the site before, and keeps what ran since the tools opened. */
    loadHistory(saved) {
        const isOther = input => typeof input === "string" && !this.#ownHistory.includes(input);
        this.#history = [...(Array.isArray(saved) ? saved.filter(isOther) : []), ...this.#ownHistory];
        this.#historyIndex = this.#history.length;
    }

    #remember(input) {
        const add = history => [...history.filter(other => other !== input), input].slice(-MAXIMUM_HISTORY_LENGTH);
        this.#history = add(this.#history);
        this.#ownHistory = add(this.#ownHistory);
        this.#historyIndex = this.#history.length;
        if (input.length > MAXIMUM_SAVED_INPUT_LENGTH) return;
        this.#shell.session.siteSettings.update("history", saved => {
            const history = add(Array.isArray(saved) ? saved.filter(other => typeof other === "string") : []);
            let length = history.reduce((sum, other) => sum + other.length, 0);
            while (length > MAXIMUM_SAVED_HISTORY_LENGTH) length -= history.shift().length;
            return history;
        });
    }

    /** Colors the input once the highlighter for JavaScript is there. */
    setTokenizer(tokenizer) {
        this.#tokenizer = tokenizer;
        this.element.classList.add("colored");
        this.#paint();
    }

    setValue(value) {
        this.input.value = value;
        this.input.setSelectionRange(value.length, value.length);
        this.#paint();
    }

    #paint() {
        if (!this.#tokenizer) return;
        const lines = [];
        let state = this.#tokenizer.initialState;
        for (const line of this.input.value.split("\n")) {
            if (lines.length) lines.push("\n");
            const result = this.#tokenizer.tokenize(line, state);
            state = result.state;
            let position = 0;
            for (const [start, end, className] of result.tokens) {
                lines.push(line.slice(position, start), text(className, line.slice(start, end)));
                position = end;
            }
            lines.push(line.slice(position));
        }
        fill(this.colors, lines);
    }

    async #evaluate() {
        const input = this.input.value.trim();
        const { session } = this.#shell;
        if (!input || !session?.target) return;
        this.#remember(input);
        this.setValue("");

        const serial = ++this.#serial;
        let content;
        try {
            const { result, exception, hasException, exceptionMessage } = await session.evaluate(input);
            if (!hasException) content = valueElement(result);
            else
                content = text(
                    "e",
                    typeof exceptionMessage === "string"
                        ? exceptionMessage
                        : (valueElement(exception).textContent ?? "")
                );
        } catch (error) {
            content = text("e", isGone(error) ? "The page went away" : error.message);
        }
        if (serial === this.#serial) fill(this.result, content);
    }

    #onKeyDown(event) {
        if (event.isComposing) return;
        if (event.key === "Enter" && !event.shiftKey && !event.altKey) {
            event.preventDefault();
            this.#evaluate();
        } else if (
            (event.key === "ArrowUp" || event.key === "ArrowDown") &&
            !event.shiftKey &&
            !event.altKey &&
            !event.metaKey &&
            !event.ctrlKey
        ) {
            const { value, selectionStart, selectionEnd } = this.input;
            if (selectionStart !== selectionEnd) return;
            const isUp = event.key === "ArrowUp";
            // In input of several lines the arrows first move through those.
            if (
                isUp
                    ? value.lastIndexOf("\n", selectionStart - 1) >= 0 && selectionStart > 0
                    : value.includes("\n", selectionStart)
            )
                return;
            if (this.#recall(isUp ? -1 : 1)) event.preventDefault();
        }
    }

    #recall(step) {
        const index = this.#historyIndex + step;
        if (index < 0 || index > this.#history.length) return false;
        if (this.#historyIndex === this.#history.length) this.#draft = this.input.value;
        this.#historyIndex = index;
        this.setValue(this.#history[index] ?? this.#draft);
        return true;
    }
}

export class Shell {
    #transport;
    #connection;
    #panels = new Map();
    #tabs;
    #dockSide = "bottom";
    #isInWindow = false;
    #isDrawerOpen = false;
    #isPicking = false;
    #pickerTarget = null;
    #isPickerWaiting = false;
    #isPanelChosen = false;
    #announcedPanel = null;
    #pausedBar = null;
    #errorCount = 0;
    #notificationTimer = 0;
    #isNoticeShown = false;

    /** The session about the tab, or null while there is none. */
    session = null;

    /** The debugger of the session, or null. */
    debugger = null;

    constructor(transport, { panels = PANELS, root = document.body, storage = null } = {}) {
        this.#transport = transport;
        this.settings = new Settings(transport, storage);

        for (const panel of panels)
            this.#panels.set(panel.id, {
                ...panel,
                host: null,
                module: null,
                loading: null,
                panel: null,
                target: null,
                isVisible: false,
            });
        const first = this.#panels.has(this.settings.get("panel")) ? this.settings.get("panel") : panels[0].id;
        // While the session with the server opens, the code of the panel comes in.
        this.#import(this.#panels.get(first)).catch(() => {});
        this.#tabs = new TabBar({ label: "Panels", tabs: panels, selected: first, onSelect: id => this.showPanel(id) });
        for (const entry of this.#panels.values()) {
            entry.host = element("div", {
                class: "panel",
                role: "tabpanel",
                id: this.#tabs.panelId(entry.id),
                "aria-label": entry.label,
                hidden: true,
            });
        }

        this.pickerButton = toolButton({
            label: `Select an element (${shortcutText("C", { shift: true })})`,
            icon: "pick",
            pressed: false,
            onClick: () => this.togglePicker(),
        });
        this.notification = element("span", { class: "notification", role: "status" });
        this.debuggerArea = element("div", { class: "debugger-area" });
        this.errorButton = toolButton({
            label: "Show errors",
            icon: "error",
            text: "0",
            className: "count",
            onClick: () => this.showPanel("console", { level: "error" }),
        });
        this.errorButton.hidden = true;
        this.dockButton = toolButton({ label: "Position", icon: "dock-bottom", onClick: () => this.#showDockMenu() });
        this.dockButton.setAttribute("aria-haspopup", "menu");
        // In a window of their own, the tools go back to where they were with one click.
        this.redockButton = toolButton({
            label: "Dock to the page",
            icon: "dock-bottom",
            onClick: () => this.#moveTo(this.#dockSide),
        });
        this.redockButton.hidden = true;
        const closeButton = toolButton({ label: "Close", icon: "close", onClick: () => this.sendMessage("close") });

        this.panelArea = element(
            "div",
            { class: "panels" },
            [...this.#panels.values()].map(({ host }) => host)
        );
        this.notice = element("div", { class: "notice", hidden: true });
        this.drawer = element("div", { class: "drawer", role: "region", "aria-label": "Console" });
        this.workspace = new SplitView({
            id: "drawer",
            direction: "column",
            settings: this.settings,
            className: "workspace",
            panes: [
                {
                    element: element("div", { class: "panel-pane" }, this.panelArea, this.notice),
                    flexible: true,
                    minimum: 80,
                },
                { element: this.drawer, label: "console", size: 180, minimum: 60, hidden: true },
            ],
        });
        this.prompt = new Prompt(this);

        root.replaceChildren(
            element(
                "header",
                { class: "bar" },
                this.pickerButton,
                this.#tabs.element,
                this.notification,
                this.debuggerArea,
                this.errorButton,
                this.redockButton,
                this.dockButton,
                closeButton
            ),
            this.workspace.element,
            this.prompt.element
        );
        installTooltips();
        addEventListener("keydown", event => this.#onKeyDown(event));

        transport.onmessage = (name, data) => this.#onMessage(name, data ?? {});
        this.#connection = new Connection(transport, { onGreeting: () => this.#openSession() });
        // The prompt works without colors until the highlighter is there.
        import("./highlight-js.js").then(
            ({ tokenizer }) => tokenizer && this.prompt.setTokenizer(tokenizer),
            () => {}
        );
    }

    /** The page that the tab shows, or null. */
    get target() {
        return this.session?.target ?? null;
    }

    get selectedPanel() {
        return this.#tabs.selected;
    }

    /** Shows a panel, and in it what `details` names. Resolves with the panel, or null if it failed to load. */
    async showPanel(id, details = null) {
        const entry = this.#panels.get(id);
        if (!entry) return null;
        this.#isPanelChosen = true;
        // This comes back here for the new tab.
        if (id !== this.#tabs.selected) this.#tabs.select(id);
        else this.settings.set("panel", id);
        await this.#updateVisibility();
        if (details) entry.panel?.reveal?.(details);
        return entry.panel;
    }

    get isDrawerOpen() {
        return this.#isDrawerOpen;
    }

    openDrawer() {
        this.#isDrawerOpen = true;
        this.#updateVisibility();
    }

    closeDrawer() {
        this.#isDrawerOpen = false;
        this.#updateVisibility();
    }

    /** Selects the DOM node of a value from the page in Elements. */
    async inspectNode({ contentDomReference }) {
        if (!contentDomReference || !this.target) return;
        try {
            const { nodeFront } = await this.target.request("walker", "getNodeActorFromContentDomReference", {
                contentDomReference,
            });
            if (nodeFront?.node) await this.showPanel("elements", nodeFront);
            else this.notify("This element is no longer in the page");
        } catch (error) {
            if (!isGone(error)) this.notify("This element is no longer in the page");
        }
    }

    /** Shows a place in a script or a style sheet. The line counts from one. */
    showSource({ url, sourceId = null, line = 1, column = 0 }) {
        return this.showPanel("sources", { url, sourceId, line, column });
    }

    /** Opens an address in a new tab. Call it straight from a click or key event. */
    openURL(url) {
        this.sendMessage("open-url", { url });
    }

    reload({ bypassCache = false } = {}) {
        this.session
            ?.request("tab", "reloadDescriptor", { bypassCache })
            .catch(() => this.notify("The page could not be reloaded"));
    }

    /** Clears what the console shows. */
    clearConsole() {
        this.session?.clearResources("console-message", "error-message", "evaluation");
        fill(this.prompt.result);
    }

    /** Puts text on the clipboard, or says that it did not work. */
    async copy(content) {
        if (!(await copyText(content))) this.notify("This could not be copied");
    }

    /** Says something in the bar for a moment. */
    notify(message) {
        clearTimeout(this.#notificationTimer);
        this.notification.textContent = message;
        this.#notificationTimer = setTimeout(() => (this.notification.textContent = ""), NOTIFICATION_DURATION);
    }

    sendMessage(name, data = null) {
        this.#transport.sendMessage(name, data);
    }

    async togglePicker(picks = !this.#isPicking) {
        const { target } = this;
        // The browser can ask for an element as it opens the tools.
        if (!target) this.#isPickerWaiting = picks && !this.#isPickerWaiting;
        if (picks === this.#isPicking || !target) return;
        this.#setPicking(picks);
        try {
            if (!picks) {
                await target.request("walker", "cancelPick");
                return;
            }
            if (this.#pickerTarget !== target) {
                this.#pickerTarget = target;
                target.on("walker", "pickerNodePicked", ({ node }) => {
                    this.#setPicking(false);
                    if (!node?.node) return;
                    this.showPanel("elements", node);
                });
                target.on("walker", "pickerNodeCanceled", () => this.#setPicking(false));
                target.on("walker", "root-destroyed", () => this.#setPicking(false));
            }
            await target.request("walker", "pick");
            this.sendMessage("focus-page");
        } catch (error) {
            this.#setPicking(false);
            if (!isGone(error)) this.notify("Elements cannot be selected in this page");
        }
    }

    #setPicking(isPicking) {
        this.#isPicking = isPicking;
        setPressed(this.pickerButton, isPicking);
    }

    async #openSession() {
        const greeting = this.#connection.greeting;
        this.#closeSession();
        let session;
        try {
            session = await TabSession.open(this.#connection);
        } catch (error) {
            // A later greeting has started again.
            if (greeting !== this.#connection.greeting) return;
            if (error.code === "tabInUse") {
                this.#showNotice("Another tool is connected to this tab", {
                    label: "Disconnect it",
                    onClick: () => this.sendMessage("take-over"),
                });
            } else {
                this.#showNotice("Developer tools could not connect to this tab");
            }
            return;
        }
        if (greeting !== this.#connection.greeting) return session.close();

        this.session = session;
        this.#hideNotice();
        this.#followErrors(session);
        this.#followDebugger(session);
        session.onTarget(target => this.#onTarget(target));
        session.siteSettings.onSite(({ history }) => this.prompt.loadHistory(history));
        this.#updateVisibility();
    }

    #closeSession() {
        for (const entry of this.#panels.values()) {
            entry.panel?.dispose?.();
            Object.assign(entry, { loading: null, panel: null, target: null, isVisible: false });
            fill(entry.host);
        }
        this.session?.close();
        this.session = null;
        this.debugger = null;
        fill(this.debuggerArea);
        this.#setPicking(false);
        this.#setErrorCount(0);
        fill(this.prompt.result);
    }

    #onTarget(target) {
        this.#setPicking(false);
        target.on("console", "inspectObject", ({ objectActor }) => this.inspectNode(objectActor ?? {}));
        for (const entry of this.#panels.values()) {
            if (entry.isVisible) this.#giveTarget(entry);
        }
        if (this.#isPickerWaiting) {
            this.#isPickerWaiting = false;
            this.togglePicker(true);
        }
    }

    #giveTarget(entry) {
        if (!this.target || entry.target === this.target) return;
        entry.target = this.target;
        entry.panel.onTarget?.(this.target);
    }

    #followDebugger(session) {
        this.debugger = new Debugger(session, { settings: this.settings, notify: message => this.notify(message) });
        this.#pausedBar = new PausedBar(this.debugger, {
            onShow: () => this.showPanel("sources", { isPause: true }),
        });
        fill(this.debuggerArea, this.#pausedBar.element);
        this.debugger.listen({
            paused: ({ why }) => {
                this.sendMessage("paused", { paused: true });
                // A step ends in a pause too, and the user may watch its effect in another panel.
                if (why?.type === "resumeLimit") return;
                this.showPanel("sources");
            },
            // The page takes keys again at once, and the panels show where it was for a moment longer.
            resuming: () => this.sendMessage("paused", { paused: false }),
            resumed: () => this.sendMessage("paused", { paused: false }),
        });
    }

    #followErrors(session) {
        const change = (messages, step, isError) => {
            const count = messages.filter(isError).length;
            if (count && session === this.session) this.#setErrorCount(this.#errorCount + step * count);
        };
        const count = (type, isError) =>
            session.onResource(type, {
                available: messages => change(messages, 1, isError),
                removed: messages => change(messages, -1, isError),
            });
        count("error-message", () => true);
        count("console-message", ({ level }) => level === "error");
    }

    #setErrorCount(count) {
        this.#errorCount = count;
        this.errorButton.hidden = count === 0;
        this.errorButton.lastElementChild.textContent = count > 999 ? "999+" : String(count);
        this.errorButton.setAttribute("aria-label", `Show ${count} ${count === 1 ? "error" : "errors"}`);
    }

    // Brings every panel's place and state in line with the selected tab and the drawer. The console is one panel, which
    // is in the drawer while another panel is selected.
    async #updateVisibility() {
        const selected = this.#tabs.selected;
        const consoleEntry = this.#panels.get("console");
        const isDrawerShown =
            this.#isDrawerOpen && selected !== "console" && Boolean(consoleEntry) && !this.#isNoticeShown;
        if (consoleEntry) {
            const place = isDrawerShown ? this.drawer : this.panelArea;
            if (consoleEntry.host.parentNode !== place) place.append(consoleEntry.host);
        }
        this.workspace.setPaneHidden(1, !isDrawerShown);
        if (this.#pausedBar) this.#pausedBar.isRedundant = selected === "sources";
        if (this.session && this.#announcedPanel !== selected) {
            this.#announcedPanel = selected;
            this.sendMessage("panel-shown", { panel: selected });
        }

        const shown = [this.#panels.get(selected)];
        if (isDrawerShown) shown.push(consoleEntry);
        for (const entry of this.#panels.values()) {
            const isShown = shown.includes(entry);
            entry.host.hidden = !isShown;
            if (!isShown && entry.isVisible) {
                entry.isVisible = false;
                entry.panel.hide?.();
            }
        }
        if (this.session) await Promise.all(shown.map(entry => this.#showEntry(entry)));
    }

    async #showEntry(entry) {
        entry.loading ??= this.#load(entry);
        await entry.loading;
        if (!entry.panel || entry.host.hidden || entry.isVisible) return;
        entry.isVisible = true;
        this.#giveTarget(entry);
        entry.panel.show?.();
    }

    #import(entry) {
        entry.module ??= entry.load().catch(error => {
            entry.module = null;
            throw error;
        });
        return entry.module;
    }

    async #load(entry) {
        const { session } = this;
        try {
            const { create } = await this.#import(entry);
            const panel = await create(this);
            if (session !== this.session) return panel.dispose?.();
            entry.panel = panel;
            fill(entry.host, panel.element);
        } catch (error) {
            reportError(error);
            if (session !== this.session) return;
            fill(
                entry.host,
                emptyState("This panel could not be opened", {
                    label: "Try again",
                    onClick: () => {
                        entry.loading = null;
                        fill(entry.host);
                        this.#updateVisibility();
                    },
                })
            );
        }
    }

    #showNotice(message, action = null) {
        this.#isNoticeShown = true;
        fill(this.notice, emptyState(message, action));
        this.notice.hidden = false;
        this.panelArea.hidden = true;
        this.#updateVisibility();
    }

    #hideNotice() {
        this.#isNoticeShown = false;
        this.notice.hidden = true;
        this.panelArea.hidden = false;
    }

    #showDockMenu() {
        const place = this.#isInWindow ? "window" : this.#dockSide;
        const choice = (label, id) => ({ label, checked: place === id, action: () => this.#moveTo(id) });
        showMenu(
            [
                choice("Right", "right"),
                choice("Bottom", "bottom"),
                choice("Left", "left"),
                choice("Separate window", "window"),
            ],
            { anchor: this.dockButton, alignEnd: true }
        );
    }

    #moveTo(place) {
        this.#setPlace(place === "window" ? { isInWindow: true } : { side: place });
        this.sendMessage("set-dock-side", { side: place });
    }

    // In a window, the side is that to go back to.
    #setPlace({ side = this.#dockSide, isInWindow = false }) {
        if (!["right", "bottom", "left"].includes(side)) return;
        this.#dockSide = side;
        this.#isInWindow = isInWindow;
        this.dockButton.replaceChildren(icon(isInWindow ? "dock-window" : `dock-${side}`));
        this.redockButton.replaceChildren(icon(`dock-${side}`));
        this.redockButton.hidden = !isInWindow;
    }

    #onMessage(name, data) {
        if (name === "no-tab") this.#showNotice("Open developer tools from a tab");
        else if (name === "dock-state") {
            if (typeof data.settings === "string") this.#loadSettings(data.settings);
            this.#setPlace(data);
            document.documentElement.classList.toggle("private-window", Boolean(data.isPrivate && data.isInWindow));
        } else if (name === "show-panel")
            this.showPanel(data.panel).then(() => data.panel === "console" && this.prompt.focus());
        else if (name === "start-picker") this.togglePicker();
        else if (name === "debugger-command") this.debugger?.command(data.command);
    }

    // The browser sends these before the session opens, and after that when the tools of another tab change them.
    #loadSettings(content) {
        this.settings.load(content);
        const panel = this.settings.get("panel");
        if (!this.session && !this.#isPanelChosen && this.#panels.has(panel)) this.showPanel(panel);
    }

    #onKeyDown(event) {
        if (event.defaultPrevented || event.isComposing) return;
        const key = event.key.toLowerCase();
        if (event.key === "Escape") {
            if (this.#isPicking) this.togglePicker(false);
            else if (this.#tabs.selected === "console") this.prompt.focus();
            else if (this.#isDrawerOpen) this.closeDrawer();
            else {
                this.openDrawer();
                this.prompt.focus();
            }
        } else if (hasCommandKey(event) && key === "f") {
            this.#panels.get(this.#tabs.selected)?.panel?.find?.();
        } else if (hasCommandKey(event) && key === "k") {
            this.clearConsole();
        } else if (hasCommandKey(event) && (key === "[" || key === "]")) {
            this.#tabs.selectRelative(key === "[" ? -1 : 1);
        } else if (hasCommandKey(event, { shift: true }) && key === "c") {
            this.togglePicker();
        } else if (!this.debugger?.takeKey(event)) {
            return;
        }
        event.preventDefault();
    }
}

// Other pages, as the ones that test this, bring a transport of their own.
if (location.protocol === "about:") new Shell(new LadybirdTransport());
