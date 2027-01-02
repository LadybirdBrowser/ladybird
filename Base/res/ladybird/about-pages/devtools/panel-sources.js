/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The scripts and style sheets of the page, and the debugger. Lines count from one and columns from zero, as the server
// has them, in everything that is about the source. Places in the view count both from zero, and differ from those in
// the source when the view shows it laid out.

import {
    Completions,
    FrameTask,
    SplitView,
    editInline,
    element,
    emptyState,
    fill,
    hasCommandKey,
    hideTooltip,
    icon,
    loadStyleSheet,
    nameOfURL,
    setPressed,
    shortcutText,
    showContextMenu,
    showMenu,
    showTooltip,
    text,
    toolButton,
} from "./dom.js";
import {
    actorsOfProperties,
    canExpandProperty,
    gripActors,
    isObjectGrip,
    loadProperties,
    property,
    renderProperty,
    valueElement,
} from "./grip.js";
import { DebuggerButtons } from "./debugger.js";
import { tokenizerFor } from "./highlight-js.js";
import { MAXIMUM_LENGTH_TO_LAY_OUT, prettyPrint } from "./pretty-print.js";
import { isGone } from "./protocol.js";
import { FindControls, TextView } from "./text-view.js";
import { Tree } from "./tree.js";
import { VirtualList } from "./virtual-list.js";

const MAXIMUM_KEPT_TEXTS = 12;
const MAXIMUM_OPENED_AGAIN = 100;
const FRAMES_AT_ONCE = 200;
const HOVER_DELAY = 250;
const SMALL_HOST_LENGTH = 30;

const IDENTIFIER_CHAIN = /[\p{ID_Start}$_][\p{ID_Continue}$]*(?:\??\.[\p{ID_Start}$_][\p{ID_Continue}$]*)*/gu;
const WORD_OR_MARK = /[\p{ID_Continue}$]+|[-+*\/%=<>!&|^?~.]+|\S/uy;

/** The start of the name of a function, for the column of the parenthesis that calls it. */
const startOfWord = (line, column) =>
    line[column] === "(" ? column - /[\p{ID_Continue}$]*$/u.exec(line.slice(0, column))[0].length : column;

const endOfWord = (line, column) => {
    WORD_OR_MARK.lastIndex = column;
    return WORD_OR_MARK.test(line) ? WORD_OR_MARK.lastIndex : column + 1;
};

const nextFrame = () => new Promise(requestAnimationFrame);

/** The index of the first number in a sorted list that is not below a limit. */
function lowerBound(numbers, limit) {
    let low = 0;
    let high = numbers.length;
    while (low < high) {
        const middle = (low + high) >> 1;
        if (numbers[middle] < limit) low = middle + 1;
        else high = middle;
    }
    return low;
}

/** A text of the page: a script, a style sheet, or a document with the scripts in it. */
class SourceFile {
    /** What the server has for it: one script, or all of a document's. */
    scripts = [];
    styleSheet = null;
    /** Whether to lay it out, which is null until somebody decides. */
    isLaidOut = null;
    /** Whether the list of files leaves it out. */
    isHidden = false;
    #content = null;
    #stops = null;

    constructor(key, url, label = null) {
        this.key = key;
        this.url = url;
        const address = URL.parse(url);
        this.host = address ? address.host || address.protocol : "";
        this.name = label ?? (nameOfURL(url) + (address?.search ?? "") || "Unnamed script");
        this.folders = address?.host ? address.pathname.split("/").slice(1, -1).filter(Boolean) : [];
    }

    get isScript() {
        return this.scripts.length > 0;
    }

    get isIgnored() {
        return this.isScript && this.scripts.every(script => script.isBlackBoxed);
    }

    /** Whether the text was asked for and is still the one of the page. */
    get hasContent() {
        return this.#content !== null;
    }

    get path() {
        return `${this.host}/${[...this.folders, this.name].join("/")}`;
    }

    addScript(script) {
        // The document's scripts share its text. Another script with the same address takes the place of the one
        // before.
        if (script.isInlineSource) this.scripts.push(script);
        else {
            this.scripts = [script];
            this.#content = null;
        }
        this.#stops = null;
    }

    removeScript(actor) {
        const isLast = this.scripts.at(-1)?.actor === actor;
        this.scripts = this.scripts.filter(script => script.actor !== actor);
        this.#stops = null;
        if (isLast) this.#content = null;
    }

    removeStyleSheet(resourceId) {
        if (this.styleSheet?.resourceId !== resourceId) return;
        this.styleSheet = null;
        if (!this.isScript) this.#content = null;
    }

    setStyleSheet(styleSheet) {
        if (this.styleSheet?.resourceId === styleSheet.resourceId) return;
        this.styleSheet = styleSheet;
        if (!this.isScript) this.#content = null;
    }

    /** The source as `{ text, contentType }`. */
    content(target) {
        this.#content ??= this.#load(target).catch(error => {
            this.#content = null;
            throw error;
        });
        return this.#content;
    }

    forgetContent() {
        this.#content = null;
    }

    async #load(target) {
        if (!this.isScript) {
            const { resourceId } = this.styleSheet;
            const { text: source } = await target.request("styleSheets", "getText", { resourceId });
            return { text: source ?? "", contentType: "text/css" };
        }
        const script = this.scripts.at(-1);
        const { source, contentType } = await target.requestActor(script.actor, "source");
        // While the document loads there is only the text of the script, whose lines still are those of the document.
        if (script.isInlineSource && contentType === "text/javascript") {
            this.#content = null;
            return { text: "\n".repeat(Math.min(script.sourceStartLine - 1, 1_000_000)) + source, contentType };
        }
        return { text: source ?? "", contentType };
    }

    /** The places where the debugger can stop: `{ lines, at }`, with the columns and the script of each line. */
    stops(target) {
        this.#stops ??= this.#loadStops(target).catch(error => {
            this.#stops = null;
            throw error;
        });
        return this.#stops;
    }

    async #loadStops(target) {
        const at = new Map();
        await Promise.all(
            this.scripts.map(async script => {
                const { positions } = await target.requestActor(script.actor, "getBreakpointPositionsCompressed", {
                    query: {},
                });
                for (const [line, columns] of Object.entries(positions ?? {})) {
                    if (!at.has(Number(line))) at.set(Number(line), { columns, script });
                }
            })
        );
        return { lines: [...at.keys()].sort((a, b) => a - b), at };
    }
}

/** All files of the page. `onChange` runs once per frame, and `onEdit(file)` when the text of one changed. */
class SourceFiles {
    #files = new Map();
    #byActor = new Map();
    #task;
    #stops = [];

    constructor(session, { onChange, onEdit }) {
        this.#task = new FrameTask(onChange);
        this.#stops.push(
            session.onResource("source", {
                available: scripts => this.add(scripts),
                removed: scripts => this.#remove(scripts, "actor", (file, actor) => file.removeScript(actor)),
            }),
            session.onResource(
                "stylesheet",
                {
                    available: sheets => this.#setStyleSheets(sheets),
                    updated: sheets => {
                        for (const { resourceId } of sheets) {
                            const file = this.#byActor.get(resourceId);
                            if (!file || file.isScript) continue;
                            file.forgetContent();
                            onEdit(file);
                        }
                    },
                    removed: sheets =>
                        this.#remove(sheets, "resourceId", (file, resourceId) => file.removeStyleSheet(resourceId)),
                },
                { watch: false }
            )
        );
    }

    get all() {
        return [...this.#files.values()];
    }

    /** The file with an address, or with the script or style sheet that the server names so. */
    find({ url = null, sourceId = null }) {
        const withoutHash = url?.split("#")[0];
        return this.#byActor.get(sourceId) ?? this.#files.get(url) ?? this.#files.get(withoutHash) ?? null;
    }

    dispose() {
        this.#task.cancel();
        for (const stop of this.#stops) stop();
    }

    #file(key, url, label) {
        let file = this.#files.get(key);
        if (!file) this.#files.set(key, (file = new SourceFile(key, url, label)));
        return file;
    }

    /** Takes scripts from the server. */
    add(scripts) {
        for (const script of scripts) {
            if (!script.actor || this.#byActor.has(script.actor)) continue;
            const url = typeof script.url === "string" ? script.url : "";
            // Code without an address, as what the console ran, shows only when the script pauses there.
            const isNamed = url !== "" && !/^\(.*\)$/.test(url);
            const file = this.#file(isNamed ? url : script.actor, isNamed ? url : "");
            file.addScript(script);
            file.isHidden = !isNamed;
            this.#byActor.set(script.actor, file);
        }
        this.#task.schedule();
    }

    #setStyleSheets(sheets) {
        let inlineCount = 0;
        for (const sheet of sheets) {
            const isInline = !sheet.href;
            const number = isInline ? ++inlineCount : 0;
            const file = isInline
                ? this.#file(sheet.resourceId, sheet.nodeHref ?? "", `<style> ${number}`)
                : this.#file(sheet.href, sheet.href);
            file.setStyleSheet(sheet);
            file.isHidden = Boolean(sheet.system);
            this.#byActor.set(sheet.resourceId, file);
        }
        this.#task.schedule();
    }

    // Takes away what the server or the session let go of, and the files that nothing is left of.
    #remove(resources, member, removeFrom) {
        for (const resource of resources) {
            const name = resource[member];
            const file = this.#byActor.get(name);
            if (!file) continue;
            this.#byActor.delete(name);
            removeFrom(file, name);
            if (!file.isScript && !file.styleSheet) this.#files.delete(file.key);
        }
        this.#task.schedule();
    }
}

