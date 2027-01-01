/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The console: what the page logged, its errors, and what the user ran. Every entry is broken into lines that fit the
// view, and each line is a row of a virtual list, so neither a long message nor a long history costs more elements.

import {
    FilterChoices,
    FilterField,
    FrameTask,
    element,
    emptyState,
    fill,
    hasCommandKey,
    icon,
    loadStyleSheet,
    nameOfURL,
    showContextMenu,
    showMenu,
    text,
    toolButton,
} from "./dom.js";
import {
    actorsOfProperties,
    canExpandProperty,
    copyableText,
    isObjectGrip,
    kindOf,
    loadProperties,
    property,
    renderProperty,
    valuePieces,
} from "./grip.js";
import { characterWidthIn, highlightNamed, offsetInText, positionInText } from "./text-view.js";
import { VirtualList } from "./virtual-list.js";

const KEEP_SETTING = "console.keep";
// A longer message shows its start, and the rest when asked.
const MAXIMUM_LINES = 20;
// The lines of a text longer than this are only counted when it shows as a whole.
const LONG_TEXT_LENGTH = 50_000;
// Groups in more groups than this show as messages.
const MAXIMUM_GROUP_DEPTH = 100;
const ROWS_WRAPPED_AT_ONCE = 5000;
const REWRAP_DELAY = 150;
const MINIMUM_COLUMNS = 12;
const MAXIMUM_CELL_WIDTH = 40;
const MINIMUM_CELL_WIDTH = 6;
const CELL_PADDING = 2;
const INDENT = 14;
// The marks at the left of a row, and the space at its right.
const ROW_PADDING = 38 + 12;

const LEVELS = [
    { value: "all", label: "All" },
    { value: "error", label: "Errors" },
    { value: "warning", label: "Warnings" },
    { value: "info", label: "Info" },
    { value: "log", label: "Logs" },
    { value: "debug", label: "Debug" },
];

const CATEGORY_OF_LEVEL = {
    error: "error",
    logPointError: "error",
    warn: "warning",
    info: "info",
    debug: "debug",
};

const MARK_OF_KIND = { error: "error", warning: "warning", info: "information", input: "chevron", result: "chevron" };

// Characters that take two columns in a font of one width.
const WIDE =
    /[\u1100-\u115f\u2e80-\ua4cf\uac00-\ud7a3\uf900-\ufaff\ufe30-\ufe6f\uff00-\uff60\uffe0-\uffe6\u{1f300}-\u{1faff}\u{20000}-\u{3fffd}]/u;

const lengthInColumns = line => (WIDE.test(line) ? line.length * 2 : line.length);

/** Where each line of a text starts and ends. A soft line goes on in the next one. */
function breakText(content, columns) {
    const lines = [];
    const hasWide = WIDE.test(content);
    let start = 0;
    while (start <= content.length) {
        let end = content.indexOf("\n", start);
        if (end < 0) end = content.length;
        while (end - start > columns || (hasWide && end - start > columns / 2)) {
            let cut = start + columns;
            if (hasWide) {
                let width = 0;
                cut = start;
                while (cut < end) {
                    const character = String.fromCodePoint(content.codePointAt(cut));
                    width += WIDE.test(character) ? 2 : 1;
                    if (width > columns) break;
                    cut += character.length;
                }
                if (cut >= end) break;
            }
            // Only the second half of the line counts, so that the search ends in a text without spaces.
            const middle = start + Math.floor(columns / 2) + 1;
            const space = content.slice(middle, cut).lastIndexOf(" ");
            if (space >= 0) cut = middle + space + 1;
            // Both halves of a surrogate pair stay together.
            else if (/[\udc00-\udfff]/.test(content[cut]) && /[\ud800-\udbff]/.test(content[cut - 1])) --cut;
            if (cut >= end) break;
            lines.push({ start, end: cut, isSoft: true });
            start = cut;
        }
        lines.push({ start, end, isSoft: false });
        start = end + 1;
    }
    return lines;
}

const textOfPieces = pieces => pieces.map(([, content]) => content).join("");

const lengthOfPieces = pieces => pieces.reduce((sum, [, content]) => sum + content.length, 0);

function startOfPieces(pieces, length) {
    const start = [];
    for (const [style, content, value] of pieces) {
        start.push([style, content.slice(0, length), value]);
        length -= content.length;
        if (length <= 0) break;
    }
    return start;
}

/** Breaks pieces, which are `[style class, text, value]`, into the lines that show them. */
function breakPieces(pieces, columns) {
    const shown = pieces.map(([style, content, value]) => [
        style,
        content.replaceAll("\t", "    ").replace(/\r\n?/g, "\n"),
        value,
    ]);
    const content = textOfPieces(shown);
    const lines = [];
    let index = 0;
    let offset = 0;
    for (const { start, end, isSoft } of breakText(content, columns)) {
        const line = [];
        while (index < shown.length) {
            const [style, piece, value] = shown[index];
            const from = Math.max(start, offset) - offset;
            const to = Math.min(end, offset + piece.length) - offset;
            if (from < to) line.push([style, piece.slice(from, to), value]);
            if (offset + piece.length > end) break;
            offset += piece.length;
            ++index;
        }
        lines.push({ pieces: line, text: content.slice(start, end), isSoft });
    }
    return lines;
}

/** The pieces of a value that is part of a message, in which a string stands as it is. */
function piecesOf(value, { quote = false } = {}) {
    if (typeof value === "string" && !quote) return [[null, value]];
    const grip = isObjectGrip(value) ? value : null;
    return valuePieces(value, { quote, limit: Infinity }).map(([style, content]) => [style, content, grip]);
}

const nameOfFunction = name => (name === "<anonymous>" ? "" : (name ?? ""));

/** The calls in a stack, which comes as "f@url:line:column" or as "    at f (url:line:column)". */
function framesOfStack(stack) {
    if (typeof stack !== "string") return [];
    const frames = [];
    for (const line of stack.split("\n")) {
        const match = /^\s*at (?:(.*) \()?(.*?):(\d+):(\d+)\)?$/.exec(line) ?? /^([^@]*)@(.*):(\d+):(\d+)$/.exec(line);
        if (match)
            frames.push({
                name: nameOfFunction(match[1]),
                url: match[2],
                line: Number(match[3]),
                column: Number(match[4]),
            });
    }
    return frames;
}

