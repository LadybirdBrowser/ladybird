/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

import { FilterField, FrameTask, element, hasCommandKey, text, toolButton } from "./dom.js";
import { VirtualList } from "./virtual-list.js";

// A minified file can have all of its text in one line. Only the part of a long line around the view gets elements.
const LONG_LINE_LENGTH = 1000;
const LONG_LINE_MARGIN = 200;
const LINES_TOKENIZED_PER_FRAME = 3000;
const LINES_SEARCHED_PER_FRAME = 20000;
const MAXIMUM_MATCHES = 10000;

/** The highlights that every text view adds its ranges to, which the style sheet colors by name. */
const highlights = new Map();

/** The highlight that the style sheet colors by a name: "match", "current-match" or "text-selection". */
export function highlightNamed(name) {
    let highlight = highlights.get(name);
    if (!highlight) {
        highlight = new Highlight();
        highlight.priority = ["match", "current-match", "text-selection"].indexOf(name);
        highlights.set(name, highlight);
        CSS.highlights.set(name, highlight);
    }
    return highlight;
}

/**
 * Read-only text in numbered lines, of any length. Lines and columns count from zero.
 *
 * Options:
 * - `label`
 * - `tokenizer`: `{ initialState, tokenize(line, state) }`, where `tokenize` gives `{ tokens, state }`. Tokens are
 *   `[start, end, class]` in order, and the state goes to the next line.
 * - `onGutterClick(line, event)`, `onGutterContextMenu(event, line)`, `onContextMenu(event, { line, column })`
 * - `onHover({ line, column, element }, event)` with null when the pointer leaves the text
 * - `describeLine(line)`: what a screen reader says of a line besides its text, or null
 * - `decorateLine(line)`: further classes for a line, as "current" or "breakpoint", or null
 * - `marksOf(line)`: parts of a line to mark as `[start, end, name]`, with names of highlights in the style sheet, or
 *   null. `updateMarks()` asks for them again.
 */
export class TextView {
    #options;
    #lines = [""];
    #tokenizer = null;
    #tokens = [];
    #states = [];
    #longestLine = 0;
    #characterWidth = 0;
    #firstColumn = 0;
    #drawn = new Map();
    #ranges = [];
    #selection = null;
    #search = { query: "", matches: [], byLine: new Map(), current: -1, next: 0, callback: null };
    #tokenizeTask = new FrameTask(() => this.#tokenizeMore());
    #searchTask = new FrameTask(() => this.#searchMore());
    #decorateTask = new FrameTask(() => this.#decorate());
    #wantedLine = 0;