/** The tree of files by host and folder. */
class FileTree {
    #onOpen;
    #toggled = new Map();
    #items = new Map();
    #isRestoring = false;

    constructor({ onOpen, onContextMenu }) {
        this.#onOpen = onOpen;
        this.tree = new Tree({
            label: "Files",
            className: "sources-files",
            rowHeight: 22,
            canExpand: item => item.children !== null,
            loadChildren: item => item.children,
            renderRow: (content, item) => this.#renderRow(content, item),
            onSelect: (item, event) => event && item?.file && this.#onOpen(item.file),
            onActivate: item => (item.file ? this.#onOpen(item.file) : this.tree.toggle(item)),
            onToggle: (item, isExpanded) => !this.#isRestoring && this.#toggled.set(item.path, isExpanded),
            onContextMenu: (event, item) => item?.file && onContextMenu(event, item.file),
        });
    }

    async setFiles(files, pageHost) {
        const root = { folders: new Map(), files: [], path: "" };
        for (const file of files) {
            let folder = root;
            for (const name of [file.host || "Other", ...file.folders]) {
                let next = folder.folders.get(name);
                if (!next) {
                    next = { name, folders: new Map(), files: [], path: `${folder.path}/${name}`, count: 0 };
                    folder.folders.set(name, next);
                }
                ++next.count;
                folder = next;
            }
            folder.files.push(file);
        }

        const previous = this.#items;
        this.#items = new Map();
        const byName = (a, b) => a.name.localeCompare(b.name, undefined, { numeric: true });
        const itemsOf = (folder, depth) => [
            ...[...folder.folders.values()]
                .sort((a, b) => (depth === 0 ? (b.name === pageHost) - (a.name === pageHost) : 0) || byName(a, b))
                .map(child => itemOf(child, depth)),
            ...folder.files.sort(byName).map(file => {
                const item = { name: file.name, file, children: null, path: file.key };
                this.#items.set(file, item);
                return item;
            }),
        ];
        const itemOf = (folder, depth) => {
            let { name } = folder;
            // A folder with one folder in it takes no row of its own.
            while (depth > 0 && folder.files.length === 0 && folder.folders.size === 1) {
                [folder] = folder.folders.values();
                name += `/${folder.name}`;
            }
            return {
                name,
                file: null,
                path: folder.path,
                children: itemsOf(folder, depth + 1),
                isOpenAtFirst:
                    (depth === 0 && (name === pageHost || root.folders.size === 1)) ||
                    folder.count <= SMALL_HOST_LENGTH,
                isHost: depth === 0,
            };
        };
        const roots = itemsOf(root, 0);
        for (const item of roots)
            if (item.isHost && item.name !== pageHost && roots.length > 1) item.isOpenAtFirst = false;

        const { selected } = this.tree;
        this.#isRestoring = true;
        this.tree.setRoots(roots);
        const open = async item => {
            if (!item.children || !(this.#toggled.get(item.path) ?? item.isOpenAtFirst)) return;
            await this.tree.expand(item);
            for (const child of item.children) await open(child);
        };
        for (const item of roots) await open(item);
        this.#isRestoring = false;
        const file = files.find(({ key }) => key === selected?.path);
        if (file && previous.size) this.tree.select(this.#items.get(file), { reveal: false });
    }

    /** Shows which file is open. */
    async select(file) {
        const item = this.#items.get(file);
        if (item && item !== this.tree.selected) await this.tree.reveal(item);
    }

    refresh() {
        this.tree.refresh();
    }

    #renderRow(content, { name, file, isHost }) {
        content.textContent = name;
        if (file) content.dataset.tooltip = file.url;
        else delete content.dataset.tooltip;
        return `${isHost ? "host" : ""} ${file?.isIgnored ? "ignored" : ""}`;
    }
}

/** A field over the panel to open a file by a part of its name. ":12" at the end goes to a line. */
class FileFinder {
    #files;
    #onChoose;
    #matches = [];
    #previousFocus = null;

    constructor({ files, onChoose }) {
        this.#files = files;
        this.#onChoose = onChoose;
        this.list = new VirtualList({
            label: "Files",
            rowHeight: 26,
            inset: 4,
            renderRow: (row, index) => this.#renderRow(row, this.#matches[index]),
            onRowClick: (event, index) => this.#choose(index),
            onRender: () => this.#markActive(),
        });
        this.list.element.setAttribute("tabindex", "-1");
        this.nothing = element("p", { role: "status", hidden: true }, "No matches");
        this.input = element("input", {
            type: "text",
            placeholder: "Go to file",
            "aria-label": "Go to file",
            role: "combobox",
            "aria-expanded": "true",
            "aria-controls": this.list.id,
            autocomplete: "off",
            spellcheck: "false",
            oninput: () => this.#update(),
            onkeydown: event => this.#onKeyDown(event),
            onblur: () => this.close({ restoreFocus: false }),
        });
        this.element = element(
            "div",
            // The field keeps the focus.
            {
                class: "sources-finder",
                hidden: true,
                onpointerdown: event => event.target !== this.input && event.preventDefault(),
            },
            this.input,
            this.list.element,
            this.nothing
        );
    }

    open() {
        if (!this.element.hidden) return;
        this.#previousFocus = document.activeElement;
        this.element.hidden = false;
        this.input.value = "";
        this.input.focus();
        this.#update();
    }

    close({ restoreFocus = true } = {}) {
        if (this.element.hidden) return;
        this.element.hidden = true;
        if (restoreFocus) this.#previousFocus?.focus({ preventScroll: true });
    }

    dispose() {
        this.list.dispose();
    }

    #query() {
        const [, name, line, column] = /^(.*?)(?::(\d*)(?::(\d*))?)?$/s.exec(this.input.value.trim());
        return { name, line: Number(line) || null, column: Math.max(0, (Number(column) || 1) - 1) };
    }

    #update() {
        const { name, line } = this.#query();
        const words = name.toLowerCase().split(/\s+/).filter(Boolean);
        // A line alone is one of the file that shows.
        this.#matches =
            words.length === 0 && line !== null
                ? []
                : this.#files()
                      .map(file => ({ file, rank: rankOf(file, words) }))
                      .filter(({ rank }) => rank >= 0)
                      .sort((a, b) => a.rank - b.rank || a.file.path.length - b.file.path.length)
                      .slice(0, 500)
                      .map(({ file }) => ({ file, words }));
        this.list.setCount(this.#matches.length);
        this.list.select(this.#matches.length ? 0 : -1);
        this.nothing.hidden = this.#matches.length > 0 || words.length === 0;
        this.list.element.style.height = `${Math.min(this.#matches.length, 10) * 26 + (this.#matches.length ? 8 : 0)}px`;
    }

    #markActive() {
        const active = this.list.element.getAttribute("aria-activedescendant");
        if (active) this.input.setAttribute("aria-activedescendant", active);
        else this.input.removeAttribute("aria-activedescendant");
    }

    #renderRow(row, { file, words }) {
        const folder = [file.host, ...file.folders].filter(Boolean).join("/");
        fill(
            row,
            element("span", { class: "name" }, ...boldParts(file.name, words)),
            element("span", { class: "folder" }, folder)
        );
    }

    #choose(index) {
        const { line, column } = this.#query();
        const file = this.#matches[index]?.file ?? null;
        if (!file && line === null) return;
        this.close();
        this.#onChoose(file, line, column);
    }

    #onKeyDown(event) {
        if (event.isComposing) return;
        event.stopPropagation();
        const count = this.#matches.length;
        const selected = this.list.selectedIndex;
        if (event.key === "ArrowDown" && count) this.list.select((selected + 1) % count);
        else if (event.key === "ArrowUp" && count) this.list.select((selected - 1 + count) % count);
        else if (event.key === "Enter") this.#choose(selected);
        else if (event.key === "Escape") this.close();
        else if (hasCommandKey(event) && event.key.toLowerCase() === "p") this.close();
        else return;
        event.preventDefault();
    }
}

function rankOf({ name, path }, words) {
    const lowerName = name.toLowerCase();
    const lowerPath = path.toLowerCase();
    let rank = 0;
    for (const word of words) {
        if (lowerName.startsWith(word)) continue;
        if (lowerName.includes(word)) rank += 1;
        else if (lowerPath.includes(word)) rank += 2;
        else if (isSubsequence(word, lowerName)) rank += 3;
        else return -1;
    }
    return rank;
}