function framesOfTrace(trace) {
    if (!Array.isArray(trace)) return [];
    return trace
        .map(({ functionName, filename, lineNumber, columnNumber }) => ({
            name: nameOfFunction(functionName),
            url: filename ?? "",
            line: lineNumber ?? 0,
            column: columnNumber ?? 0,
        }))
        .filter(({ name, line }) => name || line > 0);
}

/** A place in a source that can be shown, or null for code without one. */
function placeOf({ url, line, column }) {
    return typeof url === "string" && line > 0 && URL.canParse(url)
        ? { url, line, column, name: nameOfURL(url) }
        : null;
}

function placeLabel({ name, line }, limit) {
    return `${name.length > limit ? `${name.slice(0, limit - 1)}…` : name}:${line}`;
}

/** Something in the console. It makes its rows when they are first needed, and keeps them until they change. */
class Entry {
    kind = "message";
    category = "log";
    time = 0;
    pieces = [];
    // The objects in it, which open below it, and the calls that led to it.
    objects = [];
    frames = [];
    place = null;
    table = null;
    // The entry of the open group that this one is in.
    group = null;
    isGroup = false;
    isOpen = false;
    details = null;
    // The objects that it got since, and the target that holds them.
    held = [];
    holder = null;
    showsAll = false;
    canRepeat = false;
    count = 1;
    // How many resources of the session this stands for. It goes when they have.
    resourceCount = 1;
    rows = null;
    // The length of its longest line, when none of them had to be broken to fit.
    longestLine = Infinity;
    #searchText = null;

    constructor(members) {
        Object.assign(this, members);
    }

    get isRemoved() {
        return this.resourceCount === 0;
    }

    get depth() {
        let depth = 0;
        for (let { group } = this; group; group = group.group) if (!group.isRemoved) ++depth;
        return depth;
    }

    get isInClosedGroup() {
        for (let { group } = this; group; group = group.group) if (!group.isRemoved && !group.isOpen) return true;
        return false;
    }

    get canOpen() {
        return this.isGroup || this.objects.length > 0 || this.frames.length > 0;
    }

    /** Whether this says the same as the entry before it, which then counts both. */
    repeats(previous) {
        return (
            this.canRepeat &&
            previous?.canRepeat === true &&
            this.category === previous.category &&
            this.group === previous.group &&
            this.place?.line === previous.place?.line &&
            this.place?.column === previous.place?.column &&
            this.place?.url === previous.place?.url &&
            this.frames.length === previous.frames.length &&
            textOfPieces(this.pieces) === textOfPieces(previous.pieces) &&
            (this.frames.length === 0 || JSON.stringify(this.frames) === JSON.stringify(previous.frames))
        );
    }

    get searchText() {
        this.#searchText ??= [this.text, this.place?.url ?? ""].join(" ").toLowerCase();
        return this.#searchText;
    }

    /** All of its text, as copying gives it. */
    get text() {
        if (this.table) {
            const { columns, rows } = this.table;
            return [columns, ...rows.map(cells => cells.map(textOfPieces))].map(cells => cells.join("\t")).join("\n");
        }
        const frames = this.category === "error" || this.kind === "trace" ? this.frames : [];
        return [
            textOfPieces(this.pieces),
            ...frames.map(({ name, url, line, column }) => `    at ${name || "anonymous"} (${url}:${line}:${column})`),
        ].join("\n");
    }
}

/** A row below an entry: a property of an object, a call of a stack, or a line of a long text. */
class Detail {
    isOpen = false;
    children = null;

    constructor(entry, kind, depth, members) {
        this.entry = entry;
        this.kind = kind;
        this.depth = depth;
        Object.assign(this, members);
    }

    get canOpen() {
        return this.kind === "property" && (canExpandProperty(this.item) || this.isLongText);
    }

    get isLongText() {
        const { value } = this.item;
        return typeof value === "string" && (value.length > 80 || value.includes("\n"));
    }
}

/** Reads a table that console.table() made, or gives null for any other value. */
function readTable(value) {
    if (!isObjectGrip(value) || typeof value.ownProperties !== "object" || value.ownProperties === null) return null;
    const names = new Set();
    const rows = Object.entries(value.ownProperties).map(([index, descriptor]) => {
        const cells = new Map(Object.entries(descriptor?.value?.ownProperties ?? {}));
        for (const name of cells.keys()) names.add(name);
        return { index, cells };
    });
    if (rows.length === 0) return null;
    return {
        columns: ["", ...names],
        rows: rows.map(({ index, cells }) => [
            [["d", index]],
            ...[...names].map(name => {
                const cell = cells.get(name);
                return cell ? valuePieces(cell.value, { depth: 1 }) : [];
            }),
        ]),
    };
}

class ConsolePanel {
    #shell;
    #tokenizer = null;
    #stops = [];

    // Everything there is, oldest first, and the rows of what the filter lets through.
    #entries = [];
    #rows = [];
    #entriesOfResource = new Map();
    #pending = [];
    #groups = [];
    // How many open groups there are below the last one in the list.
    #deeperGroupCount = 0;
    #changed = new Set();
    #needsArrange = false;
    #hasRemoved = false;
    #isFirstFlush = true;
    // How many entries the filter lets through, not counting the groups that they bring.
    #matchCount = 0;
    #task = new FrameTask(() => this.#flush());

    #level = "all";
    #words = [];
    #width = 0;
    #characterWidth = 0;
    #rewrapTimer = 0;
    #observer;

    // The selected entry or detail. A message is one thing here, however many rows it has.
    #selected = null;
    #selection = null;
    #wasDragged = false;
    #drawn = new Map();
    #ranges = [];
    #decorateTask = new FrameTask(() => this.#decorate());
    #gripOfSpan = new WeakMap();
    #nodeActors = new WeakMap();
    #hoveredNode = null;