    constructor(options) {
        this.#options = options;
        this.list = new VirtualList({
            label: options.label,
            role: this.#hasCursor ? "listbox" : "textbox",
            selection: false,
            className: "text-view mono",
            rowHeight: options.rowHeight ?? 18,
            renderRow: (row, index) => this.#renderLine(row, index),
            onRender: (first, end) => this.#onRender(first, end),
            onKeyDown: event => this.#onKeyDown(event),
            onContextMenu:
                options.onContextMenu || options.onGutterContextMenu
                    ? (event, index) => this.#onContextMenu(event, index)
                    : null,
        });
        this.element = this.list.element;
        if (!this.#hasCursor) {
            this.element.setAttribute("aria-readonly", "true");
            this.element.setAttribute("aria-multiline", "true");
        }
        this.element.addEventListener("pointerdown", event => this.#onPointerDown(event));
        this.element.addEventListener("dblclick", event => this.#selectWord(event));
        this.element.addEventListener("copy", event => this.#onCopy(event));
        this.element.addEventListener("scroll", () => this.#onHorizontalScroll(), { passive: true });
        if (options.onHover) {
            this.element.addEventListener("pointermove", event =>
                options.onHover(event.buttons ? null : this.#textAt(event), event)
            );
            this.element.addEventListener("pointerleave", event => options.onHover(null, event));
        }
    }

    // Where the gutter does something, the arrow keys go from line to line, so that a key can do the same.
    get #hasCursor() {
        return Boolean(this.#options.onGutterClick);
    }

    get lineCount() {
        return this.#lines.length;
    }

    lineText(line) {
        return this.#lines[line] ?? "";
    }

    /** Shows a text from its start, in which `tokenizer` marks the parts to color. */
    setText(content, { tokenizer = this.#options.tokenizer ?? null } = {}) {
        this.#lines = content.split(/\r\n|\r|\n/);
        this.#tokenizer = tokenizer;
        this.#tokens = [];
        this.#states = tokenizer ? [tokenizer.initialState] : [];
        this.#selection = null;
        this.#wantedLine = 0;
        this.#firstColumn = 0;
        this.list.select(-1, { silent: true });
        this.#longestLine = this.#lines.reduce((longest, line) => Math.max(longest, line.length), 0);
        this.element.style.setProperty("--gutter", `${Math.max(3, String(this.#lines.length).length) + 3}ch`);
        // Only a part of a long line is there to give the view its width.
        this.element.style.setProperty(
            "--longest-line",
            this.#longestLine > LONG_LINE_LENGTH ? `${this.#longestLine + 4}ch` : "0ch"
        );
        this.list.setCount(this.#lines.length);
        this.list.scrollToIndex(0);
        this.element.scrollLeft = 0;
        this.#startSearch();
    }

    /** Asks for the classes of all lines again. */
    updateDecorations() {
        this.list.refresh();
    }

    /** Asks for the marks of the lines in view again. */
    updateMarks() {
        this.#decorateTask.schedule();
    }

    /** Brings a place into view: in the middle, or as `scrollToIndex` of the list aligns it. */
    scrollTo(line, column = 0, { align = "center" } = {}) {
        const index = Math.max(0, Math.min(line, this.#lines.length - 1));
        const [first, end] = this.list.visibleRange;
        // A line that is in view already stays where the eye has it.
        if (align !== "center" || index <= first || index >= end - 2) this.list.scrollToIndex(index, align);
        const view = this.element;
        const x = column * (this.#characterWidth || 7);
        if (x < view.scrollLeft || x > view.scrollLeft + view.clientWidth - 120) view.scrollLeft = Math.max(0, x - 120);
    }

    /** Selects text from one position to another, and shows where it starts. */
    setSelection(start, end, { reveal = true } = {}) {
        this.#selection = { anchor: start, focus: end };
        if (reveal) this.scrollTo(start.line, start.column);
        this.#decorateTask.schedule();
    }

    get selectedText() {
        const range = this.#orderedSelection();
        if (!range) return "";
        const [start, end] = range;
        if (start.line === end.line) return this.#lines[start.line].slice(start.column, end.column);
        return [
            this.#lines[start.line].slice(start.column),
            ...this.#lines.slice(start.line + 1, end.line),
            this.#lines[end.line].slice(0, end.column),
        ].join("\n");
    }

    /**
     * Finds text, and marks what it finds. `onProgress({ count, current, done })` runs as the search goes on, which
     * takes several frames in a long text. Without a capital letter in the query, case does not matter.
     */
    search(query, onProgress = null) {
        this.#search = { query, matches: [], byLine: new Map(), current: -1, next: 0, callback: onProgress };
        this.#startSearch();
    }

    /** Goes to the next match, or the previous one for -1. */
    findNext(step = 1) {
        const search = this.#search;
        const count = search.matches.length;
        if (count === 0) {
            // The search is still on its way to the first match.
            search.goesToFirst = search.next < this.#lines.length;
            return;
        }
        if (search.current < 0) {
            // Start from what is in view.
            const [first] = this.list.visibleRange;
            const next = search.matches.findIndex(({ line }) => line >= first);
            search.current = next < 0 ? 0 : next;
        } else {
            search.current = (search.current + step + count) % count;
        }
        const { line, start } = search.matches[search.current];
        this.scrollTo(line, start);
        this.#decorateTask.schedule();
        this.#reportSearch();
    }

    focus() {
        this.list.focus();
    }

    dispose() {
        this.#tokenizeTask.cancel();
        this.#searchTask.cancel();
        this.#decorateTask.cancel();
        this.#clearRanges();
        this.list.dispose();
    }

    #renderLine(row, index) {
        const content = this.#lines[index];
        let [gutter, code] = row.children;
        if (!gutter) {
            gutter = element("span", { class: "gutter" });
            code = element("code");
            row.append(gutter, code);
        }
        gutter.textContent = String(index + 1);

        let start = 0;
        let end = content.length;
        if (content.length > LONG_LINE_LENGTH) {
            start = Math.max(0, this.#firstColumn - LONG_LINE_MARGIN);
            end = Math.min(content.length, this.#firstColumn + LONG_LINE_LENGTH);
        }
        code.style.marginLeft = start > 0 ? `${start}ch` : "";
        this.#drawn.set(row, { line: index, start, end, code });

        const tokens = this.#tokens[index];
        if (!tokens?.length) {
            code.textContent = content.slice(start, end);
        } else {
            code.textContent = "";
            let position = start;
            for (const [tokenStart, tokenEnd, className] of tokens) {
                if (tokenEnd <= position) continue;
                if (tokenStart >= end) break;
                if (tokenStart > position) code.append(content.slice(position, tokenStart));
                code.append(text(className, content.slice(Math.max(tokenStart, position), Math.min(tokenEnd, end))));
                position = Math.min(tokenEnd, end);
            }
            if (position < end) code.append(content.slice(position, end));
        }
        const description = this.#options.describeLine?.(index);
        if (description) row.setAttribute("aria-description", description);
        else row.removeAttribute("aria-description");
        return this.#options.decorateLine?.(index);
    }

    #onRender(first, end) {
        if (this.#characterWidth === 0) this.#measureCharacter();
        this.#wantedLine = end;
        if (this.#tokenizer && this.#tokens.length < end) this.#tokenizeTask.schedule();
        this.#decorate();
    }

    #measureCharacter() {
        this.#characterWidth = characterWidthIn(this.element);
    }

    // The color of a line can depend on every line before it, as in a comment. Text shows plain until its turn.
    #tokenizeMore() {
        const end = Math.min(this.#lines.length, this.#wantedLine, this.#tokens.length + LINES_TOKENIZED_PER_FRAME);
        for (let line = this.#tokens.length; line < end; ++line) {
            const { tokens, state } = this.#tokenizer.tokenize(this.#lines[line], this.#states[line]);
            this.#tokens.push(tokens);
            this.#states.push(state);
        }
        if (this.#tokens.length < Math.min(this.#wantedLine, this.#lines.length)) this.#tokenizeTask.schedule();
        else this.list.refresh();
    }

    #startSearch() {
        const search = this.#search;
        Object.assign(search, { matches: [], byLine: new Map(), current: -1, next: 0, goesToFirst: false });
        this.#searchTask.cancel();
        this.#decorateTask.schedule();
        if (search.query) this.#searchTask.schedule();
        else this.#reportSearch();
    }

    #searchMore() {
        const search = this.#search;
        const isCaseSensitive = search.query !== search.query.toLowerCase();
        const end = Math.min(this.#lines.length, search.next + LINES_SEARCHED_PER_FRAME);
        for (; search.next < end && search.matches.length < MAXIMUM_MATCHES; ++search.next) {
            const line = isCaseSensitive ? this.#lines[search.next] : this.#lines[search.next].toLowerCase();
            for (
                let start = line.indexOf(search.query);
                start >= 0;
                start = line.indexOf(search.query, start + search.query.length)
            ) {
                const match = { line: search.next, start, end: start + search.query.length };
                if (!search.byLine.has(match.line)) search.byLine.set(match.line, []);
                search.byLine.get(match.line).push(match);
                search.matches.push(match);
                if (search.matches.length >= MAXIMUM_MATCHES) break;
            }
        }
        if (search.matches.length >= MAXIMUM_MATCHES) search.next = this.#lines.length;
        if (search.next < this.#lines.length) this.#searchTask.schedule();
        if (search.goesToFirst && search.matches.length) {
            search.goesToFirst = false;
            return this.findNext();
        }
        this.#decorateTask.schedule();
        this.#reportSearch();
    }

    #reportSearch() {
        const { callback, matches, current, next, query } = this.#search;
        callback?.({ count: matches.length, current, done: !query || next >= this.#lines.length });
    }

    #clearRanges() {
        for (const [highlight, range] of this.#ranges) highlight.delete(range);
        this.#ranges = [];
    }

    // Marks matches and the selection in the lines that have elements, without changing those.
    #decorate() {
        this.#decorateTask.cancel();
        this.#clearRanges();
        const selection = this.#orderedSelection();
        const currentMatch = this.#search.matches[this.#search.current];
        const { marksOf } = this.#options;
        if (!selection && !marksOf && this.#search.matches.length === 0) return;
        for (const [row, drawn] of this.#drawn) {
            if (row.hidden) continue;
            const { line } = drawn;
            for (const [start, end, name] of marksOf?.(line) ?? []) this.#addRange(name, drawn, start, end);
            for (const match of this.#search.byLine.get(line) ?? []) {
                this.#addRange(match === currentMatch ? "current-match" : "match", drawn, match.start, match.end);
            }
            if (!selection || line < selection[0].line || line > selection[1].line) continue;
            const start = line === selection[0].line ? selection[0].column : 0;
            const end = line === selection[1].line ? selection[1].column : this.#lines[line].length;
            this.#addRange("text-selection", drawn, start, end);
        }
    }

    #addRange(name, { code, start: drawnStart, end: drawnEnd }, start, end) {
        const from = Math.max(start, drawnStart) - drawnStart;
        const to = Math.min(end, drawnEnd) - drawnStart;
        if (from >= to) return;
        const [startNode, startOffset] = positionInText(code, from);
        const [endNode, endOffset] = positionInText(code, to);
        if (!startNode || !endNode) return;
        const range = new StaticRange({ startContainer: startNode, startOffset, endContainer: endNode, endOffset });
        const highlight = highlightNamed(name);
        highlight.add(range);
        this.#ranges.push([highlight, range]);
    }

    #orderedSelection() {
        if (!this.#selection) return null;
        const { anchor, focus } = this.#selection;
        if (anchor.line === focus.line && anchor.column === focus.column) return null;
        const isForward = anchor.line < focus.line || (anchor.line === focus.line && anchor.column < focus.column);
        return isForward ? [anchor, focus] : [focus, anchor];
    }

    #positionAt({ clientX, clientY }) {
        const line = Math.max(0, Math.min(this.list.indexAt(clientY), this.#lines.length - 1));
        const length = this.#lines[line].length;
        const row = this.list.rowElement(line);
        const drawn = row && this.#drawn.get(row);
        if (!drawn) return { line, column: 0 };
        const caret = document.caretPositionFromPoint(clientX, clientY);
        if (caret && drawn.code.contains(caret.offsetNode)) {
            return {
                line,
                column: Math.min(length, drawn.start + offsetInText(drawn.code, caret.offsetNode, caret.offset)),
            };
        }
        return { line, column: clientX > drawn.code.getBoundingClientRect().left ? length : 0 };
    }

    #textAt(event) {
        if (!(event.target instanceof Element) || !event.target.closest("code")) return null;
        return { ...this.#positionAt(event), element: event.target };
    }

    #onPointerDown(event) {
        if (event.button !== 0) return;
        if (event.target.closest?.(".gutter")) {
            this.#options.onGutterClick?.(this.list.indexOf(event.target), event);
            return;
        }
        // A press on a scroll bar is not on the content.
        if (!event.target.closest?.(".row")) return;
        const position = this.#positionAt(event);
        this.list.select(-1);
        this.#selection = {
            anchor: event.shiftKey && this.#selection ? this.#selection.anchor : position,
            focus: position,
        };
        this.#decorateTask.schedule();

        const controller = new AbortController();
        const options = { signal: controller.signal };
        let last = event;
        const scrollTask = new FrameTask(() => {
            const { top, bottom } = this.element.getBoundingClientRect();
            const beyond = last.clientY < top ? last.clientY - top : last.clientY > bottom ? last.clientY - bottom : 0;
            if (beyond !== 0) this.element.scrollTop += Math.sign(beyond) * Math.min(60, Math.abs(beyond));
            if (this.#selection) this.#selection.focus = this.#positionAt(last);
            this.#decorate();
            if (beyond !== 0 && !controller.signal.aborted) scrollTask.schedule();
        });
        const onMove = moveEvent => {
            last = moveEvent;
            // The button may come up outside of the view.
            if (last.buttons === 0) return controller.abort();
            if (!this.element.hasPointerCapture(event.pointerId)) {
                // A click that shakes a little selects nothing, and a captured pointer would hide what a double click is on.
                if (Math.hypot(last.clientX - event.clientX, last.clientY - event.clientY) < 3) return;
                this.element.setPointerCapture(event.pointerId);
            }
            scrollTask.schedule();
        };
        this.element.addEventListener("pointermove", onMove, options);
        for (const type of ["pointerup", "pointercancel", "lostpointercapture"]) {
            this.element.addEventListener(type, () => controller.abort(), options);
        }
    }

    #selectWord(event) {
        if (!event.target.closest?.("code")) return;
        const { line, column } = this.#positionAt(event);
        const content = this.#lines[line];
        const isWord = character => /[\p{ID_Continue}$]/u.test(character ?? "");
        let start = column;
        let end = column;
        while (start > 0 && isWord(content[start - 1])) --start;
        while (end < content.length && isWord(content[end])) ++end;
        this.setSelection({ line, column: start }, { line, column: end }, { reveal: false });
    }

    #onCopy(event) {
        const selected = this.selectedText;
        if (!selected || event.target.closest?.("input, textarea")) return;
        event.preventDefault();
        event.clipboardData.setData("text/plain", selected);
    }

    #onContextMenu(event, line) {
        if (line < 0) return;
        if (event.target === this.element || event.target.closest(".gutter"))
            this.#options.onGutterContextMenu?.(event, line);
        else this.#options.onContextMenu?.(event, this.#positionAt(event));
    }

    // The keys scroll, as in any text that only is for reading.
    #onKeyDown(event) {
        if (hasCommandKey(event) && event.key.toLowerCase() === "a") {
            const last = this.#lines.length - 1;
            this.setSelection(
                { line: 0, column: 0 },
                { line: last, column: this.#lines[last].length },
                { reveal: false }
            );
            return true;
        }
        if (event.altKey || event.ctrlKey || event.metaKey) return false;
        if (this.#hasCursor && this.#onCursorKey(event)) return true;
        const view = this.element;
        const row = this.list.rowHeight;
        const page = Math.max(row, view.clientHeight - row);
        if (event.key === "ArrowDown") view.scrollTop += row;
        else if (event.key === "ArrowUp") view.scrollTop -= row;
        else if (event.key === "PageDown") view.scrollTop += page;
        else if (event.key === "PageUp") view.scrollTop -= page;
        else if (event.key === "ArrowRight") view.scrollLeft += this.#characterWidth * 4;
        else if (event.key === "ArrowLeft") view.scrollLeft -= this.#characterWidth * 4;
        else if (event.key === "Home") this.list.scrollToIndex(0, "start");
        else if (event.key === "End") this.list.scrollToEnd();
        else return false;
        return true;
    }

    #onCursorKey(event) {
        const cursor = this.list.selectedIndex;
        if (event.key === "Enter" || event.key === " ") {
            if (cursor >= 0) this.#options.onGutterClick(cursor, event);
            return cursor >= 0;
        }
        const last = this.#lines.length - 1;
        const [first, end] = this.list.visibleRange;
        const page = Math.max(1, end - first - 2);
        // It starts where the user clicked, or at the first line in view.
        const start = cursor >= 0 ? cursor : (this.#selection?.focus.line ?? first - 1);
        const line = {
            ArrowDown: start + 1,
            ArrowUp: start - 1,
            PageDown: start + page,
            PageUp: start - page,
            Home: 0,
            End: last,
        }[event.key];
        if (line === undefined) return false;
        this.list.select(Math.max(0, Math.min(line, last)));
        return true;
    }

    #onHorizontalScroll() {
        if (this.#longestLine <= LONG_LINE_LENGTH) return;
        const column = Math.floor(this.element.scrollLeft / this.#characterWidth);
        if (Math.abs(column - this.#firstColumn) < LONG_LINE_MARGIN / 2) return;
        this.#firstColumn = column;
        this.list.refresh();
    }
}

/** The field that finds text in a view, and the buttons that go through what it found. */
export class FindControls {
    #view;
    #buttons;

    constructor(view) {
        this.#view = view;
        this.field = new FilterField({
            label: "Find",
            onChange: query => {
                view.search(query.trim() ? query : "", progress => this.#showProgress(progress));
                if (query.trim()) view.findNext();
            },
        });
        this.field.input.addEventListener("keydown", event => {
            if (event.key !== "Enter" || event.isComposing) return;
            event.preventDefault();
            view.findNext(event.shiftKey ? -1 : 1);
        });
        const button = (label, className, step) =>
            toolButton({ label, icon: "chevron", className, onClick: () => view.findNext(step) });
        this.#buttons = [button("Previous", "up", -1), button("Next", "down", 1)];
        this.elements = [this.field.element, ...this.#buttons];
        this.#showProgress({ count: 0, current: -1, done: false });
    }

    /** Finds the selected text, or what the user types. */
    focus() {
        const selected = this.#view.selectedText;
        if (selected && !selected.includes("\n")) this.field.value = selected;
        this.field.focus();
    }

    #showProgress({ count, current, done }) {
        const { status } = this.field;
        if (!this.field.value.trim()) status.textContent = "";
        else if (count === 0) status.textContent = done ? "No matches" : "";
        else status.textContent = `${current + 1} of ${count.toLocaleString()}`;
        for (const button of this.#buttons) button.disabled = count === 0;
    }
}

/** The width of a character in an element with a font of one width, in pixels. */
export function characterWidthIn(host) {
    const probe = element("span", { class: "text-probe" }, "0".repeat(100));
    host.append(probe);
    const width = probe.getBoundingClientRect().width / 100;
    probe.remove();
    return width || 7;
}

/** The text node and the offset in it at an offset in the text of an element. */
export function positionInText(root, offset) {
    const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
    let last = null;
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
        if (offset <= node.length) return [node, offset];
        offset -= node.length;
        last = node;
    }
    return [last, last?.length ?? 0];
}

/** The offset in the text of an element at a position in one of its nodes. */
export function offsetInText(root, container, offset) {
    if (container instanceof Element) {
        container = container.childNodes[offset] ?? null;
        offset = 0;
        if (!container) return root.textContent.length;
    }
    const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
    let total = 0;
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
        if (node === container || container.contains(node)) return total + offset;
        total += node.length;
    }
    return total;
}