function isSubsequence(word, name) {
    let position = -1;
    for (const character of word) {
        position = name.indexOf(character, position + 1);
        if (position < 0) return false;
    }
    return true;
}

function boldParts(name, words) {
    const parts = [];
    let position = 0;
    for (const word of words) {
        const index = name.toLowerCase().indexOf(word, position);
        if (index < 0) continue;
        parts.push(name.slice(position, index), element("b", null, name.slice(index, index + word.length)));
        position = index + word.length;
    }
    return [...parts, name.slice(position)];
}

/** The text of the open file, with what the debugger has to show in it. */
class SourceView {
    #options;
    #file = null;
    #serial = 0;
    #map = null;
    #controller = null;
    #stops = { lines: [], at: new Map() };
    // The lines of the view that the debugger can stop in, and the first place in the source that each has.
    #stopLines = [];
    #stopPlaces = new Map();
    #breakpoints = new Map();
    #columnMarks = new Map();
    #mark = null;
    #editor = null;
    #hoverTimer = 0;
    #hovered = null;
    // The file whose text is in the view, which is null while another one loads.
    #shown = null;
    #hasFiles = false;

    /**
     * `breakpoints`, `target()`, `isPaused()`, `onOpenFinder()`, `onToggleIgnored(file)`, `valueOf(chain)` for what the
     * pointer is on while the script is paused, `complete` for conditions, `onWatch(expression)`, `notify(message)` and
     * `copy(content)`.
     */
    constructor(options) {
        this.#options = options;
        this.textView = new TextView({
            label: "Source",
            onGutterClick: line => this.#toggleBreakpoint(line),
            onGutterContextMenu: (event, line) => showContextMenu(event, this.#gutterItems(line)),
            onContextMenu: (event, place) => showContextMenu(event, this.#textItems(place)),
            onHover: (place, event) => this.#onHover(place, event),
            decorateLine: line => this.#decorateLine(line),
            describeLine: line => this.#describeLine(line),
            marksOf: line => this.#columnMarks.get(line) ?? null,
        });
        this.title = element(
            "button",
            {
                type: "button",
                class: "tool sources-title",
                "aria-haspopup": "listbox",
                "data-tooltip": `Go to file (${shortcutText("P")})`,
                onclick: () => options.onOpenFinder(),
            },
            element("span", { class: "name" }),
            element("span", { class: "folder" }),
            icon("chevron")
        );
        this.findButton = toolButton({
            label: `Find (${shortcutText("F")})`,
            icon: "search",
            onClick: () => this.find(),
        });
        this.layoutButton = toolButton({
            label: "Format",
            icon: "braces",
            pressed: false,
            onClick: () => this.#setLaidOut(this.#map === null),
        });
        this.ignoreButton = toolButton({
            label: "Ignore when stepping",
            icon: "ignore",
            pressed: false,
            onClick: () => this.#file && options.onToggleIgnored(this.#file),
        });
        this.#createFindBar();
        this.message = element("div", { class: "sources-message" });
        this.element = element(
            "div",
            { class: "sources-view" },
            element(
                "div",
                { class: "subbar" },
                this.title,
                element("span", { class: "space" }),
                this.findButton,
                this.layoutButton,
                this.ignoreButton
            ),
            this.findBar,
            this.textView.element,
            this.message
        );
        this.#showMessage(null);
        this.#updateHeader();
    }

    get file() {
        return this.#file;
    }

    /** Whether there is a file to choose. */
    set hasFiles(hasFiles) {
        if (hasFiles === this.#hasFiles) return;
        this.#hasFiles = hasFiles;
        if (!this.#file) this.#showMessage(null);
    }

    /**
     * Shows a file, at a line and column of the source if they are given. `mark` is a class for the line: "current", or
     * "paused", which also marks the place in the line.
     */
    async open(file, { line = null, column = 0, mark = "current", keepPlace = false } = {}) {
        const serial = ++this.#serial;
        const first = keepPlace ? this.textView.list.visibleRange[0] : 0;
        this.#mark = line === null ? null : { line, column, type: mark };
        if (file !== this.#shown) {
            this.#closeEditor();
            this.#file = file;
            this.#shown = null;
            this.#updateHeader();
            try {
                const target = this.#options.target();
                // What is there quickly needs no message.
                const timer = setTimeout(
                    () => serial === this.#serial && this.#showMessage(emptyState("Loading")),
                    300
                );
                let content;
                try {
                    content = await file.content(target);
                } finally {
                    clearTimeout(timer);
                }
                if (serial !== this.#serial) return;
                await this.#show(file, content, serial);
                if (serial !== this.#serial) return;
                if (keepPlace) this.textView.scrollTo(first, 0, { align: "start" });
            } catch (error) {
                if (serial === this.#serial) this.#fail(error);
                return;
            }
        }
        this.#updateMarks();
        if (line !== null) {
            const place = this.#toView(line, column);
            this.textView.scrollTo(place.line, place.column);
        }
    }

    /** Shows the text of the file again, which changed. */
    reload() {
        if (!this.#file) return;
        this.#shown = null;
        this.open(this.#file, { keepPlace: true });
    }

    /** Shows nothing, with words about why. */
    clear(message = null) {
        ++this.#serial;
        this.#closeEditor();
        this.#file = null;
        this.#shown = null;
        this.#map = null;
        this.#mark = null;
        this.#updateHeader();
        this.#showMessage(message);
    }

    /** Takes the mark from the line that the script paused in. */
    clearPause() {
        if (this.#mark?.type !== "paused") return;
        this.#mark = null;
        this.#updateMarks();
        this.#endHover();
    }

    /** Goes to a line and column of the view. */
    goTo(line, column) {
        if (!this.#file) return;
        line = Math.max(0, Math.min(line, this.textView.lineCount - 1));
        // A laid out line starts with space, which no place in the source stands for.
        column = Math.max(column, this.textView.lineText(line).search(/\S|$/));
        const place = this.#toSource(line, column);
        this.#mark = { ...place, type: "current" };
        this.#updateMarks();
        this.textView.scrollTo(line, column);
        this.textView.focus();
    }

    /** Says that breakpoints, or whether the file is ignored, changed. */
    update() {
        this.#updateHeader();
        this.#updateMarks();
    }

    /** Asks for the places to stop again, as the document has another script. */
    updateStops() {
        if (this.#shown?.isScript) this.#loadStops(this.#shown, this.#serial);
    }

    find() {
        if (!this.#file) return;
        this.findBar.hidden = false;
        this.findControls.focus();
    }

    dispose() {
        ++this.#serial;
        this.#controller?.abort();
        clearTimeout(this.#hoverTimer);
        this.textView.dispose();
    }

    async #show(file, { text: source, contentType }, serial) {
        const isScript = file.isScript && !file.scripts[0].isInlineSource;
        file.canLayOut = isScript && source.length > 0;
        let map = null;
        let shown = source;
        const isLaidOut = file.canLayOut && (file.isLaidOut ?? isMinified(source));
        if (isLaidOut) {
            this.#controller?.abort();
            this.#controller = new AbortController();
            try {
                const result = await prettyPrint(source, { signal: this.#controller.signal });
                map = result.map;
                shown = result.text;
            } catch (error) {
                if (serial !== this.#serial) return;
                reportError(error);
            }
            if (serial !== this.#serial) return;
        }
        this.#map = map;
        this.#stopLines = [];
        this.#stopPlaces = new Map();
        this.#stops = { lines: [], at: new Map() };
        this.#showMessage(null);
        this.#shown = file;
        this.textView.setText(shown, { tokenizer: tokenizerFor(contentType, file.url) });
        this.#updateHeader();
        if (file.isScript) this.#loadStops(file, serial);
    }

    async #setLaidOut(isLaidOut) {
        const file = this.#file;
        if (!file?.canLayOut) return;
        file.isLaidOut = isLaidOut;
        const [first] = this.textView.list.visibleRange;
        const place = this.#toSource(first, 0);
        const serial = ++this.#serial;
        this.#closeEditor();
        try {
            await this.#show(file, await file.content(this.#options.target()), serial);
        } catch (error) {
            if (serial === this.#serial) this.#fail(error);
            return;
        }
        if (serial !== this.#serial) return;
        this.#updateMarks();
        const shown = this.#mark
            ? this.#toView(this.#mark.line, this.#mark.column)
            : this.#toView(place.line, place.column);
        this.textView.scrollTo(shown.line, shown.column, { align: this.#mark ? "center" : "start" });
    }

    #fail(error) {
        if (isGone(error)) return this.clear();
        const file = this.#file;
        this.#showMessage(
            emptyState("This file could not be loaded", { label: "Try again", onClick: () => file && this.open(file) })
        );
        this.#shown = null;
    }

    #showMessage(message) {
        const isShown = message !== null || this.#file === null;
        const openFinder = { label: "Go to file", onClick: () => this.#options.onOpenFinder() };
        if (isShown)
            fill(
                this.message,
                message ?? (this.#hasFiles ? emptyState("Choose a file", openFinder) : emptyState("No files"))
            );
        this.message.hidden = !isShown;
        this.textView.element.hidden = isShown;
        if (isShown) this.#closeFindBar();
    }

    #updateHeader() {
        const file = this.#file;
        const [name, folder] = this.title.children;
        name.textContent = file?.name ?? "Go to file";
        folder.textContent = file ? [file.host, ...file.folders].filter(Boolean).join("/") : "";
        this.findButton.hidden = !file;
        this.layoutButton.hidden = !file?.canLayOut;
        this.ignoreButton.hidden = !file?.isScript || !file.url;
        setPressed(this.layoutButton, this.#map !== null);
        setPressed(this.ignoreButton, Boolean(file?.isIgnored));
    }

    // --- Places

    #toView(line, column) {
        if (!this.#map) return { line: line - 1, column: column ?? 0 };
        // A line is a place in itself only as the first one in it that the debugger can stop at.
        return this.#map.toPretty(line - 1, column ?? this.#stops.at.get(line)?.columns[0] ?? 0);
    }

    #toSource(line, column) {
        if (!this.#map) return { line: line + 1, column };
        const place = this.#map.toOriginal(line, column);
        return { line: place.line + 1, column: place.column };
    }

    async #loadStops(file, serial) {
        let stops;
        try {
            stops = await file.stops(this.#options.target());
        } catch (error) {
            if (!isGone(error)) reportError(error);
            return;
        }
        if (serial !== this.#serial) return;
        this.#stops = stops;
        this.#stopPlaces = new Map();
        for (const line of stops.lines) {
            const { columns, script } = stops.at.get(line);
            if (!this.#map) {
                this.#stopPlaces.set(line - 1, { line, column: null, script });
                continue;
            }
            for (const column of columns) {
                const place = this.#map.toPretty(line - 1, column);
                if (!this.#stopPlaces.has(place.line)) this.#stopPlaces.set(place.line, { line, column, script });
            }
        }
        this.#stopLines = [...this.#stopPlaces.keys()].sort((a, b) => a - b);
        this.#updateMarks();
    }

    // The place to stop at in a line of the view, or in the next one that has one.
    #stopNear(line) {
        const near = this.#stopLines[lowerBound(this.#stopLines, line)];
        return near === undefined ? null : { viewLine: near, ...this.#stopPlaces.get(near) };
    }

    // The place to stop at that a place in the text belongs to, or the first one after it in the line.
    #stopAt(line, column) {
        const source = this.#toSource(line, column);
        const stops = this.#stops.at.get(source.line);
        if (!stops) return null;
        const before = stops.columns.findLast(candidate => candidate <= source.column);
        return { line: source.line, column: before ?? stops.columns[0], script: stops.script };
    }

    // --- Marks

    #updateMarks() {
        if (!this.#shown) return;
        this.#breakpoints = new Map();
        this.#columnMarks = new Map();
        const addMark = ({ line, column }, name) => {
            const marks = this.#columnMarks.get(line) ?? [];
            const content = this.textView.lineText(line);
            marks.push([startOfWord(content, column), endOfWord(content, column), name]);
            this.#columnMarks.set(line, marks);
        };
        for (const breakpoint of this.#options.breakpoints.of(this.#shown)) {
            const place = this.#toView(breakpoint.line, breakpoint.column);
            const others = this.#breakpoints.get(place.line) ?? [];
            this.#breakpoints.set(place.line, [...others, breakpoint]);
            // In the gutter there is only the line.
            const first = this.#stopPlaces.get(place.line);
            const isFirst = first?.line === breakpoint.line && first.column === breakpoint.column;
            if (breakpoint.column !== null && !isFirst)
                addMark(place, breakpoint.isEnabled ? "breakpoint" : "breakpoint-off");
        }
        if (this.#mark?.type === "paused") {
            const { line, column } = this.#mark;
            const script = this.#file?.scripts.find(
                ({ isInlineSource, sourceStartLine }) => isInlineSource && sourceStartLine === line
            );
            // The columns of a script's first line count from its start, which is not that of the document's line.
            if (!script) addMark(this.#toView(line, column), "execution");
        }
        this.textView.updateDecorations();
        this.textView.updateMarks();
    }

    #decorateLine(line) {
        const classes = [];
        if (this.#mark && this.#toView(this.#mark.line, this.#mark.column).line === line) classes.push(this.#mark.type);
        if (this.#stopPlaces.has(line)) classes.push("has-code");
        const breakpoints = this.#breakpoints.get(line);
        if (breakpoints) {
            classes.push("has-breakpoint");
            const breakpoint = breakpoints.find(({ isEnabled }) => isEnabled) ?? breakpoints[0];
            if (!breakpoint.isEnabled) classes.push("off");
            if (breakpoint.logValue) classes.push("logs");
            else if (breakpoint.condition) classes.push("conditional");
        }
        return classes.join(" ");
    }

    #describeLine(line) {
        const breakpoints = this.#breakpoints.get(line);
        if (!breakpoints) return null;
        return breakpoints.some(({ isEnabled }) => isEnabled) ? "Breakpoint" : "Breakpoint, off";
    }

    // --- Breakpoints

    #textOf(line) {
        return this.textView.lineText(line).trim().slice(0, 200);
    }

    #toggleBreakpoint(line) {
        if (!this.#shown?.isScript) return;
        const existing = this.#breakpoints.get(line);
        if (existing) {
            for (const breakpoint of existing) this.#options.breakpoints.remove(breakpoint);
            return;
        }
        this.#addBreakpoint(this.#stopNear(line));
    }

    #addBreakpoint(place, options = {}) {
        if (!place) {
            this.#options.notify("There is no code to stop at");
            return;
        }
        if (this.#options.breakpoints.find(this.#file, place)) return;
        const line = this.#toView(place.line, place.column).line;
        this.#options.breakpoints.add(this.#file, place, { text: this.#textOf(line), ...options });
    }

    #gutterItems(line) {
        if (!this.#shown?.isScript) return [];
        const { breakpoints } = this.#options;
        const [breakpoint] = this.#breakpoints.get(line) ?? [];
        if (!breakpoint) {
            const place = this.#stopNear(line);
            if (!place) return [{ label: "No code to stop at", disabled: true }];
            return [
                { label: "Add breakpoint", action: () => this.#addBreakpoint(place) },
                { label: "Add condition…", action: () => this.#editOptions(place, "condition") },
                { label: "Add log…", action: () => this.#editOptions(place, "logValue") },
            ];
        }
        return this.breakpointItems(breakpoint, [
            ...this.#breakpoints
                .get(line)
                .slice(1)
                .map(other => () => breakpoints.remove(other)),
        ]);
    }

    /** What the menu of a breakpoint has, here and in the list. */
    breakpointItems(breakpoint, alsoRemove = []) {
        const { breakpoints } = this.#options;
        return [
            {
                label: breakpoint.condition ? "Edit condition…" : "Add condition…",
                action: () => this.editBreakpoint(breakpoint, "condition"),
            },
            {
                label: breakpoint.logValue ? "Edit log…" : "Add log…",
                action: () => this.editBreakpoint(breakpoint, "logValue"),
            },
            null,
            breakpoint.isEnabled
                ? { label: "Turn off", action: () => breakpoints.setEnabled(breakpoint, false) }
                : { label: "Turn on", action: () => breakpoints.setEnabled(breakpoint, true) },
            {
                label: "Remove",
                action: () => {
                    breakpoints.remove(breakpoint);
                    for (const remove of alsoRemove) remove();
                },
            },
        ];
    }

    #textItems({ line, column }) {
        const selected = this.textView.selectedText;
        const isExpression = selected && !selected.includes("\n");
        const place = this.#shown?.isScript ? this.#stopAt(line, column) : null;
        const hasBreakpoint = place && this.#options.breakpoints.find(this.#file, place);
        return [
            selected && { label: "Copy", shortcut: shortcutText("C"), action: () => this.#options.copy(selected) },
            isExpression &&
                this.#file?.isScript && { label: "Watch", action: () => this.#options.onWatch(selected.trim()) },
            null,
            place && !hasBreakpoint && { label: "Add breakpoint here", action: () => this.#addBreakpoint(place) },
            hasBreakpoint && {
                label: "Remove breakpoint",
                action: () => this.#options.breakpoints.remove(hasBreakpoint),
            },
        ].filter(item => item !== false && item !== "");
    }

    /** Edits when a breakpoint stops, or what it logs. The view must show its file. */
    editBreakpoint(breakpoint, member) {
        this.#editOptions(breakpoint, member, breakpoint);
    }

    // Puts a field below the line.
    async #editOptions(place, member, breakpoint = null) {
        this.#closeEditor();
        const { line } = this.#toView(place.line, place.column);
        this.textView.scrollTo(line, 0, { align: "nearest" });
        let row = null;
        for (let attempt = 0; attempt < 5 && !row; ++attempt) {
            await nextFrame();
            row = this.textView.list.rowElement(line);
        }
        if (!row) return;

        const input = element("input", {
            type: "text",
            class: "mono",
            "aria-label": member === "condition" ? "Stop when" : "Log",
            placeholder: member === "condition" ? "count > 10" : '"count", count',
            autocomplete: "off",
            spellcheck: "false",
            value: breakpoint?.[member] ?? "",
        });
        const editor = element(
            "div",
            { class: "sources-condition" },
            element("span", null, member === "condition" ? "Stop when" : "Log"),
            input
        );
        editor.style.top = `${parseFloat(row.style.top) + this.textView.list.rowHeight}px`;
        new Completions(input, { complete: this.#options.complete });
        const finish = isAccepted => {
            if (this.#editor?.element !== editor) return;
            this.#editor = null;
            editor.remove();
            if (!isAccepted) return;
            const value = input.value.trim();
            const { breakpoints } = this.#options;
            if (breakpoint) {
                if (breakpoint[member] !== value) breakpoints.setOptions(breakpoint, { [member]: value });
            } else if (value) {
                const existing = breakpoints.find(this.#file, place);
                if (existing) breakpoints.setOptions(existing, { [member]: value });
                else this.#addBreakpoint(place, { [member]: value });
            }
        };
        input.addEventListener("keydown", event => {
            event.stopPropagation();
            if (event.isComposing || (event.key !== "Enter" && event.key !== "Escape")) return;
            event.preventDefault();
            finish(event.key === "Enter");
            this.textView.focus();
        });
        input.addEventListener("blur", () => finish(true));
        this.#editor = { element: editor, cancel: () => finish(false) };
        row.parentElement.append(editor);
        input.focus({ preventScroll: true });
        input.select();
    }

    #closeEditor() {
        this.#editor?.cancel();
    }

    // --- Values under the pointer

    #onHover(place, event) {
        const expression = place && this.#options.isPaused() ? this.#expressionAt(place) : null;
        if (expression?.key === this.#hovered?.key) return;
        this.#endHover();
        if (!expression) return;
        this.#hovered = expression;
        const { clientX, clientY } = event;
        this.#hoverTimer = setTimeout(async () => {
            const value = await this.#options.valueOf(expression.names).catch(() => null);
            if (this.#hovered !== expression || !value) return;
            const caret = document.caretPositionFromPoint(clientX, clientY);
            if (!caret || !this.textView.element.contains(caret.offsetNode)) return;
            const anchor = { getBoundingClientRect: () => caret.getClientRect() };
            showTooltip(anchor, element("span", { class: "mono sources-value" }, valueElement(value.result)));
        }, HOVER_DELAY);
    }

    #endHover() {
        clearTimeout(this.#hoverTimer);
        if (this.#hovered) hideTooltip();
        this.#hovered = null;
    }

    // The names up to the one under the pointer, as in `a.b.c`.
    #expressionAt({ line, column, element: target }) {
        if (target.closest(".s, .d, .n")) return null;
        for (const match of this.textView.lineText(line).matchAll(IDENTIFIER_CHAIN)) {
            if (match.index > column) return null;
            if (match.index + match[0].length <= column) continue;
            // What follows a dot is a part of something else.
            if (/[.#]\s*$/.test(match.input.slice(0, match.index))) return null;
            const end = endOfWord(match[0], column - match.index);
            const names = match[0].slice(0, end).split(/\??\./).filter(Boolean);
            return { key: `${line}:${match.index}:${names.length}`, names };
        }
        return null;
    }

    // --- Find in the text

    #createFindBar() {
        this.findControls = new FindControls(this.textView);
        this.findBar = element(
            "div",
            { class: "subbar sources-find", role: "search", hidden: true },
            this.findControls.elements,
            element("span", { class: "space" }),
            toolButton({ label: "Close", icon: "close", onClick: () => this.#closeFindBar() })
        );
        // The field itself would take the first Escape to clear its text.
        this.findBar.addEventListener(
            "keydown",
            event => {
                if (event.isComposing || event.key !== "Escape") return;
                this.#closeFindBar();
                event.preventDefault();
                event.stopPropagation();
            },
            true
        );
    }

    #closeFindBar() {
        if (this.findBar.hidden) return;
        this.findBar.hidden = true;
        this.findControls.field.value = "";
        this.textView.focus();
    }
}

// Code that people wrote has few long lines.
function isMinified(source) {
    if (source.length < 1000 || source.length > MAXIMUM_LENGTH_TO_LAY_OUT) return false;
    const sample = source.slice(0, 50000);
    const lines = sample.split("\n").filter(line => !/^\s*(?:\/[/*]|\*|$)/.test(line));
    return lines.reduce((sum, line) => sum + line.length, 0) / Math.max(1, lines.length) > 200;
}

class Section {
    kind = "section";
    items = [];

    constructor(id, label) {
        this.id = id;
        this.label = label;
        this.name = id;
    }
}

const EXCEPTIONS = [
    { value: "none", label: "Do not pause on exceptions" },
    { value: "uncaught", label: "Pause on uncaught exceptions" },
    { value: "all", label: "Pause on all exceptions" },
];

/** The side with the buttons of the debugger, and the stack, scopes, watches and breakpoints. */
class DebuggerSide {
    #shell;
    #session;
    #debugger;
    #buttons;
    #options;
    #pause = null;
    #pauseSerial = 0;
    #opened = new Set(["scopes/Local", "scopes/Block"]);
    #isRestoring = false;
    #sections = {
        stack: new Section("stack", "Call stack"),
        scopes: new Section("scopes", "Scopes"),
        watches: new Section("watches", "Watch"),
        breakpoints: new Section("breakpoints", "Breakpoints"),
    };
    #watches = [];
    #stopListening;
    #watchSerial = 0;
    #watchActors = [];
    // The values of the watches, and what was opened in them.
    #watchProperties = new WeakSet();
    #closedSections = new Set();

    /** `breakpoints`, `files`, `view`, `onFrame(place, isFirst)`, `onResumed()` and `onBreakpoint(breakpoint)`. */
    constructor(shell, options) {
        this.#shell = shell;
        this.#session = shell.session;
        this.#debugger = shell.debugger;
        this.#options = options;

        this.#buttons = new DebuggerButtons(this.#debugger);
        this.exceptionButton = toolButton({
            label: "Exceptions",
            icon: "exception",
            pressed: false,
            onClick: () => this.#showExceptionMenu(),
        });
        this.exceptionButton.setAttribute("aria-haspopup", "menu");
        this.skipButton = toolButton({
            label: "Skip breakpoints",
            icon: "breakpoint-off",
            pressed: false,
            onClick: () => (this.#debugger.isSkipping = !this.#debugger.isSkipping),
        });
        this.details = element("div", { class: "sources-details", role: "status", hidden: true });
        this.tree = new Tree({
            label: "Debugger",
            className: "sources-debugger",
            rowHeight: 22,
            canExpand: item => item.kind === "section" || canExpandProperty(item),
            loadChildren: item => (item.kind === "section" ? item.items : this.#loadProperties(item)),
            onLoadError: (item, error) => !isGone(error) && shell.notify("This value is not available"),
            renderRow: (content, item) => this.#renderRow(content, item),
            onSelect: (item, event) => event?.type === "keydown" && this.#follow(item),
            onActivate: (item, event) => this.#onActivate(item, event),
            onToggle: (item, isExpanded) => this.#onToggle(item, isExpanded),
            onContextMenu: (event, item) => this.#onContextMenu(event, item),
            onKeyDown: (event, item) => this.#onKeyDown(event, item),
        });
        this.tree.element.addEventListener("click", event => {
            if (event.target.closest("button, input, .twisty")) return;
            const index = this.tree.list.indexOf(event.target);
            if (index >= 0) this.#follow(this.tree.itemAt(index));
        });
        this.element = element(
            "div",
            { class: "sources-side" },
            element(
                "div",
                { class: "subbar", role: "toolbar", "aria-label": "Debugger" },
                this.#buttons.elements,
                element("span", { class: "space" }),
                this.exceptionButton,
                this.skipButton
            ),
            this.details,
            this.tree.element
        );

        this.#showSections();
        this.updateBreakpoints();
        this.#evaluateWatches();
        this.#stopListening = this.#session.siteSettings.onSite(({ watches }) => {
            this.#watches = Array.isArray(watches) ? watches.filter(expression => typeof expression === "string") : [];
            this.#evaluateWatches();
        });
    }

    get isPaused() {
        return this.#pause !== null;
    }

    /** Takes a pause from the debugger. */
    onPaused({ why, frame }) {
        const serial = ++this.#pauseSerial;
        const wasPaused = this.#pause !== null;
        this.#pause = { frames: [{ kind: "frame", name: frame.displayName, frame }], selected: null, serial };
        this.#showDetails(why ?? {});
        if (!wasPaused) this.#showSections();
        this.#pause.framesLoaded = this.#loadFrames(serial);
        this.#selectFrame(this.#pause.frames[0]);
    }

    /** What is left of the pause is no longer there to ask about. */
    onResuming() {
        ++this.#pauseSerial;
    }

    onResumed() {
        ++this.#pauseSerial;
        this.#pause = null;
        this.details.hidden = true;
        this.#sections.stack.items = [];
        this.#sections.scopes.items = [];
        this.#showSections();
        this.#options.onResumed();
        this.#evaluateWatches();
    }

    /** Shows the place of the selected frame. */
    showPause() {
        if (this.#pause?.selected) this.#follow(this.#pause.selected);
    }

    /** Forgets what the page before had. */
    reset() {
        this.#watchActors = [];
    }

    updateButtons() {
        this.#buttons.update();
        setPressed(this.exceptionButton, this.#debugger.exceptions !== "none");
        setPressed(this.skipButton, this.#debugger.isSkipping);
    }

    updateBreakpoints() {
        const all = this.#shownBreakpoints;
        this.#setItems(
            this.#sections.breakpoints,
            all.length ? [...all] : [{ kind: "hint", label: "Click a line number" }]
        );
        this.tree.refresh();
    }

    evaluateWatches() {
        this.#evaluateWatches();
    }

    addWatch(expression) {
        if (!this.#watches.includes(expression)) {
            this.#watches.push(expression);
            this.#saveWatches();
        }
        this.#evaluateWatches();
    }

    /** The value of a name in the selected frame, and of names after it, without running getters. */
    async valueOf([name, ...members]) {
        const { target } = this.#session;
        const { hasException, result } = await this.#session.evaluate(name, { silent: true });
        if (hasException) return null;
        const values = [result];
        target.hold(gripActors(values));
        try {
            for (const member of members) {
                if (!isObjectGrip(values.at(-1))) return null;
                const { descriptor } = await target.requestActor(values.at(-1).actor, "property", { name: member });
                if (!descriptor || !("value" in descriptor)) return null;
                values.push(descriptor.value);
                target.hold(gripActors(descriptor.value));
            }
            return { result: values.at(-1) };
        } finally {
            // The short form is all that shows.
            for (const value of values) target.release(gripActors(value));
        }
    }

    dispose() {
        this.#stopListening();
        this.tree.dispose();
    }

    // --- Pauses

    // The server lets go of the objects of a pause by itself, but not of those of the watches.
    async #loadProperties(item) {
        const { target } = this.#session;
        const properties = await loadProperties(target, item);
        if (!this.#watchProperties.has(item)) return properties;
        const actors = actorsOfProperties(properties);
        target.hold(actors);
        this.#watchActors.push(...actors);
        for (const each of properties) this.#watchProperties.add(each);
        return properties;
    }

    async #loadFrames(serial) {
        const { frames } = this.#pause;
        // The first ones are asked for again with the rest, so that the whole stack is from one reply.
        const start = frames.length === 1 ? 0 : frames.length;
        let reply;
        try {
            reply = await this.#session.target.request("thread", "frames", { start, count: FRAMES_AT_ONCE });
        } catch {
            return;
        }
        if (serial !== this.#pauseSerial || !Array.isArray(reply.frames) || (start === 0 && !reply.frames.length))
            return;
        const added = reply.frames.map(frame => ({ kind: "frame", name: frame.displayName, frame }));
        const pause = this.#pause;
        pause.frames = start === 0 ? added : [...frames, ...added];
        if (start === 0) pause.selected = added[0];
        pause.hasMore = added.length === FRAMES_AT_ONCE;
        this.#showFrames();
    }

    #showFrames() {
        const { frames, hasMore } = this.#pause;
        this.#setItems(this.#sections.stack, hasMore ? [...frames, { kind: "more", label: "Show more" }] : frames);
        this.tree.refresh();
    }

    // The bar tells what the script paused on. An exception, or what is wrong with a condition, goes here.
    #showDetails({ type, message, exception }) {
        const details =
            type === "exception" && exception !== undefined
                ? valueElement(exception, { depth: 1 })
                : typeof message === "string" && message;
        fill(
            this.details,
            element("div", { class: "pause-reason" }, this.#debugger.reason),
            details && element("div", { class: "mono" }, details)
        );
        this.details.hidden = false;
    }

    #selectFrame(item) {
        const pause = this.#pause;
        if (!pause || pause.selected === item) return;
        const isNew = pause.selected === null;
        pause.selected = item;
        this.#session.frameActor = item.frame.actor;
        if (isNew) this.#showFrames();
        else this.tree.refresh();
        const { actor, line, column } = item.frame.where ?? {};
        this.#options.onFrame({ sourceId: actor, line, column });
        this.#loadScopes(item, pause);
        this.#evaluateWatches();
    }

    async #loadScopes({ frame }, pause) {
        let environment;
        try {
            environment = await this.#session.target.requestActor(frame.actor, "getEnvironment");
        } catch (error) {
            if (isGone(error)) return;
            environment = null;
        }
        // The rest of the stack goes above the scopes, and must not move them once they show.
        await pause.framesLoaded;
        if (pause !== this.#pause || pause.selected?.frame.actor !== frame.actor || pause.serial !== this.#pauseSerial)
            return;
        const scopes = scopesOf(environment, frame);
        await this.#setItems(
            this.#sections.scopes,
            scopes.length ? scopes : [{ kind: "hint", label: "Not available" }]
        );
    }

    // --- Exceptions and breakpoints

    // Those of other pages only show there.
    get #shownBreakpoints() {
        const { breakpoints, files } = this.#options;
        return breakpoints.all.filter(({ isRestored, url }) => !isRestored || files.find({ url }));
    }

    #showExceptionMenu() {
        const current = this.#debugger.exceptions;
        showMenu(
            EXCEPTIONS.map(({ value, label }) => ({
                label,
                checked: value === current,
                action: () => (this.#debugger.exceptions = value),
            })),
            { anchor: this.exceptionButton, alignEnd: true }
        );
    }

    // --- Watches

    #saveWatches() {
        const watches = [...this.#watches];
        this.#session.siteSettings.update("watches", () => watches);
    }

    async #evaluateWatches() {
        const serial = ++this.#watchSerial;
        // Until then, they are those of the site before.
        await this.#session.siteSettings.ready;
        if (serial !== this.#watchSerial) return;
        const { target, frameActor } = this.#session;
        const section = this.#sections.watches;
        if (this.#watches.length === 0) {
            target?.release(this.#watchActors);
            this.#watchActors = [];
            return this.#setItems(section, [{ kind: "hint", label: "Nothing to watch" }]);
        }
        if (!target) return;
        const items = await Promise.all(
            this.#watches.map(async expression => {
                const item = { kind: "watch", name: expression };
                try {
                    const reply = await this.#session.evaluate(expression, { silent: true, frameActor });
                    if (reply.hasException) item.error = errorText(reply);
                    else item.value = reply.result;
                } catch {
                    item.error = "Not available";
                }
                return item;
            })
        );
        const actors = gripActors(items.map(({ value }) => value));
        target.hold(actors);
        if (serial !== this.#watchSerial) return target.release(actors);
        target.release(this.#watchActors);
        this.#watchActors = actors;
        this.#watchProperties = new WeakSet(items);
        await this.#setItems(section, items);
    }

    async #editWatch(item) {
        const section = this.#sections.watches;
        await this.tree.expand(section);
        let edited = item;
        if (!edited) {
            // A new one gets a row to edit it in.
            edited = { kind: "watch", name: "", isNew: true };
            await this.#setItems(section, [...section.items.filter(({ kind }) => kind === "watch"), edited]);
        }
        this.tree.select(edited);
        let row = null;
        for (let attempt = 0; attempt < 5 && !row; ++attempt) {
            await nextFrame();
            row = this.tree.list.rowElement(this.tree.indexOf(edited));
        }
        if (!row) return this.#evaluateWatches();
        const editor = editInline(row.querySelector(".row-content"), {
            value: edited.name,
            label: "Expression",
            complete: (value, cursor) => this.#session.complete(value, cursor),
            cancel: () => this.#evaluateWatches(),
            commit: value => {
                const expression = value.trim();
                const index = this.#watches.indexOf(edited.name);
                if (edited.isNew) expression && this.#watches.push(expression);
                else if (index >= 0) this.#watches.splice(index, 1, ...(expression ? [expression] : []));
                this.#watches = [...new Set(this.#watches)];
                this.#saveWatches();
                this.#evaluateWatches();
            },
        });
        this.tree.list.attachEditor(this.tree.indexOf(edited), editor);
    }

    #removeWatch({ name }) {
        this.#watches = this.#watches.filter(expression => expression !== name);
        this.#saveWatches();
        this.#evaluateWatches();
    }

    // --- The tree

    #showSections() {
        const { stack, scopes, watches, breakpoints } = this.#sections;
        const sections = this.#pause ? [stack, scopes, watches, breakpoints] : [watches, breakpoints];
        this.#isRestoring = true;
        this.tree.setRoots(sections);
        this.#isRestoring = false;
        for (const section of sections) this.#restore(section);
    }

    // Sets what a section has. What was open in it before opens again, as its items have the same names.
    async #setItems(section, items) {
        section.items = items;
        if (!this.tree.has(section)) return;
        this.tree.setChildren(section, items);
        await this.#restore(section);
    }

    async #restore(section) {
        if (this.#closedSections.has(section.id)) return;
        this.#isRestoring = true;
        await this.tree.expand(section);
        this.#isRestoring = false;
        let count = 0;
        const open = async (item, path) => {
            if (!canExpandProperty(item) || !this.#opened.has(path) || ++count > MAXIMUM_OPENED_AGAIN) return;
            await this.tree.expand(item);
            for (const child of this.tree.childrenOf(item) ?? []) await open(child, `${path}/${child.name}`);
        };
        for (const item of section.items) if (item.name !== undefined) await open(item, `${section.id}/${item.name}`);
    }

    #onToggle(item, isExpanded) {
        if (this.#isRestoring) return;
        if (item.kind === "section") {
            if (isExpanded) this.#closedSections.delete(item.id);
            else this.#closedSections.add(item.id);
            return;
        }
        const names = [item.name];
        for (let parent = this.tree.parentOf(item); parent; parent = this.tree.parentOf(parent))
            names.unshift(parent.name);
        if (isExpanded) this.#opened.add(names.join("/"));
        else this.#opened.delete(names.join("/"));
    }

    #renderRow(content, item) {
        delete content.dataset.tooltip;
        switch (item.kind) {
            case "section":
                fill(
                    content,
                    element("span", { class: "label" }, item.label),
                    item.id === "watches" &&
                        toolButton({
                            label: "Add expression",
                            icon: "add",
                            className: "small",
                            onClick: () => this.#editWatch(null),
                        })
                );
                return "section";
            case "hint":
                fill(content, text("d", item.label));
                return "hint";
            case "more":
                fill(content, text("more", item.label));
                return "";
            case "frame":
                return this.#renderFrame(content, item);
            case "breakpoint":
                return this.#renderBreakpoint(content, item);
            case "watch":
                fill(
                    content,
                    element(
                        "span",
                        { class: "label" },
                        text("a", item.name),
                        !item.isNew && ": ",
                        !item.isNew && ("value" in item ? valueElement(item.value) : text("d", item.error))
                    ),
                    !item.isNew &&
                        toolButton({
                            label: "Remove",
                            icon: "close",
                            className: "small on-hover",
                            onClick: () => this.#removeWatch(item),
                        })
                );
                return "watch";
            case "scope":
                fill(content, text("d", item.name));
                return "property";
            default:
                renderProperty(content, item);
                return "property";
        }
    }

    #renderFrame(content, item) {
        const { where = {}, displayName } = item.frame;
        const file = this.#options.files.find({ sourceId: where.actor });
        fill(
            content,
            element("span", { class: `label ${displayName ? "" : "d"}` }, displayName || "(anonymous)"),
            file && placeElement(file.url, where.line)
        );
        if (file) content.dataset.tooltip = `${file.url}:${where.line}`;
        return `frame ${item === this.#pause?.selected ? "chosen" : ""} ${file?.isIgnored ? "ignored" : ""}`;
    }

    #renderBreakpoint(content, breakpoint) {
        const { url, line, column, condition, logValue, isEnabled } = breakpoint;
        fill(
            content,
            element("input", {
                type: "checkbox",
                "aria-label": "Use this breakpoint",
                tabindex: "-1",
                checked: isEnabled,
                onchange: event => this.#options.breakpoints.setEnabled(breakpoint, event.target.checked),
            }),
            element(
                "span",
                { class: "label" },
                logValue || condition ? text("a", logValue || condition) : breakpoint.text
            ),
            placeElement(url, column === null ? line : `${line}:${column + 1}`)
        );
        content.dataset.tooltip = `${url}:${line}`;
        return `breakpoint ${isEnabled ? "" : "off"} ${logValue ? "logs" : condition ? "conditional" : ""}`;
    }

    #follow(item) {
        if (item?.kind === "frame" && this.#pause?.frames.includes(item)) {
            if (item !== this.#pause.selected) return this.#selectFrame(item);
            const { actor, line, column } = item.frame.where ?? {};
            this.#options.onFrame({ sourceId: actor, line, column });
        } else if (item?.kind === "breakpoint") this.#options.onBreakpoint(item);
        else if (item?.kind === "more") this.#loadFrames(this.#pauseSerial);
    }

    #onActivate(item, event) {
        if (item.kind === "watch") this.#editWatch(item);
        else if (["frame", "breakpoint", "more", "hint"].includes(item.kind))
            event.type === "keydown" && this.#follow(item);
        else this.tree.toggle(item);
    }

    #onKeyDown(event, item) {
        if (event.altKey || event.ctrlKey || event.metaKey) return false;
        if (event.key === "Delete" || event.key === "Backspace") {
            if (item?.kind === "watch") this.#removeWatch(item);
            else if (item?.kind === "breakpoint") this.#options.breakpoints.remove(item);
            else return false;
            return true;
        }
        if (event.key === " " && item?.kind === "breakpoint") {
            this.#options.breakpoints.setEnabled(item, !item.isEnabled);
            return true;
        }
        return false;
    }

    #onContextMenu(event, item) {
        if (item?.kind === "breakpoint") {
            const { breakpoints, view, onBreakpoint } = this.#options;
            const items = view.breakpointItems(item).map(entry =>
                entry?.label.endsWith("…")
                    ? {
                          ...entry,
                          // The field is in the text, which must show the line first.
                          action: async () => (await onBreakpoint(item)) && entry.action(),
                      }
                    : entry
            );
            showContextMenu(event, [
                ...items,
                null,
                {
                    label: "Remove all",
                    action: () => this.#shownBreakpoints.forEach(shown => breakpoints.remove(shown)),
                },
            ]);
        } else if (item?.kind === "watch") {
            showContextMenu(event, [
                { label: "Edit", action: () => this.#editWatch(item) },
                { label: "Remove", action: () => this.#removeWatch(item) },
            ]);
        } else if (item?.kind === "section" && item.id === "watches") {
            showContextMenu(event, [{ label: "Add expression", action: () => this.#editWatch(null) }]);
        } else if (item?.kind === "frame") {
            const stack = this.#pause?.frames.map(({ frame }) => {
                const file = this.#options.files.find({ sourceId: frame.where?.actor });
                return `${frame.displayName || "(anonymous)"} ${file?.url ?? ""}:${frame.where?.line ?? ""}`;
            });
            if (stack)
                showContextMenu(event, [
                    { label: "Copy call stack", action: () => this.#shell.copy(stack.join("\n")) },
                ]);
        }
    }
}

// In a narrow list the name gets shorter, and the line stays.
const placeElement = (url, line) =>
    element("span", { class: "place" }, element("span", null, nameOfURL(url) || "Unnamed script"), `:${line}`);

/** What to say in place of a value, when there was an error. */
function errorText({ exceptionMessage, exception }) {
    const message = exceptionMessage || exception?.preview?.message;
    return typeof message === "string" && message ? message : "Not available";
}

/** The scopes of a frame, from the innermost one on, as items that `loadProperties` takes. */
function scopesOf(environment, frame) {
    const scopes = [];
    const names = new Set();
    let hasLocal = false;
    for (let current = environment; current; current = current.parent) {
        const variables = Object.entries(current.bindings?.variables ?? {}).map(([name, descriptor]) =>
            property(name, descriptor?.value)
        );
        let name = "Block";
        if (current.type === "function") {
            name = hasLocal ? `Closure ${current.function?.displayName || ""}`.trim() : "Local";
            hasLocal = true;
        } else if (current.type === "object") {
            name = current.parent ? "With" : "Global";
        } else if (current.parent?.type === "object" && !current.parent.parent) {
            name = "Script";
        }
        const receiver =
            scopes.length === 0 && frame.this !== undefined && frame.this?.type !== "undefined"
                ? [property("this", frame.this)]
                : [];
        // An object's own properties are its variables.
        if (current.type === "object" && isObjectGrip(current.object) && variables.length === 0) {
            scopes.push(Object.assign(property(name, current.object), { kind: "scope" }), ...receiver);
            continue;
        }
        variables.unshift(...receiver);
        if (variables.length === 0) continue;
        // What was open stays so by the name, so each has its own.
        let uniqueName = name;
        for (let number = 2; names.has(uniqueName); ++number) uniqueName = `${name} ${number}`;
        names.add(uniqueName);
        scopes.push({ kind: "group", name: uniqueName, children: variables });
    }
    return scopes;
}

class SourcesPanel {
    #shell;
    #session;
    #page = null;
    // What to show as soon as its file is there.
    #wanted = null;
    #isShown = false;
    #stops = [];

    constructor(shell) {
        this.#shell = shell;
        this.#session = shell.session;
        this.breakpoints = shell.debugger.breakpoints;
        this.view = new SourceView({
            breakpoints: this.breakpoints,
            target: () => this.#session.target,
            isPaused: () => this.side.isPaused,
            onOpenFinder: () => this.finder.open(),
            onToggleIgnored: file => this.#toggleIgnored(file),
            valueOf: names => this.side.valueOf(names),
            complete: (value, cursor) => this.#session.complete(value, cursor),
            onWatch: expression => this.side.addWatch(expression),
            notify: message => shell.notify(message),
            copy: content => shell.copy(content),
        });
        this.files = new SourceFiles(this.#session, {
            onChange: () => this.#onFilesChanged(),
            onEdit: file => this.#onEdit(file),
        });
        this.fileTree = new FileTree({
            onOpen: file => this.#open(file),
            onContextMenu: (event, file) => showContextMenu(event, this.#fileItems(file)),
        });
        this.finder = new FileFinder({
            files: () => this.#shownFiles,
            onChoose: (file, line, column) => {
                if (!file) this.view.goTo(line - 1, column);
                else this.#open(file, line === null ? {} : { line, column });
                if (file) this.fileTree.select(file);
            },
        });
        this.side = new DebuggerSide(shell, {
            breakpoints: this.breakpoints,
            files: this.files,
            view: this.view,
            onFrame: place => this.#showFrame(place),
            onResumed: () => this.view.clearPause(),
            onBreakpoint: async breakpoint => {
                const file = this.files.find(breakpoint);
                if (!file) {
                    shell.notify("This file is not in the page");
                    return false;
                }
                this.fileTree.select(file);
                await this.view.open(file, { line: breakpoint.line, column: breakpoint.column });
                return this.view.file === file;
            },
        });
        this.split = new SplitView({
            id: "sources",
            settings: shell.settings,
            className: "sources",
            panes: [
                { element: this.fileTree.tree.element, label: "files", size: 210, hideWhenStacked: true },
                {
                    element: element("div", { class: "sources-middle" }, this.view.element, this.finder.element),
                    flexible: true,
                    minimum: 200,
                },
                { element: this.side.element, label: "debugger", size: 270, minimum: 130 },
            ],
        });
        this.element = this.split.element;
        this.element.addEventListener("keydown", event => this.#onKeyDown(event));
        this.#updateButtons();

        this.#stops.push(
            this.#session.onTarget((target, previous) => this.#onTarget(target, previous)),
            shell.debugger.listen({
                paused: pause => this.side.onPaused(pause),
                resuming: () => this.side.onResuming(),
                resumed: () => this.side.onResumed(),
                changed: () => this.#updateButtons(),
                breakpointsChanged: () => this.#onBreakpointsChanged(),
            }),
            this.#session.onResource(
                "document-event",
                {
                    available: events =>
                        events.some(({ name }) => name === "dom-complete") && this.side.evaluateWatches(),
                },
                { watch: false }
            )
        );
    }

    #updateButtons() {
        this.side.updateButtons();
        this.element.classList.toggle("skipping", this.#shell.debugger.isSkipping);
    }

    show() {
        this.#isShown = true;
        if (this.#isStale) this.#onEdit(this.view.file);
        // This key works wherever the focus is.
        addEventListener("keydown", this.#onWindowKeyDown);
    }

    hide() {
        this.#isShown = false;
        removeEventListener("keydown", this.#onWindowKeyDown);
        this.finder.close({ restoreFocus: false });
    }

    /** Shows a place in a file, or with `isPause` the one where the script is. */
    reveal({ isPause = false, url = null, sourceId = null, line = 1, column = 0 }) {
        if (isPause) return this.side.showPause();
        this.#wanted = { url, sourceId, line, column };
        this.#showWanted();
    }

    find() {
        this.view.find();
    }

    dispose() {
        if (this.#isShown) this.hide();
        for (const stop of this.#stops) stop();
        this.files.dispose();
        this.view.dispose();
        this.finder.dispose();
        this.side.dispose();
        this.fileTree.tree.dispose();
        this.split.dispose();
    }

    get #shownFiles() {
        return this.files.all.filter(file => !file.isHidden);
    }

    #onTarget(target, previous) {
        this.side.reset();
        const page = target.url.split("#")[0];
        // After a reload the text stays until the page has it again.
        if (previous && page !== this.#page) this.view.clear();
        this.#page = page;
        this.side.evaluateWatches();
    }

    #onFilesChanged() {
        const files = this.#shownFiles;
        const host = URL.parse(this.#session.target?.url ?? "")?.host ?? "";
        this.fileTree.setFiles(files, host);
        const shown = this.view.file;
        const file = shown && this.files.find({ url: shown.key });
        if (file && file !== shown) {
            file.isLaidOut = shown.isLaidOut;
            this.view.open(file, { keepPlace: true });
        } else if (file) {
            // Another script took the place of the one with the same address.
            if (!file.hasContent) this.#onEdit(file);
            this.view.updateStops();
        }
        this.#showWanted();
        this.#forgetTexts();
        this.view.hasFiles = files.length > 0;
        this.side.updateBreakpoints();
    }

    // A style sheet was edited in Elements. Each letter typed there is an edit, so a hidden panel waits.
    #isStale = false;
    #onEdit(file) {
        if (file !== this.view.file) return;
        this.#isStale = !this.#isShown;
        if (this.#isShown) this.view.reload();
    }

    // The server has the texts, so only those of a few files are kept here.
    #recent = [];
    #forgetTexts() {
        const { file } = this.view;
        if (!file) return;
        this.#recent = [file, ...this.#recent.filter(other => other !== file)];
        for (const old of this.#recent.splice(MAXIMUM_KEPT_TEXTS)) old.forgetContent();
    }

    #open(file, options) {
        this.#forgetTexts();
        this.view.open(file, options);
    }

    #showWanted() {
        const wanted = this.#wanted;
        if (!wanted) return;
        const file = this.files.find(wanted);
        if (!file) {
            // The page may still be about to name its files.
            if (this.files.all.length) {
                this.#wanted = null;
                this.#shell.notify("This file is not in the page");
            }
            return;
        }
        this.#wanted = null;
        this.fileTree.select(file);
        this.#open(file, { line: wanted.line, column: wanted.column, mark: wanted.mark ?? "current" });
    }

    async #showFrame({ sourceId, line, column }) {
        if (!sourceId) return;
        if (!this.files.find({ sourceId })) {
            // The script can pause before the server tells of its source.
            try {
                const { sources } = await this.#session.target.request("thread", "sources");
                this.files.add(sources ?? []);
            } catch {
                return;
            }
        }
        this.#wanted = { sourceId, line, column, mark: "paused" };
        this.#showWanted();
    }

    #onBreakpointsChanged() {
        this.view.update();
        this.side.updateBreakpoints();
    }

    async #toggleIgnored(file) {
        const isIgnored = !file.isIgnored;
        try {
            await this.#session.request("blackboxing", isIgnored ? "blackbox" : "unblackbox", {
                url: file.url,
                range: [],
            });
        } catch (error) {
            if (!isGone(error)) this.#shell.notify("This could not be changed");
            return;
        }
        for (const script of file.scripts) script.isBlackBoxed = isIgnored;
        this.view.update();
        this.fileTree.refresh();
        this.side.tree.refresh();
    }

    #fileItems(file) {
        const canOpen = /^https?:/.test(file.url);
        return [
            file.url && { label: "Copy address", action: () => this.#shell.copy(file.url) },
            canOpen && { label: "Open in new tab", action: () => this.#shell.openURL(file.url) },
            null,
            file.isScript &&
                file.url && {
                    label: "Ignore when stepping",
                    checked: file.isIgnored,
                    action: () => this.#toggleIgnored(file),
                },
        ].filter(item => item !== false && item !== "");
    }

    #onKeyDown(event) {
        if (event.defaultPrevented) return;
        if (hasCommandKey(event) && event.key.toLowerCase() === "g") this.view.textView.findNext();
        else if (hasCommandKey(event, { shift: true }) && event.key.toLowerCase() === "g")
            this.view.textView.findNext(-1);
        else return;
        event.preventDefault();
    }

    #onWindowKeyDown = event => {
        if (event.defaultPrevented) return;
        if (!hasCommandKey(event) || event.key.toLowerCase() !== "p") return;
        this.finder.open();
        event.preventDefault();
    };
}

export async function create(shell) {
    await loadStyleSheet(new URL("./panel-sources.css", import.meta.url));
    return new SourcesPanel(shell);
}