    constructor(shell) {
        this.#shell = shell;
        this.filter = new FilterField({
            label: "Filter",
            onChange: value => {
                this.#words = value.toLowerCase().split(/\s+/).filter(Boolean);
                this.#arrangeLater();
            },
        });
        this.levels = new FilterChoices({
            label: "Level",
            options: LEVELS,
            value: this.#level,
            onChange: value => this.#setLevel(value),
        });
        this.options = toolButton({ label: "Options", icon: "menu", onClick: () => this.#showOptions() });
        this.options.setAttribute("aria-haspopup", "menu");
        this.list = new VirtualList({
            label: "Messages",
            role: "tree",
            className: "console-list mono",
            rowHeight: 20,
            followEnd: true,
            renderRow: (target, index) => this.#renderRow(target, index),
            isSelectable: index => this.#isMainRow(this.#rows[index]),
            onSelect: index => this.#onSelect(index),
            onRowClick: (event, index) => this.#onClick(event, index),
            onActivate: (index, event) => event.type === "keydown" && this.#toggle(this.#rows[index]),
            onContextMenu: (event, index) => this.#onContextMenu(event, this.#rows[index] ?? null),
            onKeyDown: (event, index) => this.#onKeyDown(event, this.#rows[index] ?? null),
            onRender: () => this.#decorate(),
        });
        this.empty = element("div", { class: "console-empty" });
        this.element = element(
            "div",
            { class: "console" },
            element(
                "div",
                { class: "subbar filter-bar" },
                this.filter.element,
                this.levels.element,
                element("span", { class: "space" }),
                this.options,
                toolButton({ label: "Clear", icon: "clear", onClick: () => shell.clearConsole() })
            ),
            this.list.element,
            this.empty
        );

        const view = this.list.element;
        view.addEventListener("pointerdown", event => this.#onPointerDown(event), true);
        view.addEventListener("dblclick", event => this.#selectWord(event));
        view.addEventListener("copy", event => this.#onCopy(event));
        view.addEventListener("pointerover", event => this.#hoverNode(this.#nodeAt(event.target)));
        view.addEventListener("pointerleave", () => this.#hoverNode(null));
        this.#observer = new ResizeObserver(entries => this.#onResize(entries.at(-1).contentRect.width));
        this.#observer.observe(view);

        const { session, settings } = shell;
        const keeps = settings.get(KEEP_SETTING) === true;
        for (const type of ["console-message", "error-message", "evaluation"]) {
            session.keepOnNavigation(type, keeps);
            this.#stops.push(
                session.onResource(type, {
                    available: resources => this.#available(type, resources),
                    updated: resources => this.#evaluated(resources),
                    removed: resources => this.#removed(resources),
                })
            );
        }
        this.#stops.push(session.onNavigation(url => this.#onNavigation(url)));
        // The input shows without colors when there is no highlighter.
        import("./highlight-js.js").then(
            ({ tokenizer }) => {
                this.#tokenizer = tokenizer ?? null;
                for (const entry of this.#entries) if (entry.kind === "input") entry.rows = null;
                this.#arrangeLater();
            },
            () => {}
        );
        this.#updateEmpty();
    }

    hide() {
        this.#hoverNode(null);
    }

    reveal({ level = null } = {}) {
        if (!LEVELS.some(({ value }) => value === level)) return;
        this.filter.value = "";
        this.levels.value = level;
        this.#setLevel(level);
        this.#flush();
        this.list.scrollToEnd();
    }

    find() {
        this.filter.focus();
    }

    dispose() {
        for (const stop of this.#stops) stop();
        this.#observer.disconnect();
        this.#task.cancel();
        this.#decorateTask.cancel();
        clearTimeout(this.#rewrapTimer);
        this.#clearRanges();
        this.list.dispose();
    }

    // What arrives

    #available(type, resources) {
        for (const resource of resources) {
            if (type === "evaluation") this.#pend(resource, resource.timeStamp, () => this.#inputEntry(resource));
            else if (type === "error-message")
                this.#pend(resource, resource.pageError?.timeStamp, () => this.#errorEntry(resource));
            else this.#pend(resource, resource.timeStamp, () => this.#messageEntry(resource));
            // The ones from before the panel opened have their result already.
            if (type === "evaluation" && resource.reply) this.#evaluated([resource]);
        }
        if (type === "evaluation") this.list.scrollToEnd();
    }

    #evaluated(resources) {
        for (const resource of resources) {
            if (!resource.reply) continue;
            const time = resource.reply.timestamp ?? resource.timeStamp;
            this.#pend(resource, time, () => this.#resultEntry(resource.reply));
        }
    }

    #onNavigation(url) {
        const keeps = this.#shell.settings.get(KEEP_SETTING) === true;
        // The messages of the page before may still wait for their entries.
        this.#pend(null, Date.now(), () => {
            this.#groups = [];
            this.#deeperGroupCount = 0;
            return keeps ? new Entry({ kind: "navigation", pieces: [["d", url]] }) : null;
        });
    }

    #pend(resource, time, create) {
        this.#pending.push({ resource, time: Number.isFinite(time) ? time : 0, create });
        this.#task.schedule();
    }

    #removed(resources) {
        const gone = new Set(resources);
        this.#pending = this.#pending.filter(({ resource }) => !gone.has(resource));
        for (const resource of resources) {
            for (const entry of this.#entriesOfResource.get(resource) ?? []) --entry.resourceCount;
            this.#entriesOfResource.delete(resource);
        }
        this.#hasRemoved = true;
        // With the last message of a cleared console its marks between pages go too.
        if (this.#entriesOfResource.size === 0) {
            for (const entry of this.#entries) entry.resourceCount = 0;
        }
        this.#task.schedule();
    }

    #messageEntry(message) {
        const { level } = message;
        if (level === "groupEnd") {
            if (this.#deeperGroupCount > 0) --this.#deeperGroupCount;
            else this.#groups.pop();
            return null;
        }
        const isGroup = level === "group" || level === "groupCollapsed";
        const isTooDeep = isGroup && this.#groups.length >= MAXIMUM_GROUP_DEPTH;
        if (isTooDeep) ++this.#deeperGroupCount;
        const values = Array.isArray(message.arguments) ? message.arguments : [];
        const table = level === "table" ? readTable(values[0]) : null;
        const pieces = values.flatMap((value, index) => [...(index ? [[null, " "]] : []), ...piecesOf(value)]);
        if (level === "trace" && !pieces.length) pieces.push([null, "Trace"]);
        else if (level.startsWith("group") && !textOfPieces(pieces)) pieces.push([null, "Group"]);

        const objects = table ? [] : values.filter(isObjectGrip);
        const errors = objects.filter(({ preview }) => preview?.kind === "Error");
        let frames = framesOfTrace(message.stacktrace);
        if (!frames.length && errors.length === 1) frames = framesOfStack(errors[0].preview.stack);
        const entry = new Entry({
            kind: level === "trace" ? "trace" : "message",
            category: CATEGORY_OF_LEVEL[level] ?? "log",
            pieces,
            objects,
            frames,
            table,
            place: placeOf({ url: message.filename, line: message.lineNumber, column: message.columnNumber }),
            group: this.#groups.at(-1) ?? null,
            isGroup: isGroup && !isTooDeep,
            isOpen: level === "group",
        });
        // The calls are what a trace is for.
        if (entry.kind === "trace") {
            entry.isOpen = true;
            entry.details = this.#frameDetails(entry);
        }
        if (entry.isGroup) this.#groups.push(entry);
        else if (!table && !objects.length) entry.canRepeat = true;
        return entry;
    }

    #errorEntry({ pageError }) {
        const { name, message, stack } = pageError?.exception?.preview ?? {};
        const frames = framesOfStack(stack);
        const prefix = pageError?.isPromiseRejection ? "Uncaught (in promise) " : "Uncaught ";
        const content = [name, message].filter(part => typeof part === "string" && part).join(": ");
        return new Entry({
            category: "error",
            pieces: [[null, `${prefix}${content || "error"}`]],
            frames,
            place: frames.map(placeOf).find(Boolean) ?? null,
            group: this.#groups.at(-1) ?? null,
            canRepeat: true,
        });
    }

    #inputEntry({ input }) {
        return new Entry({ kind: "input", input, pieces: [[null, input]] });
    }

    #resultEntry({ result, exception, hasException, exceptionMessage }) {
        const value = hasException ? exception : result;
        const isError = value?.preview?.kind === "Error";
        // A parse error and the like only has its text, and so has the error of a server that gives no value.
        const hasText = hasException && typeof exceptionMessage === "string" && (isError || !isObjectGrip(value));
        return new Entry({
            kind: "result",
            category: hasException ? "error" : "log",
            pieces: hasText ? [[null, exceptionMessage]] : piecesOf(value, { quote: !hasException }),
            objects: isObjectGrip(value) ? [value] : [],
            frames: isError ? framesOfStack(value.preview.stack) : [],
        });
    }

    // Rows

    #arrangeLater() {
        this.#needsArrange = true;
        this.#task.schedule();
    }

