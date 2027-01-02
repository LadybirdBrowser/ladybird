/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The network panel: the requests that the page made since the tools opened, and the details of the selected one.

import {
    FilterChoices,
    FilterField,
    FrameTask,
    SplitView,
    TabBar,
    element,
    emptyState,
    fill,
    formatSize,
    hasCommandKey,
    isWindows,
    loadStyleSheet,
    nameOfURL,
    showContextMenu,
    showMenu,
    text,
    toolButton,
} from "./dom.js";
import { isGone } from "./protocol.js";
import { FindControls, TextView } from "./text-view.js";
import { VirtualTable } from "./virtual-list.js";

const KEEP_SETTING = "network.keep";
const TAB_SETTING = "network.tab";

const KINDS = [
    { value: "all", label: "All" },
    { value: "document", label: "Documents" },
    { value: "stylesheet", label: "Styles" },
    { value: "script", label: "Scripts" },
    { value: "image", label: "Images" },
    { value: "font", label: "Fonts" },
    { value: "fetch", label: "Fetch" },
];

const TABS = [
    { id: "headers", label: "Headers" },
    { id: "payload", label: "Payload" },
    { id: "response", label: "Response" },
    { id: "timing", label: "Timing" },
];

const KIND_OF_CAUSE = {
    xhr: "fetch",
    fetch: "fetch",
    beacon: "fetch",
    ping: "fetch",
    document: "document",
    iframe: "document",
    frame: "document",
    stylesheet: "stylesheet",
    script: "script",
    image: "image",
    input: "image",
    font: "font",
    audio: "media",
    video: "media",
    track: "media",
};

// The parts of a request's time in the order in which they happen. Connecting includes the handshake for encryption.
const PHASES = [
    ["blocked", "Queued", "w"],
    ["dns", "Name lookup", "w"],
    ["connect", "Connecting", "w"],
    ["send", "Sending", "w"],
    ["wait", "Waiting", "w"],
    ["receive", "Receiving", "r"],
];

function formatTime(milliseconds) {
    if (milliseconds < 1000) return `${Math.round(milliseconds)} ms`;
    if (milliseconds < 60_000) return `${(milliseconds / 1000).toFixed(2)} s`;
    return `${Math.floor(milliseconds / 60_000)} min ${Math.round((milliseconds % 60_000) / 1000)} s`;
}

const mimeTypeOf = contentType => (contentType ?? "").split(";")[0].trim().toLowerCase();

function kindOfMimeType(type) {
    if (type === "text/css") return "stylesheet";
    if (/^(?:text|application)\/(?:x-)?(?:java|ecma)script$/.test(type)) return "script";
    if (type.startsWith("image/")) return "image";
    if (type.startsWith("font/") || /^application\/(?:x-)?font/.test(type)) return "font";
    if (type.startsWith("audio/") || type.startsWith("video/")) return "media";
    return null;
}

const isJSON = type => /^(?:application|text)\/(?:[\w.-]+\+)?json$/.test(type);

/** A request in the list. The session keeps its event up to date, and `update` reads that again. */
class Request {
    timings = null;
    #askedForTimings = false;
    // It was under way when the page went, so the server says no more about it.
    isStopped = false;

    constructor(event) {
        this.event = event;
        this.method = String(event.method ?? "GET");
        this.url = String(event.url ?? "");
        this.name = nameOfURL(this.url);
        this.start = Number.isFinite(event.timeStamp) ? event.timeStamp : Date.now();
        this.update();
    }

    update() {
        const { event } = this;
        this.isFinished = event.responseContentAvailable === true;
        this.hasResponse = event.status !== undefined && event.status !== "0";
        this.hasFailed = this.isFinished && !this.hasResponse;
        this.status = this.hasResponse
            ? String(event.status)
            : this.hasFailed
              ? event.blockedReason
                  ? "blocked"
                  : "failed"
              : "";
        this.isError = this.hasFailed || Number(event.status) >= 400;
        this.type = mimeTypeOf(event.mimeType);
        this.kind = this.#kind();
        this.size = this.isFinished && this.hasResponse ? (event.contentSize ?? 0) : null;
        this.duration = this.isFinished ? (event.totalTime ?? 0) : null;
        this.end = this.start + (this.duration ?? 0);
    }

    get failureReason() {
        const { failureReason } = this.event;
        return typeof failureReason === "string" && failureReason ? failureReason : null;
    }

    get searchText() {
        return `${this.method} ${this.url} ${this.status} ${this.kind} ${this.type}`.toLowerCase();
    }

    get hasTimings() {
        return this.event.eventTimingsAvailable === true;
    }

    /** Asks for the phases of the time once, and resolves with whether they came now. */
    async loadTimings(session) {
        if (this.#askedForTimings || !this.hasTimings) return false;
        this.#askedForTimings = true;
        try {
            const { timings } = await session.requestActor(this.event.actor, "getEventTimings");
            this.timings = timings ?? null;
            return this.timings !== null;
        } catch {
            return false;
        }
    }

    #kind() {
        const { event } = this;
        const cause = KIND_OF_CAUSE[event.cause?.type] ?? null;
        // What a script asked for is a fetch, whatever came back.
        if (cause === "fetch" || event.isXHR) return "fetch";
        if (event.isNavigationRequest || cause === "document") return "document";
        return kindOfMimeType(this.type) ?? cause ?? "other";
    }
}

/** The body of a response as bytes, or null where it came as text. */
function bytesOf({ text: content, encoding }) {
    return encoding === "base64" ? Uint8Array.fromBase64(content) : null;
}

/** The body of a response as text, or null where it is none. */
function textOf(content, contentType) {
    const charset = /charset\s*=\s*"?([^\s";]+)/i.exec(contentType ?? "")?.[1];
    if (content.encoding !== "base64") {
        const text = content.text ?? "";
        if (!charset || /^utf-?8$/i.test(charset)) return text;
        // The server sends what is valid UTF-8 as text, whatever its encoding is.
        try {
            return new TextDecoder(charset).decode(new TextEncoder().encode(text));
        } catch {
            return text;
        }
    }
    const type = mimeTypeOf(contentType);
    const isText = charset || type.startsWith("text/") || isJSON(type) || kindOfMimeType(type) === "script";
    if (!isText) return null;
    try {
        return new TextDecoder(charset ?? "utf-8").decode(bytesOf(content));
    } catch {
        return null;
    }
}

/**
 * Quotes a value for a shell. The page chose it, and a terminal acts on a control character that is pasted into it
 * even in quotes, so those are written as escapes.
 */