    #flush() {
        this.#task.cancel();
        // Until the view has a width there is no telling how the text breaks.
        if (this.#width === 0) return;
        if (this.#hasRemoved) this.#removeEntries();

        const pending = this.#pending;
        this.#pending = [];
        if (this.#isFirstFlush) {
            // The types of resources come one after the other at first, each in order.
            pending.sort((a, b) => a.time - b.time);
            this.#isFirstFlush = false;
        }
        const added = [];
        for (const { resource, create } of pending) {
            let entry = create();
            if (!entry) continue;
            const last = this.#entries.at(-1);
            if (entry.repeats(last)) {
                entry = last;
                ++entry.count;
                ++entry.resourceCount;
                this.#changed.add(entry);
            } else {
                this.#entries.push(entry);
                added.push(entry);
            }
            if (!resource) continue;
            const entries = this.#entriesOfResource.get(resource);
            if (entries) entries.push(entry);
            else this.#entriesOfResource.set(resource, [entry]);
        }

        if (this.#needsArrange || (this.#isFiltered && added.some(entry => entry.group && this.#matches(entry)))) {
            this.#arrange();
        } else {
            for (const entry of this.#changed) if (!added.includes(entry)) this.#replace(entry);
            const start = this.#rows.length;
            for (const entry of added) {
                const isShown = this.#isFiltered ? this.#matches(entry) : !entry.isInClosedGroup;
                if (!isShown) continue;
                if (this.#isFiltered) ++this.#matchCount;
                this.#appendRows(entry);
            }
            if (this.#rows.length > start) this.list.splice(start, 0, this.#rows.length - start);
        }
        this.#changed.clear();
        this.#updateEmpty();
        const status = this.#isFiltered ? `${this.#matchCount} of ${this.#entries.length}` : "";
        if (this.filter.status.textContent !== status) this.filter.status.textContent = status;
    }

    get #isFiltered() {
        return this.#level !== "all" || this.#words.length > 0;
    }

    #matches(entry) {
        if (this.#level !== "all" && entry.category !== this.#level) return false;
        // A level asks for messages, so the input that led to them stays out.
        if (this.#level !== "all" && (entry.kind === "input" || entry.kind === "navigation")) return false;
        return this.#words.every(word => entry.searchText.includes(word));
    }

    #arrange() {
        this.#needsArrange = false;
        let shown = null;
        if (this.#isFiltered) {
            shown = new Set();
            for (const entry of this.#entries) {
                if (!this.#matches(entry)) continue;
                // A match brings the groups that it is in.
                for (let each = entry; each && !shown.has(each); each = each.group) shown.add(each);
            }
        }
        this.#rows = [];
        for (const entry of this.#entries) {
            if (shown ? shown.has(entry) : !entry.isInClosedGroup) this.#appendRows(entry);
        }
        this.#forgetMissingSelection();
        this.list.setCount(this.#rows.length);
        this.#reselect();
        this.#matchCount = shown ? [...shown].filter(entry => this.#matches(entry)).length : 0;
    }

    #removeEntries() {
        this.#hasRemoved = false;
        const removed = this.#entries.filter(entry => entry.isRemoved);
        if (removed.length === 0) return;
        for (const entry of removed) this.#releaseObjects(entry);
        if (this.#isFiltered) this.#matchCount -= removed.filter(entry => this.#matches(entry)).length;
        this.#entries = this.#entries.filter(entry => !entry.isRemoved);
        for (const entry of this.#entries) {
            while (entry.group?.isRemoved) {
                // Those that a group hid show without it.
                if (!entry.group.isOpen) this.#needsArrange = true;
                entry.group = entry.group.group;
            }
        }
        // A group that went has no end either. The ones around it are older.
        const groups = this.#groups.filter(group => !group.isRemoved);
        if (groups.length === 0) this.#deeperGroupCount = 0;
        this.#groups = groups;

        // What is in view stays where it is, so the rows go one run after the other, from the last one on.
        const rows = this.#rows;
        this.#rows = rows.filter(({ entry }) => !entry.isRemoved);
        this.#forgetMissingSelection();
        for (let end = rows.length; end > 0; --end) {
            if (!rows[end - 1].entry.isRemoved) continue;
            let start = end - 1;
            while (start > 0 && rows[start - 1].entry.isRemoved) --start;
            this.list.splice(start, end - start, 0);
            end = start + 1;
        }
    }

    // The objects in a message go with its resource, but not those that were found in them.
    #releaseObjects(entry) {
        entry.holder?.release(entry.held);
        entry.held = [];
    }

    #appendRows(entry) {
        for (const row of this.#rowsOf(entry)) this.#rows.push(row);
    }

    #rowsOf(entry) {
        if (entry.rows) return entry.rows;
        const columns = this.#columnsFor(entry);
        const rows = entry.table ? this.#tableRows(entry, columns) : this.#textRows(entry, columns);
        if (entry.isOpen && !entry.isGroup) {
            const pending = [...(entry.details ?? [])].reverse();
            while (pending.length) {
                const detail = pending.pop();
                rows.push(detail);
                if (detail.isOpen && detail.children) pending.push(...detail.children.toReversed());
            }
        }
        entry.rows = rows;
        return rows;
    }

    #textRows(entry, columns) {
        const pieces = entry.kind === "input" ? this.#colored(entry.input) : entry.pieces;
        const length = entry.showsAll ? 0 : lengthOfPieces(pieces);
        const isLong = length > LONG_TEXT_LENGTH;
        // A line has at most as many characters as the view has columns.
        const lines = breakPieces(isLong ? startOfPieces(pieces, (MAXIMUM_LINES + 1) * columns) : pieces, columns);
        const showsLines = !isLong && (entry.showsAll || lines.length <= MAXIMUM_LINES + 1);
        const count = showsLines ? lines.length : MAXIMUM_LINES;
        const isBroken = !showsLines || lines.some(({ isSoft }) => isSoft);
        entry.longestLine = isBroken
            ? Infinity
            : lines.reduce((longest, { text: line }) => Math.max(longest, lengthInColumns(line)), 0);
        const rows = lines
            .slice(0, count)
            .map((line, index) => ({ entry, kind: "text", isFirst: index === 0, ...line }));
        if (!showsLines) {
            const label = isLong
                ? `Show all ${length.toLocaleString()} characters`
                : `Show ${lines.length - count} more lines`;
            rows.push({ entry, kind: "more", text: label, isFirst: false });
        }
        return rows;
    }

    #tableRows(entry, columns) {
        const { columns: names, rows } = entry.table;
        const lengths = names.map((name, index) =>
            rows.reduce((longest, cells) => Math.max(longest, textOfPieces(cells[index]).length), name.length)
        );
        let widths;
        // The widest columns give way first.
        for (let limit = MAXIMUM_CELL_WIDTH; limit >= MINIMUM_CELL_WIDTH; --limit) {
            widths = lengths.map(length => Math.min(length, limit) + CELL_PADDING);
            if (widths.reduce((sum, width) => sum + width, 0) <= columns) break;
        }
        const row = (cells, isHeader) => ({
            entry,
            kind: "table",
            isFirst: isHeader,
            isHeader,
            cells,
            widths,
            text: cells.map(textOfPieces).join("\t"),
        });
        return [
            row(
                names.map(name => [[null, name]]),
                true
            ),
            ...rows.map(cells => row(cells, false)),
        ];
    }

    #columnsFor(entry) {
        const room = this.#width - ROW_PADDING - entry.depth * INDENT;
        const columns = Math.floor(room / (this.#characterWidth || 7));
        const aside = (entry.place ? this.#placeLabel(entry.place).length + 2 : 0) + (entry.count > 1 ? 7 : 0);
        return Math.max(MINIMUM_COLUMNS, columns - aside);
    }

    #placeLabel(place) {
        return placeLabel(place, this.#width < 560 ? 14 : 28);
    }

    #colored(input) {
        const pieces = [];
        let state = this.#tokenizer?.initialState;
        for (const line of input.split("\n")) {
            if (pieces.length) pieces.push([null, "\n"]);
            const result = this.#tokenizer?.tokenize(line, state);
            state = result?.state;
            let position = 0;
            for (const [start, end, className] of result?.tokens ?? []) {
                pieces.push([null, line.slice(position, start)], [className, line.slice(start, end)]);
                position = end;
            }
            pieces.push([null, line.slice(position)]);
        }
        return pieces;
    }

    /** Makes the rows of an entry again, in their place. */
    #replace(entry) {
        const previous = entry.rows;
        entry.rows = null;
        // A flood repeats the last entry, so the search starts at the end.
        const start = previous ? this.#rows.lastIndexOf(previous[0]) : -1;
        if (start < 0) return;
        const rows = this.#rowsOf(entry);
        this.#rows = this.#rows.slice(0, start).concat(rows, this.#rows.slice(start + previous.length));
        this.#forgetMissingSelection();
        this.list.splice(start, previous.length, rows.length);
        this.#reselect();
        return start;
    }

    // Breaks the text again for another width. What is at the top of the view stays there.
    #rewrap() {
        clearTimeout(this.#rewrapTimer);
        const [first] = this.list.visibleRange;
        const entry = this.#rows[first]?.entry;
        const line = entry?.rows.indexOf(this.#rows[first]) ?? 0;
        for (const each of this.#entries) if (this.#isTooWide(each)) each.rows = null;
        this.#arrangeLater();
        this.#flush();
        if (!entry?.rows || this.list.isAtEnd) return;
        const index = this.#rows.indexOf(entry.rows[Math.min(line, entry.rows.length - 1)]);
        if (index >= 0) this.list.scrollToIndex(index, "start");
    }

    // While the width changes, a long history has to wait until that is over, but for what is in view.
    #rewrapView() {
        clearTimeout(this.#rewrapTimer);
        this.#rewrapTimer = setTimeout(() => this.#rewrap(), REWRAP_DELAY);
        const [first, end] = this.list.visibleRange;
        const entries = new Set(this.#rows.slice(first, end).map(({ entry }) => entry));
        for (const entry of entries) if (this.#isTooWide(entry)) this.#replace(entry);
    }

    // A text that was broken takes other lines in any other width.
    #isTooWide(entry) {
        return entry.longestLine > this.#columnsFor(entry);
    }

    #onResize(width) {
        if (width === 0) return;
        if (this.#characterWidth === 0) this.#characterWidth = characterWidthIn(this.list.element);
        else if (width === this.#width) return;
        this.#width = width;
        if (this.#rows.length > ROWS_WRAPPED_AT_ONCE) this.#rewrapView();
        else this.#rewrap();
    }

    #isMainRow(row) {
        return (
            row.entry.kind !== "navigation" && (row.isFirst === true || row.kind === "more" || row instanceof Detail)
        );
    }

    /** The index of the row of a detail or of "Show more", or of the first one of an entry. */
    #indexOf(item) {
        return item ? this.#rows.indexOf(item instanceof Entry ? item.rows?.[0] : item) : -1;
    }

    #reselect() {
        const index = this.#indexOf(this.#selected);
        if (index < 0) this.#selected = null;
        this.list.select(index, { reveal: false, silent: true });
    }

    #onSelect(index) {
        const row = this.#rows[index] ?? null;
        const item = row instanceof Detail || row?.kind === "more" ? row : (row?.entry ?? null);
        if (item !== this.#selected) {
            this.#selected = item;
            this.list.refresh();
        }
        if (this.#indexOf(item) !== index) this.#reselect();
    }

    #setLevel(level) {
        this.#level = level;
        this.#arrangeLater();
    }

    #showOptions() {
        const { session, settings } = this.#shell;
        const keeps = settings.get(KEEP_SETTING) === true;
        showMenu(
            [
                {
                    label: "Keep messages when the page changes",
                    checked: keeps,
                    action: () => {
                        settings.set(KEEP_SETTING, !keeps);
                        for (const type of ["console-message", "error-message", "evaluation"])
                            session.keepOnNavigation(type, !keeps);
                    },
                },
            ],
            { anchor: this.options, alignEnd: true }
        );
    }

    #updateEmpty() {
        this.empty.hidden = this.#rows.length > 0;
        if (this.empty.hidden) return;
        const isFiltered = this.#entries.length > 0;
        if (this.empty.dataset.filtered === String(isFiltered)) return;
        this.empty.dataset.filtered = String(isFiltered);
        fill(
            this.empty,
            isFiltered
                ? emptyState("No messages match", {
                      label: "Show all",
                      onClick: () => {
                          this.filter.value = "";
                          this.levels.value = "all";
                          this.#setLevel("all");
                      },
                  })
                : emptyState("No messages yet")
        );
    }