function quoteForShell(value) {
    if (!/[\x00-\x1f\x7f-\x9f]/.test(value)) return `'${value.replaceAll("'", `'\\''`)}'`;
    const escaped = value.replace(/[\\'\x00-\x1f\x7f-\x9f]/g, character => {
        if (character === "\\" || character === "'") return `\\${character}`;
        if (character === "\n") return "\\n";
        return [...new TextEncoder().encode(character)]
            .map(byte => `\\x${byte.toString(16).padStart(2, "0")}`)
            .join("");
    });
    return `$'${escaped}'`;
}

/**
 * Quotes a value for the command prompt of Windows, where a caret takes the meaning of the next character away, even
 * that of the quote that the program sees. A caret within the name of a variable keeps that from being one.
 */
function quoteForCommandPrompt(value) {
    const argument = value
        .replace(/\r\n?/g, "\n")
        .replace(/[\x00-\x09\x0b-\x1f\x7f-\x9f]/g, " ")
        .replace(/(\\*)("|$)/g, (match, backslashes, quote) => backslashes + backslashes + (quote && '\\"'))
        .replace(/[\^&|<>()"%!]/g, "^$&")
        .replace(/%(?=\w)/g, "%^")
        .replaceAll("\n", "^\n\n");
    return `^"${argument}^"`;
}

/** The command that sends the same request from a shell. */
function curlCommand({ url, method }, headers, body) {
    const quote = isWindows ? quoteForCommandPrompt : quoteForShell;
    const parts = [`curl ${quote(url)}`];
    // Brackets and braces in an address have a meaning of their own there.
    if (/[[\]{}]/.test(url)) parts.push("--globoff");
    const defaultMethod = body ? "POST" : "GET";
    if (method === "HEAD") parts.push("--head");
    else if (method !== defaultMethod) parts.push(`--request ${quote(method)}`);
    for (const { name, value } of headers) {
        const lower = name.toLowerCase();
        // The tool gives these itself, and asks for the encodings that it can read.
        if (["host", "content-length", "connection"].includes(lower)) continue;
        if (lower === "accept-encoding") parts.push("--compressed");
        // A header without a value needs a semicolon, as a colon would take it out.
        else parts.push(`--header ${quote(value === "" ? `${name};` : `${name}: ${value}`)}`);
    }
    if (body) parts.push(`--data-raw ${quote(body)}`);
    return parts.join(isWindows ? " ^\n  " : " \\\n  ");
}

const headerValue = (headers, name) => headers.find(header => header.name.toLowerCase() === name)?.value ?? "";

function facts(entries) {
    return element(
        "dl",
        { class: "facts mono" },
        entries.map(([name, value]) => [element("dt", null, name), element("dd", null, value)])
    );
}

/** Text that can be searched, with its own bar for that. JSON and scripts in one line are laid out to be read. */
class Body {
    #text = "";
    #formatted = null;
    #isFormatted = false;
    #tokenizer = null;
    #controller = new AbortController();

    constructor({ label, content, contentType, url, settings, copy }) {
        this.#text = content;
        this.view = new TextView({ label });
        this.findControls = new FindControls(this.view);
        this.format = toolButton({
            label: "Format",
            text: "Format",
            pressed: false,
            onClick: () => {
                this.#isFormatted = !this.#isFormatted;
                settings.set("network.format", this.#isFormatted);
                this.#show();
            },
        });
        this.format.hidden = true;
        this.element = element(
            "div",
            { class: "request-body" },
            element(
                "div",
                { class: "subbar" },
                this.findControls.elements,
                element("span", { class: "space" }),
                this.format,
                toolButton({ label: "Copy", icon: "copy", onClick: () => copy(this.#text) })
            ),
            this.view.element
        );
        this.view.setText(content);
        this.#prepare(contentType, url, settings);
    }

    find() {
        this.findControls.focus();
    }

    dispose() {
        this.#controller.abort();
        this.view.dispose();
    }

    async #prepare(contentType, url, settings) {
        const { signal } = this.#controller;
        const type = mimeTypeOf(contentType);
        // The text shows at once, and plain if either of these fails.
        try {
            const { tokenizerFor } = await import("./highlight-js.js");
            this.#tokenizer = tokenizerFor(isJSON(type) ? "application/json" : type, url) ?? null;
            if (signal.aborted) return;
            this.#show();
            if (!isJSON(type) && kindOfMimeType(type) !== "script") return;
            const { MAXIMUM_LENGTH_TO_LAY_OUT, prettyPrint } = await import("./pretty-print.js");
            if (this.#text.length > MAXIMUM_LENGTH_TO_LAY_OUT) return;
            const { text: formatted } = await prettyPrint(this.#text, { signal });
            if (signal.aborted || formatted.trim() === this.#text.trim()) return;
            this.#formatted = formatted;
            this.#isFormatted = settings.get("network.format") !== false;
            this.format.hidden = false;
            this.#show();
        } catch (error) {
            if (!signal.aborted) reportError(error);
        }
    }

    #show() {
        const isFormatted = this.#isFormatted && this.#formatted !== null;
        this.format.setAttribute("aria-pressed", String(isFormatted));
        this.view.setText(isFormatted ? this.#formatted : this.#text, { tokenizer: this.#tokenizer });
    }
}

/** What is known about one request, in tabs. */
class Details {
    #shell;
    #request = null;
    #tabs;
    #content;
    #body = null;
    #shownState = null;
    #serial = 0;
    #loaded = new Map();

    constructor(shell, { onClose }) {
        this.#shell = shell;
        const saved = shell.settings.get(TAB_SETTING);
        this.#tabs = new TabBar({
            label: "Details",
            tabs: TABS,
            selected: TABS.some(({ id }) => id === saved) ? saved : TABS[0].id,
            onSelect: id => {
                shell.settings.set(TAB_SETTING, id);
                this.#content.setAttribute("id", this.#tabs.panelId(id));
                this.#show();
            },
        });
        this.#content = element("div", {
            class: "request-content",
            role: "tabpanel",
            id: this.#tabs.panelId(this.#tabs.selected),
            tabindex: "-1",
        });
        this.element = element(
            "div",
            { class: "request-details" },
            element(
                "div",
                { class: "subbar" },
                this.#tabs.element,
                toolButton({ label: "Close", icon: "close", onClick: onClose })
            ),
            this.#content
        );
    }

    set request(request) {
        if (request === this.#request) return;
        this.#request = request;
        this.#loaded.clear();
        this.#show();
    }

    get request() {
        return this.#request;
    }

    /** Shows what came in since. */
    update() {
        if (this.#request && this.#state !== this.#shownState) this.#show();
    }

    find() {
        if (!this.#body) return false;
        this.#body.find();
        return true;
    }

    dispose() {
        this.#tabs.dispose();
        this.#body?.dispose();
    }

    get #state() {
        const { event, isFinished, isStopped } = this.#request;
        return [this.#tabs.selected, isFinished, isStopped === true, event.responseHeadersAvailable === true].join();
    }

    async #show() {
        const request = this.#request;
        const serial = ++this.#serial;
        if (!request) return;
        this.#shownState = this.#state;
        const { selected } = this.#tabs;
        let parts;
        let body = null;
        try {
            const result = await {
                headers: () => this.#headers(request),
                payload: () => this.#payload(request),
                response: () => this.#response(request),
                timing: () => this.#timing(request),
            }[selected]();
            if (result instanceof Body) body = result;
            parts = body ? [body.element] : result;
        } catch (error) {
            parts = emptyState(isGone(error) ? "No longer available" : error.message);
        }
        if (serial !== this.#serial) return body?.dispose();
        this.#body?.dispose();
        this.#body = body;
        const { scrollTop } = this.#content;
        const isSame = this.#content.dataset.tab === selected;
        this.#content.dataset.tab = selected;
        fill(this.#content, parts);
        this.#content.scrollTop = isSame ? scrollTop : 0;
    }

    // What a request was or got does not change once it is there.
    #load(type) {
        let loading = this.#loaded.get(type);
        if (!loading) {
            loading = this.#shell.session.requestActor(this.#request.event.actor, type);
            this.#loaded.set(type, loading);
            loading.catch(() => this.#loaded.delete(type));
        }
        return loading;
    }

    async #headers(request) {
        const { event } = request;
        const [{ headers: requestHeaders = [] }, { headers: responseHeaders = [] }] = await Promise.all([
            this.#load("getRequestHeaders"),
            event.responseHeadersAvailable ? this.#load("getResponseHeaders") : {},
        ]);
        const isText = value => typeof value === "string" && value !== "";
        const status = request.hasResponse
            ? [request.status, event.statusText].filter(Boolean).join(" ")
            : request.hasFailed
              ? (request.failureReason ?? "Failed")
              : request.isStopped
                ? "Stopped"
                : "Waiting for a response";
        const known = [
            ["Protocol", isText(event.protocol) ? event.protocol : null],
            ["Transferred", Number.isFinite(event.encodedSize) ? formatSize(event.encodedSize) : null],
        ];
        const unknown = [...known.filter(([, value]) => value === null).map(([name]) => name), "Address", "Security"];
        return [
            this.#section("General", [
                facts([
                    ["URL", request.url],
                    ["Method", request.method],
                    ["Status", text(request.isError ? "e" : "", status)],
                    ...(event.fromCache ? [["Source", "Cache"]] : []),
                    ...(request.size !== null ? [["Size", formatSize(request.size)]] : []),
                    ...known.filter(([, value]) => value !== null),
                    ["Not available", text("d", unknown.join(", ").toLowerCase())],
                ]),
            ]),
            responseHeaders.length > 0 && this.#headerSection("Response headers", responseHeaders),
            this.#headerSection("Request headers", requestHeaders),
        ];
    }

    #headerSection(title, headers) {
        const sorted = headers
            .map(({ name, value }) => [String(name), String(value)])
            .sort(([a], [b]) => (a.toLowerCase() < b.toLowerCase() ? -1 : 1));
        return this.#section(
            title,
            sorted.length ? facts(sorted) : element("p", { class: "none" }, "None"),
            sorted.length ? sorted.map(([name, value]) => `${name}: ${value}`).join("\n") : null
        );
    }

    #section(title, content, copied = null) {
        const key = `network.closed.${title}`;
        const { settings } = this.#shell;
        return element(
            "details",
            {
                class: "section",
                open: settings.get(key) !== true,
                ontoggle: event => settings.set(key, !event.currentTarget.open),
            },
            element(
                "summary",
                null,
                title,
                copied !== null &&
                    toolButton({
                        label: "Copy",
                        icon: "copy",
                        onClick: event => {
                            // The button is in what opens and closes the section.
                            event.preventDefault();
                            this.#shell.copy(copied);
                        },
                    })
            ),
            content
        );
    }

    async #payload(request) {
        const query = [...(URL.parse(request.url)?.searchParams ?? [])];
        const [{ postData, postDataDiscarded }, { headers = [] }] = await Promise.all([
            this.#load("getRequestPostData"),
            this.#load("getRequestHeaders"),
        ]);
        const content = postData?.text ?? "";
        const contentType = headerValue(headers, "content-type");
        if (!query.length && !content)
            return emptyState(
                postDataDiscarded ? "This payload is no longer available" : "This request has no payload"
            );

        const isForm = mimeTypeOf(contentType) === "application/x-www-form-urlencoded";
        const sections = [
            query.length > 0 && this.#section("Query", facts(query), URL.parse(request.url).search.slice(1)),
            isForm && content && this.#section("Form", facts([...new URLSearchParams(content)]), content),
        ];
        if (content && postDataDiscarded) this.#shell.notify("Only the start of this payload is shown");
        if (!content || isForm) return sections;
        const body = this.#textBody("Payload", content, contentType, "");
        if (!query.length) return body;
        // The parameters come first, and the rest of the height is for the body.
        body.element = element("div", { class: "request-payload" }, sections, body.element);
        return body;
    }

    async #response(request) {
        if (request.isStopped) return emptyState("The page changed before the response came");
        if (!request.isFinished) return emptyState("Waiting for a response");
        if (request.hasFailed) return emptyState(request.failureReason ?? "The request failed");
        const { content = {}, contentDiscarded } = await this.#load("getResponseContent");
        if (!content.text)
            return emptyState(
                contentDiscarded ? "This response is no longer available" : "This response has no content"
            );
        const contentType = request.event.mimeType || content.mimeType || "";
        const type = mimeTypeOf(contentType);

        if (type.startsWith("image/") && !contentDiscarded) return this.#image(content, type);
        const shown = textOf(content, contentType);
        if (shown === null) return emptyState(`This response is not text (${formatSize(content.size ?? 0)})`);
        if (contentDiscarded) this.#shell.notify("Only the start of this response is shown");
        return this.#textBody("Response", shown, contentType, request.url);
    }

    #textBody(label, content, contentType, url) {
        return new Body({
            label,
            content,
            contentType,
            url,
            settings: this.#shell.settings,
            copy: copied => this.#shell.copy(copied),
        });
    }

    #image(content, type) {
        const data = content.encoding === "base64" ? content.text : new TextEncoder().encode(content.text).toBase64();
        const caption = element("figcaption", null, formatSize(content.size ?? 0));
        const image = element("img", {
            alt: "",
            src: `data:${type};base64,${data}`,
            onload: () =>
                (caption.textContent = `${image.naturalWidth} × ${image.naturalHeight}, ${formatSize(content.size ?? 0)}`),
            onerror: () => fill(figure, emptyState("This image could not be shown")),
        });
        const figure = element("figure", { class: "request-image" }, element("div", null, image), caption);
        return figure;
    }

    async #timing(request) {
        if (!request.isFinished) {
            return emptyState(
                request.isStopped ? "The page changed before the response came" : "Waiting for a response"
            );
        }
        const { timings = {}, totalTime = 0 } = await this.#load("getEventTimings");
        const total = PHASES.reduce((sum, [name]) => sum + (timings[name] ?? 0), 0);
        let offset = 0;
        return element(
            "div",
            { class: "request-timing" },
            PHASES.map(([name, label, style]) => {
                const duration = timings[name] ?? 0;
                const left = total > 0 ? (offset / total) * 100 : 0;
                const width = total > 0 ? (duration / total) * 100 : 0;
                offset += duration;
                return element(
                    "div",
                    { class: `phase ${duration > 0 ? "" : "none"}`.trim() },
                    element("span", null, label),
                    element(
                        "div",
                        { class: "fall" },
                        duration > 0 &&
                            element("span", { class: style, style: { left: `${left}%`, width: `${width}%` } })
                    ),
                    element("span", { class: "time" }, duration > 0 ? formatTime(duration) : "–")
                );
            }),
            element(
                "div",
                { class: "phase total" },
                "Total",
                element("span"),
                element("span", { class: "time" }, formatTime(totalTime))
            ),
            element("p", { class: "none" }, `Started at ${new Date(request.start).toLocaleTimeString()}`)
        );
    }
}

const by = value => (a, b) => {
    const [first, second] = [value(a), value(b)];
    return first < second ? -1 : first > second ? 1 : 0;
};

class NetworkPanel {
    #shell;
    #stops = [];
    #requests = new Map();
    #start = Infinity;
    #end = -Infinity;
    #kind = "all";
    #words = [];
    #summaryTask = new FrameTask(() => this.#updateSummary());

    constructor(shell) {
        this.#shell = shell;
        const { session, settings } = shell;
        this.filter = new FilterField({
            label: "Filter",
            onChange: value => {
                this.#words = value.toLowerCase().split(/\s+/).filter(Boolean);
                this.#applyFilter();
            },
        });
        this.kinds = new FilterChoices({
            label: "Type",
            options: KINDS,
            value: this.#kind,
            onChange: value => {
                this.#kind = value;
                this.#applyFilter();
            },
        });
        this.summary = element("span", { class: "network-summary" });
        this.options = toolButton({ label: "Options", icon: "menu", onClick: () => this.#showOptions() });
        this.options.setAttribute("aria-haspopup", "menu");
        this.table = new VirtualTable({
            id: "network",
            label: "Requests",
            settings,
            followEnd: true,
            columns: this.#columns(),
            rowClass: request => (request.isError ? "failed" : ""),
            onSelect: request => this.#showDetails(request),
            onActivate: request => this.#showDetails(request),
            onContextMenu: (event, request) => this.#onContextMenu(event, request),
            onKeyDown: (event, request) => this.#onKeyDown(event, request),
        });
        this.empty = element("div", { class: "network-empty" });
        this.details = new Details(shell, { onClose: () => this.#closeDetails() });
        this.split = new SplitView({
            id: "network",
            settings,
            stackBelow: 640,
            panes: [
                {
                    element: element("div", { class: "network-list" }, this.table.element, this.empty),
                    flexible: true,
                    minimum: 220,
                },
                { element: this.details.element, label: "details", size: 440, minimum: 240, hidden: true },
            ],
        });
        this.element = element(
            "div",
            { class: "network" },
            element(
                "div",
                { class: "subbar filter-bar" },
                this.filter.element,
                this.kinds.element,
                element("span", { class: "space" }),
                this.summary,
                this.options,
                toolButton({
                    label: "Clear",
                    icon: "clear",
                    onClick: () => session.clearResources("network-event"),
                })
            ),
            this.split.element
        );

        session.keepOnNavigation("network-event", settings.get(KEEP_SETTING) === true);
        this.#stops.push(
            session.onResource("network-event", {
                available: events => this.#add(events),
                updated: events => this.#update(events),
                removed: events => this.#remove(events),
            }),
            session.onNavigation(() => this.#onNavigation())
        );
        this.#updateSummary();
    }

    find() {
        if (this.details.element.contains(document.activeElement) && this.details.find()) return;
        this.filter.focus();
    }

    dispose() {
        for (const stop of this.#stops) stop();
        this.#summaryTask.cancel();
        this.table.dispose();
        this.details.dispose();
        this.split.dispose();
    }

    #columns() {
        const setText = (cell, content) => {
            cell.textContent = content;
        };
        return [
            {
                id: "name",
                label: "Name",
                flexible: 2,
                minimum: 120,
                compare: by(({ name }) => name.toLowerCase()),
                render: (cell, { name, method, url }) => {
                    fill(cell, name, method !== "GET" && text("method", method));
                    cell.dataset.tooltip = url.length > 500 ? `${url.slice(0, 500)}…` : url;
                },
            },
            {
                id: "status",
                label: "Status",
                width: 72,
                compare: by(({ status }) => status),
                render: (cell, { status }) => setText(cell, status || "–"),
            },
            {
                id: "type",
                label: "Type",
                width: 92,
                priority: 2,
                compare: by(({ kind }) => kind),
                render: (cell, { kind }) => setText(cell, kind),
            },
            {
                id: "size",
                label: "Size",
                width: 76,
                align: "end",
                compare: by(({ size }) => size ?? -1),
                render: (cell, { event, size }) =>
                    setText(cell, size === null ? "–" : event.fromCache ? "cached" : formatSize(size)),
            },
            {
                id: "time",
                label: "Time",
                width: 76,
                align: "end",
                priority: 1,
                compare: by(({ duration }) => duration ?? Infinity),
                render: (cell, { duration }) => setText(cell, duration === null ? "–" : formatTime(duration)),
            },
            {
                id: "timeline",
                label: "Timeline",
                flexible: 1,
                minimum: 80,
                priority: 3,
                compare: by(({ start }) => start),
                render: (cell, request) => this.#renderTimeline(cell, request),
            },
        ];
    }

    #renderTimeline(cell, request) {
        let fall = cell.firstElementChild;
        if (!fall) {
            fall = element("div", { class: "fall" }, element("span", { class: "w" }), element("span", { class: "r" }));
            cell.append(fall);
        }
        const [waiting, receiving] = fall.children;
        const length = Math.max(1, this.#end - this.#start);
        const percent = duration => `${(duration / length) * 100}%`;
        const end = request.isFinished || request.isStopped ? request.end : Math.max(request.start, this.#end);
        const received = Math.min(request.timings?.receive ?? 0, end - request.start);
        waiting.style.left = percent(request.start - this.#start);
        waiting.style.width = percent(end - request.start - received);
        receiving.style.left = percent(end - received - this.#start);
        receiving.style.width = percent(received);
        receiving.hidden = received <= 0;
        // Only rows that came into view ask for the phases of their time.
        request.loadTimings(this.#shell.session).then(changed => changed && this.table.update());
    }

    // What arrives

    #add(events) {
        const requests = events.map(event => new Request(event));
        for (const request of requests) {
            this.#requests.set(request.event, request);
            this.#extendTimeline(request);
        }
        this.table.append(requests);
        this.#afterChange();
    }

    #update(events) {
        for (const event of events) {
            const request = this.#requests.get(event);
            if (!request) continue;
            request.update();
            this.#extendTimeline(request);
            if (request === this.details.request) this.details.update();
        }
        this.#afterChange();
    }

    #remove(events) {
        for (const event of events) this.#requests.delete(event);
        // Those that go are the oldest, or all.
        this.table.removeFirst(events.length);
        this.#start = Infinity;
        this.#end = -Infinity;
        for (const request of this.#requests.values()) this.#extendTimeline(request);
        this.#afterChange();
    }

    #onNavigation() {
        for (const request of this.#requests.values()) {
            if (!request.isFinished) request.isStopped = true;
        }
        this.details.update();
        this.#afterChange();
    }

    #extendTimeline({ start, end }) {
        this.#start = Math.min(this.#start, start);
        this.#end = Math.max(this.#end, end);
    }

    #afterChange() {
        // A new request can change the scale of every bar.
        this.table.update();
        this.#summaryTask.schedule();
    }

    #applyFilter() {
        const isFiltered = this.#kind !== "all" || this.#words.length > 0;
        this.table.setFilter(
            isFiltered
                ? request =>
                      (this.#kind === "all" || request.kind === this.#kind) &&
                      this.#words.every(word => request.searchText.includes(word))
                : null
        );
        this.#summaryTask.schedule();
    }

    #updateSummary() {
        const shown = this.table.shownRows;
        const count = this.#requests.size;
        this.empty.hidden = shown.length > 0;
        if (!this.empty.hidden) {
            const state = count > 0 ? "filtered" : "empty";
            if (this.empty.dataset.state !== state) {
                this.empty.dataset.state = state;
                fill(this.empty, state === "filtered" ? this.#noMatches() : this.#noRequests());
            }
        }
        if (count === 0) {
            this.summary.textContent = "";
            return;
        }
        const size = shown.reduce((sum, request) => sum + (request.event.fromCache ? 0 : (request.size ?? 0)), 0);
        const countText =
            shown.length === count ? `${count} ${count === 1 ? "request" : "requests"}` : `${shown.length} of ${count}`;
        this.summary.textContent = [countText, formatSize(size), formatTime(Math.max(0, this.#end - this.#start))].join(
            " · "
        );
    }

    #noMatches() {
        return emptyState("No requests match", {
            label: "Show all",
            onClick: () => {
                this.filter.value = "";
                this.kinds.value = this.#kind = "all";
                this.#applyFilter();
            },
        });
    }

    #noRequests() {
        return emptyState("Reload to record earlier requests", {
            label: "Reload",
            onClick: () => this.#shell.reload(),
        });
    }

    // What the user does

    #showDetails(request) {
        this.details.request = request;
        this.split.setPaneHidden(1, request === null);
        if (request) this.table.select(request);
    }

    #closeDetails() {
        this.table.select(null);
        this.#showDetails(null);
        this.table.list.focus();
    }

    #showOptions() {
        const { session, settings } = this.#shell;
        const keeps = settings.get(KEEP_SETTING) === true;
        showMenu(
            [
                {
                    label: "Keep requests when the page changes",
                    checked: keeps,
                    action: () => {
                        settings.set(KEEP_SETTING, !keeps);
                        session.keepOnNavigation("network-event", !keeps);
                    },
                },
            ],
            { anchor: this.options, alignEnd: true }
        );
    }

    #onKeyDown(event, request) {
        if (!request || !hasCommandKey(event) || event.key.toLowerCase() !== "c") return false;
        this.#shell.copy(request.url);
        return true;
    }

    #onContextMenu(event, request) {
        const isPage = request && /^https?:/i.test(request.url);
        const copyBody =
            request?.isFinished &&
            request.hasResponse &&
            !/^(?:image|font|audio|video)\//.test(request.type) &&
            (() => this.#copyLater(request, () => this.#responseText(request)));
        showContextMenu(event, [
            request && { label: "Copy address", action: () => this.#shell.copy(request.url) },
            isPage && {
                label: isWindows ? "Copy as cURL (cmd)" : "Copy as cURL",
                action: () => this.#copyLater(request, () => this.#command(request)),
            },
            copyBody && { label: "Copy response", action: copyBody },
            null,
            isPage && { label: "Open in new tab", action: () => this.#shell.openURL(request.url) },
            null,
            this.#requests.size > 0 && {
                label: "Clear",
                action: () => this.#shell.session.clearResources("network-event"),
            },
        ]);
    }

    async #copyLater(request, load) {
        let content = null;
        try {
            content = await load();
        } catch {}
        if (content === null) this.#shell.notify("No longer available");
        else if (content === "") this.#shell.notify("This response has no content");
        else await this.#shell.copy(content);
    }

    async #command(request) {
        const { session } = this.#shell;
        const [{ headers = [] }, { postData, postDataDiscarded }] = await Promise.all([
            session.requestActor(request.event.actor, "getRequestHeaders"),
            session.requestActor(request.event.actor, "getRequestPostData"),
        ]);
        if (postDataDiscarded) this.#shell.notify("The payload in the command is not complete");
        return curlCommand(request, headers, postData?.text ?? "");
    }

    async #responseText(request) {
        const { content = {}, contentDiscarded } = await this.#shell.session.requestActor(
            request.event.actor,
            "getResponseContent"
        );
        const body = textOf(content, request.event.mimeType || content.mimeType) ?? content.text ?? "";
        if (!contentDiscarded) return body;
        if (body === "") return null;
        this.#shell.notify("Only the start of the response was copied");
        return body;
    }
}

export async function create(shell) {
    await loadStyleSheet(new URL("panel-network.css", import.meta.url));
    return new NetworkPanel(shell);
}