    // Drawing

    #renderRow(target, index) {
        const row = this.#rows[index];
        const { entry } = row;
        let [mark, twisty, content, count, place] = target.children;
        if (!content) {
            mark = element("span", { class: "mark" });
            twisty = element("span", { class: "twisty" }, icon("chevron"));
            content = element("span", { class: "content" });
            count = element("span", { class: "count" });
            place = element("span", { class: "place" });
            target.append(mark, twisty, content, count, place);
        }
        const isDetail = row instanceof Detail;
        const canOpen = isDetail ? row.canOpen : row.isFirst && entry.canOpen;
        const isOpen = isDetail ? row.isOpen : entry.isOpen;
        const depth = entry.depth + (isDetail ? row.depth + 1 : 0);
        target.style.setProperty("--depth", String(depth));
        target.setAttribute("aria-level", String(depth + 1));
        if (canOpen) target.setAttribute("aria-expanded", String(isOpen));
        else target.removeAttribute("aria-expanded");

        const markName = row.isFirst
            ? (MARK_OF_KIND[entry.category === "error" ? "error" : entry.kind] ?? MARK_OF_KIND[entry.category])
            : null;
        if (mark.dataset.icon !== (markName ?? "")) {
            mark.dataset.icon = markName ?? "";
            fill(mark, markName && icon(markName));
        }
        count.textContent = row.isFirst && entry.count > 1 ? (entry.count > 9999 ? "9999+" : String(entry.count)) : "";
        const source = isDetail ? (row.kind === "frame" ? placeOf(row.frame) : null) : row.isFirst ? entry.place : null;
        place.textContent = source ? this.#placeLabel(source) : "";
        if (source) place.dataset.tooltip = `${source.url}:${source.line}`;
        else delete place.dataset.tooltip;

        this.#drawContent(content, row);
        this.#drawn.set(target, { row, index, content });
        return [
            entry.kind,
            entry.category,
            `${row.kind}-row`,
            row.isFirst ? "first" : "",
            row.isHeader ? "header" : "",
            canOpen ? "" : "leaf",
            canOpen && isOpen ? "open" : "",
            entry.isGroup ? "group" : "",
            !isDetail && this.#selected === entry ? "chosen" : "",
        ].join(" ");
    }

    #drawContent(content, row) {
        if (row.kind === "property") return renderProperty(content, row.item);
        if (row.kind === "table") {
            return fill(
                content,
                row.cells.map((pieces, index) => [
                    index > 0 && text("gap", "\t"),
                    element(
                        "span",
                        { class: "table-cell", style: { width: `${row.widths[index]}ch` } },
                        this.#spans(pieces)
                    ),
                ])
            );
        }
        if (row.kind === "frame") return fill(content, text(row.frame.name ? "a" : "d", row.frame.name || "anonymous"));
        if (row.kind === "gone") return fill(content, text("d", row.text));
        if (row.kind === "more") return fill(content, text("show-more", row.text));
        return fill(content, this.#spans(row.pieces));
    }

    // Pieces of one object share an element, which opens the object or shows the node.
    #spans(pieces) {
        const spans = [];
        let wrapper = null;
        let wrapped = null;
        for (const [style, content, grip] of pieces) {
            const span = style === null ? content : text(style, content);
            if (!grip) {
                wrapped = null;
                spans.push(span);
                continue;
            }
            if (grip !== wrapped) {
                wrapped = grip;
                wrapper = text(`value ${kindOf(grip)}`, "");
                this.#gripOfSpan.set(wrapper, grip);
                spans.push(wrapper);
            }
            wrapper.append(span);
        }
        return spans;
    }

    #textOf(row) {
        if (row.kind === "property") return renderPropertyText(row.item);
        if (row.kind === "frame") return row.frame.name || "anonymous";
        return row.text;
    }

    // Opening and closing

    async #toggle(row, opens = null) {
        if (!row) return;
        if (row.kind === "more") {
            row.entry.showsAll = true;
            if (this.#selected === row) this.#selected = row.entry;
            this.#replace(row.entry);
            return;
        }
        const { entry } = row;
        const isDetail = row instanceof Detail;
        const item = isDetail ? row : entry;
        if (!item.canOpen || opens === item.isOpen) return;
        item.isOpen = !item.isOpen;
        if (entry.isGroup && !isDetail) return this.#arrangeLater();
        if (item.isOpen && !isDetail && !entry.details) await this.#loadDetails(entry);
        else if (item.isOpen && isDetail && !row.children) {
            row.children = await this.#loadChildren(row);
        }
        const start = this.#replace(entry);
        // Stay here, even if this was the last entry and the view was at its end.
        if (start !== undefined) this.list.scrollToIndex(start + (isDetail ? entry.rows.indexOf(row) : 0));
    }

    #frameDetails(entry) {
        return entry.frames.map(frame => new Detail(entry, "frame", 0, { frame }));
    }

    async #loadDetails(entry) {
        const { objects, frames } = entry;
        const details = this.#frameDetails(entry);
        // One object opens right away. Several, or one below the calls, each have a row first.
        if (objects.length === 1 && !frames.length) {
            details.push(...(await this.#loadObject(entry, property("", objects[0]), 0)));
        } else {
            for (const object of objects)
                details.push(new Detail(entry, "property", 0, { item: property("", object) }));
        }
        entry.details = details;
    }

    async #loadChildren(row) {
        const depth = row.depth + 1;
        if (!row.isLongText) return this.#loadObject(row.entry, row.item, depth);
        const columns = Math.max(MINIMUM_COLUMNS, this.#columnsFor(row.entry) - (depth + 1) * 2);
        return breakPieces([["s", row.item.value]], columns).map(line => new Detail(row.entry, "line", depth, line));
    }

    async #loadObject(entry, item, depth) {
        const { target } = this.#shell;
        try {
            const children = await loadProperties(target, item);
            // The entry of another page than this target's has nothing to open, so there is one holder.
            const actors = actorsOfProperties(children);
            target.hold(actors);
            entry.holder = target;
            entry.held.push(...actors);
            if (entry.isRemoved) this.#releaseObjects(entry);
            if (children.length === 0) return [new Detail(entry, "gone", depth, { text: "No properties" })];
            return children.map(child => new Detail(entry, "property", depth, { item: child }));
        } catch {
            return [new Detail(entry, "gone", depth, { text: "No longer available" })];
        }
    }

    // The pointer and the keys

    #nodeAt(target) {
        const span = target instanceof Element ? target.closest(".value.node") : null;
        return span ? (this.#gripOfSpan.get(span) ?? null) : null;
    }

    async #hoverNode(grip) {
        if (grip === this.#hoveredNode) return;
        this.#hoveredNode = grip;
        const { target } = this.#shell;
        if (!target) return;
        if (!grip) return target.highlight(null);
        let actor = this.#nodeActors.get(grip);
        if (actor === undefined && grip.contentDomReference) {
            try {
                const { nodeFront } = await target.request("walker", "getNodeActorFromContentDomReference", {
                    contentDomReference: grip.contentDomReference,
                });
                actor = nodeFront?.node?.actor ?? null;
            } catch {
                actor = null;
            }
            this.#nodeActors.set(grip, actor);
        }
        if (grip === this.#hoveredNode) target.highlight(actor ?? null);
    }

    #onClick(event, index) {
        if (this.#wasDragged) return;
        const row = this.#rows[index];
        const target = event.target;
        if (!row || !(target instanceof Element)) return;
        if (target.closest(".place")) {
            const place = row.kind === "frame" ? placeOf(row.frame) : row.entry.place;
            if (place) this.#shell.showSource({ ...place, column: Math.max(0, place.column - 1) });
            return;
        }
        const node = this.#nodeAt(target);
        if (node) return this.#shell.inspectNode(node);
        const isToggle =
            row.kind === "more" ||
            target.closest(".twisty, .value") ||
            (row.entry.isGroup && !(row instanceof Detail)) ||
            (row.kind === "property" && row.canOpen);
        if (isToggle) this.#toggle(row);
        if (row.kind !== "more") this.list.select(index, { reveal: false, event });
    }

    #onKeyDown(event, row) {
        if (hasCommandKey(event) && event.key.toLowerCase() === "a") {
            const last = this.#rows.at(-1);
            if (last) this.#select({ row: this.#rows[0], column: 0 }, { row: last, column: this.#textOf(last).length });
            return true;
        }
        if (!row || event.altKey || event.ctrlKey || event.metaKey) return false;
        if (event.key === "ArrowRight") {
            this.#toggle(row, true);
            return true;
        }
        if (event.key !== "ArrowLeft") return false;
        const item = row instanceof Detail ? row : row.entry;
        if (item.isOpen && item.canOpen) this.#toggle(row, false);
        else if (row instanceof Detail) {
            // To the row that this one is in.
            const { rows } = row.entry;
            const parent = rows
                .slice(0, rows.indexOf(row))
                .findLast(other => other instanceof Detail && other.depth < row.depth);
            this.list.select(this.#indexOf(parent ?? row.entry), { event });
        } else if (row.entry.group?.rows) {
            this.list.select(this.#indexOf(row.entry.group), { event });
        }
        return true;
    }

    #onContextMenu(event, row) {
        const entry = row?.entry ?? null;
        const isProperty = row?.kind === "property" && "value" in row.item;
        const node = this.#nodeAt(event.target);
        const place = row?.kind === "frame" ? placeOf(row.frame) : (entry?.place ?? null);
        const selected = this.#selectedText;
        const copy = content => this.#shell.copy(content);
        showContextMenu(event, [
            selected && { label: "Copy", action: () => copy(selected) },
            isProperty && { label: "Copy value", action: () => copy(copyableText(row.item.value)) },
            entry && { label: "Copy message", action: () => copy(entry.text) },
            this.#entries.length > 0 && {
                label: "Copy all messages",
                action: () =>
                    copy(
                        [...new Set(this.#rows.map(({ entry: each }) => each))].map(({ text: each }) => each).join("\n")
                    ),
            },
            null,
            node && { label: "Show in Elements", action: () => this.#shell.inspectNode(node) },
            place && {
                label: "Show in Sources",
                action: () => this.#shell.showSource({ ...place, column: Math.max(0, place.column - 1) }),
            },
            entry?.kind === "input" && {
                label: "Edit and run again",
                action: () => {
                    this.#shell.prompt.setValue(entry.input);
                    this.#shell.prompt.focus();
                },
            },
            null,
            this.#entries.length > 0 && { label: "Clear", action: () => this.#shell.clearConsole() },
        ]);
    }

    // Selected text. Rows lie in the page in any order, so the page's own selection cannot go over several.

    #positionAt({ clientX, clientY }) {
        const index = Math.max(0, Math.min(this.list.indexAt(clientY), this.#rows.length - 1));
        const row = this.#rows[index];
        if (!row) return null;
        const drawn = [...this.#drawn.values()].find(candidate => candidate.row === row);
        const length = this.#textOf(row).length;
        if (!drawn) return { row, column: 0 };
        const caret = document.caretPositionFromPoint(clientX, clientY);
        if (caret && drawn.content.contains(caret.offsetNode)) {
            return { row, column: Math.min(length, offsetInText(drawn.content, caret.offsetNode, caret.offset)) };
        }
        return { row, column: clientX > drawn.content.getBoundingClientRect().left ? length : 0 };
    }

    #select(anchor, focus) {
        this.#selection = anchor && focus ? { anchor, focus } : null;
        this.#decorateTask.schedule();
    }

    #forgetMissingSelection() {
        if (!this.#selection) return;
        const { anchor, focus } = this.#selection;
        if (!this.#rows.includes(anchor.row) || !this.#rows.includes(focus.row)) this.#selection = null;
    }

    // The selection from its start to its end, each as `[index of the row, column]`.
    get #selectedRange() {
        if (!this.#selection) return null;
        const places = [this.#selection.anchor, this.#selection.focus].map(({ row, column }) => [
            this.#rows.indexOf(row),
            column,
        ]);
        const [[anchorRow, anchorColumn], [focusRow, focusColumn]] = places;
        if (anchorRow < 0 || focusRow < 0 || (anchorRow === focusRow && anchorColumn === focusColumn)) return null;
        return anchorRow < focusRow || (anchorRow === focusRow && anchorColumn < focusColumn)
            ? places
            : places.reverse();
    }

    get #selectedText() {
        const range = this.#selectedRange;
        if (!range) return "";
        const [[first, start], [last, end]] = range;
        let selected = "";
        for (let index = first; index <= last; ++index) {
            const row = this.#rows[index];
            if (row.kind === "more") continue;
            selected += this.#textOf(row).slice(index === first ? start : 0, index === last ? end : undefined);
            if (index < last && !row.isSoft) selected += "\n";
        }
        return selected;
    }

    #onPointerDown(event) {
        this.#wasDragged = false;
        const target = event.target;
        if (event.button !== 0 || !(target instanceof Element) || !target.closest(".row")) return;
        // A press alone selects nothing, as it can be the start of a selection of text. The click does.
        event.stopPropagation();
        const anchor = event.shiftKey && this.#selection ? this.#selection.anchor : this.#positionAt(event);
        this.#select(anchor, event.shiftKey ? this.#positionAt(event) : anchor);

        const view = this.list.element;
        const controller = new AbortController();
        const options = { signal: controller.signal };
        let last = event;
        const task = new FrameTask(() => {
            const { top, bottom } = view.getBoundingClientRect();
            const beyond = last.clientY < top ? last.clientY - top : Math.max(0, last.clientY - bottom);
            if (beyond !== 0) view.scrollTop += Math.sign(beyond) * Math.min(60, Math.abs(beyond));
            this.#select(anchor, this.#positionAt(last));
            if (beyond !== 0 && !controller.signal.aborted) task.schedule();
        });
        view.addEventListener(
            "pointermove",
            moveEvent => {
                last = moveEvent;
                // The button may come up outside of the view.
                if (last.buttons === 0) return controller.abort();
                if (!this.#wasDragged) {
                    if (Math.hypot(last.clientX - event.clientX, last.clientY - event.clientY) < 3) return;
                    this.#wasDragged = true;
                    view.setPointerCapture(event.pointerId);
                }
                task.schedule();
            },
            options
        );
        for (const type of ["pointerup", "pointercancel", "lostpointercapture"])
            view.addEventListener(type, () => controller.abort(), options);
    }

    #selectWord(event) {
        if (!event.target.closest?.(".content")) return;
        const position = this.#positionAt(event);
        if (!position) return;
        const { row, column } = position;
        const content = this.#textOf(row);
        const isWord = character => /[\p{ID_Continue}$]/u.test(character ?? "");
        let start = column;
        let end = column;
        while (start > 0 && isWord(content[start - 1])) --start;
        while (end < content.length && isWord(content[end])) ++end;
        this.#select({ row, column: start }, { row, column: end });
    }

    #onCopy(event) {
        const selected = this.#selected;
        const content = this.#selectedText || (selected instanceof Detail ? this.#textOf(selected) : selected?.text);
        if (!content || event.target.closest?.("input, textarea")) return;
        event.preventDefault();
        event.clipboardData.setData("text/plain", content);
    }

    #clearRanges() {
        for (const [highlight, range] of this.#ranges) highlight.delete(range);
        this.#ranges = [];
    }

    // Marks the selected text, and what the filter found, in the rows that have elements.
    #decorate() {
        this.#decorateTask.cancel();
        this.#clearRanges();
        const range = this.#selectedRange;
        if (!range && !this.#words.length) return;
        for (const [target, { row, index, content }] of this.#drawn) {
            if (target.hidden) continue;
            if (this.#words.length && row.text && row.kind === "text") {
                const line = row.text.toLowerCase();
                for (const word of this.#words) {
                    for (let start = line.indexOf(word); start >= 0; start = line.indexOf(word, start + word.length))
                        this.#addRange("match", content, start, start + word.length);
                }
            }
            if (!range || index < range[0][0] || index > range[1][0]) continue;
            const end = index === range[1][0] ? range[1][1] : content.textContent.length;
            this.#addRange("text-selection", content, index === range[0][0] ? range[0][1] : 0, end);
        }
    }

    #addRange(name, content, start, end) {
        if (start >= end) return;
        const [startNode, startOffset] = positionInText(content, start);
        const [endNode, endOffset] = positionInText(content, end);
        if (!startNode || !endNode) return;
        const range = new StaticRange({ startContainer: startNode, startOffset, endContainer: endNode, endOffset });
        const highlight = highlightNamed(name);
        highlight.add(range);
        this.#ranges.push([highlight, range]);
    }
}

function renderPropertyText(item) {
    const content = element("span");
    renderProperty(content, item);
    return content.textContent;
}

export async function create(shell) {
    await loadStyleSheet(new URL("panel-console.css", import.meta.url));
    return new ConsolePanel(shell);
}
