/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

import { FrameTask, element, fill } from "./dom.js";

// A box can only be so high: layout lengths are 32-bit fixed point numbers, with 1/64 of a pixel as their unit. Longer
// lists scroll through a range of this height, in which small steps move the rows by as much as the scroll position,
// and long jumps move in proportion.
const MAXIMUM_SCROLL_HEIGHT = 16_000_000;
const OVERSCAN = 4;

/**
 * A list of any length in rows of one height. It only has elements for the rows in view, which it uses again for other
 * rows as the list scrolls. It reads no layout while it scrolls, and changes the page once per frame.
 *
 * `renderRow(row, index)` draws into an element that may have shown another row before: it must set everything that it
 * ever sets. It may return further classes for the row, and the list owns everything else of the row's element itself.
 */
export class VirtualList {
    #options;
    #count = 0;
    #rowHeight;
    #headerHeight;
    #inset;
    #pool = [];
    #content;
    #viewportHeight = 0;
    #scrollTop = 0;
    // Where the view is in the list, in pixels of the whole list. It equals the scroll position in all but long lists.
    #position = 0;
    #wantedScrollTop = null;
    #wantedIndex = null;
    #selected = -1;
    #hovered = -1;
    #followsEnd;
    #isAtEnd = true;
    #editor = null;
    #observer;
    #task = new FrameTask(() => this.#render());
    #resyncTimer = 0;
    static #nextId = 1;

    /**
     * Options:
     * - `label`, and `role`, which is "listbox", "tree" or "grid"
     * - `rowHeight` in pixels
     * - `inset`: empty space above the first row and below the last one
     * - `header` and `headerHeight`: an element that stays above the rows
     * - `followEnd`: stay at the end when rows are added there
     * - `selection`: false for a list that only shows its rows
     * - `isSelectable(index)`: false for rows that the keyboard skips
     * - `onSelect(index, event)`, `onActivate(index, event)` for Enter and a double click, `onHover(index)` with -1 for
     *   none, `onContextMenu(event, index)`, `onRowClick(event, index)`, and `onKeyDown(event, index)`, which returns
     *   true for a key that it took
     */
    constructor(options) {
        this.#options = {
            role: "listbox",
            rowHeight: 20,
            followEnd: false,
            selection: true,
            header: null,
            headerHeight: 0,
            inset: 0,
            ...options,
        };
        this.#rowHeight = this.#options.rowHeight;
        this.#headerHeight = this.#options.header ? this.#options.headerHeight : 0;
        this.#inset = this.#options.inset;
        this.#followsEnd = this.#options.followEnd;
        this.id = `list${VirtualList.#nextId++}`;
        this.#content = element("div", { class: "scroll-content", role: "presentation" });
        this.element = element(
            "div",
            {
                class: `list ${this.#options.className ?? ""}`.trim(),
                id: this.id,
                role: this.#options.role,
                tabindex: "0",
                "aria-label": this.#options.label,
                "aria-rowcount": this.#options.role === "grid" ? "0" : null,
                style: { "--row-height": `${this.#rowHeight}px` },
            },
            this.#options.header,
            this.#content
        );
        this.element.addEventListener("scroll", () => this.#onScroll(), { passive: true });
        this.element.addEventListener("keydown", event => this.#onKeyDown(event));
        this.#content.addEventListener("pointerdown", event => this.#onPointerDown(event));
        this.#content.addEventListener("click", event =>
            this.#withRow(event, index => this.#options.onRowClick?.(event, index))
        );
        this.#content.addEventListener("dblclick", event =>
            this.#withRow(event, index => this.#options.onActivate?.(index, event))
        );
        this.element.addEventListener("contextmenu", event => this.#onContextMenu(event));
        if (this.#options.onHover) {
            this.#content.addEventListener("pointerover", event => this.#hover(this.indexOf(event.target)));
            this.#content.addEventListener("pointerleave", () => this.#hover(-1));
        }
        this.#observer = new ResizeObserver(entries => this.#onResize(entries.at(-1).contentRect.height));
        this.#observer.observe(this.element);
    }

    get count() {
        return this.#count;
    }

    get selectedIndex() {
        return this.#selected;
    }

    get rowHeight() {
        return this.#rowHeight;
    }

    get isAtEnd() {
        return this.#isAtEnd;
    }

    /** The rows that the view shows, as `[first, end)`. */
    get visibleRange() {
        const top = this.#position - this.#inset;
        return [
            Math.max(0, Math.floor(top / this.#rowHeight)),
            Math.min(this.#count, Math.ceil((top + this.#rowsHeight) / this.#rowHeight)),
        ];
    }

    /** Sets how many rows there are, and draws all rows in view again. */
    setCount(count) {
        this.#count = count;
        if (this.#selected >= count) this.#selected = -1;
        if (count === 0) this.#isAtEnd = true;
        this.#invalidate();
    }

    /** Replaces rows. The rows in view and the selection stay where they are when this changes rows above them. */
    splice(start, removed, added) {
        const delta = added - removed;
        this.#count += delta;
        if (this.#selected >= start + removed) this.#selected += delta;
        else if (this.#selected >= start + added) this.#selected = -1;
        if (this.#editor && this.#editor.index >= start) {
            if (this.#editor.index < start + removed) this.#editor.handle.cancel();
            else this.#editor.index += delta;
        }
        const firstVisible = Math.floor((this.#position - this.#inset) / this.#rowHeight);
        if (
            delta !== 0 &&
            this.#position > 0 &&
            start + removed <= firstVisible &&
            !(this.#followsEnd && this.#isAtEnd)
        ) {
            this.#moveTo(this.#position + delta * this.#rowHeight);
        }
        this.#invalidate(start);
    }

    /** Draws the rows in view again, or those from an index on. */
    refresh(from = 0) {
        this.#invalidate(from);
    }

    refreshRow(index) {
        const row = this.#pool.find(candidate => candidate.index === index);
        if (!row) return;
        row.isStale = true;
        this.#task.schedule();
    }

    /** The element that shows a row now, or null. Only use it at once. */
    rowElement(index) {
        return this.#pool.find(row => row.index === index && !row.isStale)?.element ?? null;
    }

    /** The index of the row that holds a node, or -1. */
    indexOf(node) {
        const row = (node instanceof Element ? node : node?.parentElement)?.closest(".row");
        return this.#pool.find(candidate => candidate.element === row)?.index ?? -1;
    }

    /** The index of the row at a height in the window, which may lie outside of the list. */
    indexAt(clientY) {
        const top = this.element.getBoundingClientRect().top + this.#headerHeight;
        return Math.floor((clientY - top + this.#position - this.#inset) / this.#rowHeight);
    }

    /** Selects a row, or none for -1. */
    select(index, { reveal = true, event = null, silent = false } = {}) {
        const changed = index !== this.#selected;
        const previous = this.#selected;
        this.#selected = index;
        for (const row of this.#pool) {
            if (row.index === previous || row.index === index) this.#markSelection(row);
        }
        this.#updateActiveRow();
        if (reveal && index >= 0) this.scrollToIndex(index);
        if (changed && !silent) this.#options.onSelect?.(index, event);
    }

    /** Scrolls a row into view: "nearest" as little as needed, or to the "start", "center" or "end". */
    scrollToIndex(index, align = "nearest") {
        // Without a height there is no telling yet what is in view.
        if (this.#viewportHeight === 0) {
            this.#wantedIndex = { index, align };
            return;
        }
        const top = index * this.#rowHeight;
        const spare = this.#rowsHeight - this.#rowHeight;
        if (align === "nearest") {
            // The first and the last row bring the space beyond them into view.
            if (top < this.#position) this.#moveTo(top);
            else if (top + 2 * this.#inset > this.#position + spare) this.#moveTo(top + 2 * this.#inset - spare);
        } else {
            this.#moveTo(top - (align === "center" ? spare / 2 : align === "end" ? spare : 0));
        }
        this.#isAtEnd = this.#position >= this.#maximumPosition - 1;
        this.#task.schedule();
    }

    scrollToEnd() {
        this.#moveTo(this.#maximumPosition);
        this.#isAtEnd = true;
        this.#task.schedule();
    }

    focus() {
        this.element.focus({ preventScroll: true });
    }

    /** Keeps an editor from `editInline` in a row at that row while others come and go. */
    attachEditor(index, handle) {
        this.#editor = { index, handle, top: parseFloat(handle.element.style.top) - this.#rowTop(index) };
        handle.element.addEventListener("blur", () => (this.#editor = null));
    }

    dispose() {
        this.#observer.disconnect();
        this.#task.cancel();
        clearTimeout(this.#resyncTimer);
    }

    get #rowsHeight() {
        return Math.max(0, this.#viewportHeight - this.#headerHeight);
    }

    get #totalHeight() {
        return this.#count * this.#rowHeight + 2 * this.#inset;
    }

    get #scrollHeight() {
        return Math.min(this.#totalHeight, MAXIMUM_SCROLL_HEIGHT);
    }

    get #maximumPosition() {
        return Math.max(0, this.#totalHeight - this.#rowsHeight);
    }

    get #maximumScrollTop() {
        return Math.max(0, this.#scrollHeight - this.#rowsHeight);
    }

    get #isCompressed() {
        return this.#totalHeight > MAXIMUM_SCROLL_HEIGHT;
    }

    #scrollTopFor(position) {
        if (!this.#isCompressed) return position;
        return (position / this.#maximumPosition) * this.#maximumScrollTop;
    }

    #rowTop(index) {
        return index * this.#rowHeight + this.#inset + (this.#scrollTop - this.#position);
    }

    #moveTo(position) {
        this.#position = Math.max(0, Math.min(position, this.#maximumPosition));
        this.#wantedScrollTop = this.#scrollTopFor(this.#position);
        this.#task.schedule();
    }

    #invalidate(from = 0) {
        for (const row of this.#pool) {
            if (row.index >= from) row.isStale = true;
        }
        this.#task.schedule();
    }

    #onResize(height) {
        if (height === this.#viewportHeight) return;
        const wasHidden = this.#viewportHeight === 0;
        const [first, end] = this.visibleRange;
        const showsSelected = this.#selected >= first && this.#selected < end;
        this.#viewportHeight = height;
        if (height === 0) return;
        // A list that was hidden or moved in the page may have lost its scroll position.
        if (wasHidden) this.#moveTo(this.#position);
        if (this.#wantedIndex) {
            const { index, align } = this.#wantedIndex;
            this.#wantedIndex = null;
            if (index < this.#count) this.scrollToIndex(index, align);
        }
        if (this.#followsEnd && this.#isAtEnd) this.#moveTo(this.#maximumPosition);
        // Details that open for a row take a part of the height, and must not push the row out of view.
        if (showsSelected) this.scrollToIndex(this.#selected);
        // This runs before the frame is painted, so the rows are there from the first one.
        this.#task.cancel();
        this.#render();
    }

    #onScroll() {
        const scrollTop = this.element.scrollTop;
        const delta = scrollTop - this.#scrollTop;
        if (delta === 0 || this.#viewportHeight === 0) return;
        this.#scrollTop = scrollTop;
        this.#wantedScrollTop = null;
        if (!this.#isCompressed) {
            this.#position = scrollTop;
        } else if (Math.abs(delta) > this.#viewportHeight * 2) {
            this.#position = (scrollTop / this.#maximumScrollTop) * this.#maximumPosition;
        } else {
            this.#position = Math.max(0, Math.min(this.#position + delta, this.#maximumPosition));
            this.#resyncWhenNeeded();
        }
        this.#isAtEnd = this.#position >= this.#maximumPosition - 1;
        this.#task.schedule();
    }

    // Small steps through a compressed range let the scroll position run ahead of where the view is in the list. It is
    // set right when scrolling rests, or at once before it meets an end of its range too early.
    #resyncWhenNeeded() {
        clearTimeout(this.#resyncTimer);
        const margin = this.#viewportHeight * 2;
        const nearStart = this.#scrollTop < margin && this.#position > this.#scrollTop;
        const nearEnd =
            this.#scrollTop > this.#maximumScrollTop - margin && this.#maximumPosition - this.#position > margin;
        if (nearStart || nearEnd) this.#moveTo(this.#position);
        else this.#resyncTimer = setTimeout(() => this.#moveTo(this.#position), 200);
    }

    #render() {
        if (this.#viewportHeight === 0) return;
        if (this.#followsEnd && this.#isAtEnd) this.#moveTo(this.#maximumPosition);
        else if (this.#position > this.#maximumPosition) this.#moveTo(this.#maximumPosition);
        this.#task.cancel();

        const height = `${this.#scrollHeight}px`;
        if (this.#content.style.height !== height) this.#content.style.height = height;
        if (this.#wantedScrollTop !== null) {
            const wanted = this.#wantedScrollTop;
            this.#wantedScrollTop = null;
            if (Math.abs(wanted - this.#scrollTop) >= 0.5 || wanted === 0) {
                this.element.scrollTop = wanted;
                // The position may be rounded, and the rows go by the real one.
                this.#scrollTop = this.element.scrollTop;
                if (!this.#isCompressed) this.#position = this.#scrollTop;
            }
        }

        const [firstVisible, endVisible] = this.visibleRange;
        const first = Math.max(0, firstVisible - OVERSCAN);
        const end = Math.min(this.#count, endVisible + OVERSCAN);
        const poolSize = Math.ceil(this.#rowsHeight / this.#rowHeight) + 1 + 2 * OVERSCAN;
        if (this.#pool.length < poolSize) this.#growPool(poolSize);

        const size = this.#pool.length;
        for (let slot = 0; slot < size; ++slot) {
            const row = this.#pool[slot];
            // The one index of the range that this slot can show.
            const index = first + ((slot - (first % size) + size) % size);
            if (index >= end) {
                if (row.index !== -1) {
                    row.index = -1;
                    row.element.hidden = true;
                }
                continue;
            }
            const isNew = row.index !== index;
            if (isNew) {
                if (row.index === -1) row.element.hidden = false;
                row.index = index;
            }
            const top = this.#rowTop(index);
            if (row.top !== top) {
                row.top = top;
                row.element.style.top = `${top}px`;
            }
            if (isNew || row.isStale) {
                row.isStale = false;
                const classes = this.#options.renderRow(row.element, index) || "";
                if (classes !== row.classes) {
                    row.classes = classes;
                    row.element.className = `row ${classes} ${row.isSelected ? "selected" : ""}`;
                }
                if (this.#options.role === "grid") row.element.setAttribute("aria-rowindex", String(index + 2));
                else if (this.#options.role === "listbox") {
                    row.element.setAttribute("aria-posinset", String(index + 1));
                    row.element.setAttribute("aria-setsize", String(this.#count));
                }
            }
            this.#markSelection(row);
        }
        if (this.#options.role === "grid") this.element.setAttribute("aria-rowcount", String(this.#count + 1));
        if (this.#editor)
            this.#editor.handle.element.style.top = `${this.#rowTop(this.#editor.index) + this.#editor.top}px`;

        this.#updateActiveRow();
        this.#options.onRender?.(first, end);
    }

    #updateActiveRow() {
        const active = this.#pool.find(row => row.index === this.#selected && row.index !== -1);
        if (active) this.element.setAttribute("aria-activedescendant", active.element.id);
        else this.element.removeAttribute("aria-activedescendant");
    }

    #growPool(size) {
        const role = { listbox: "option", tree: "treeitem", grid: "row" }[this.#options.role] ?? null;
        const added = document.createDocumentFragment();
        while (this.#pool.length < size) {
            const row = element("div", { class: "row", role, id: `${this.id}-${this.#pool.length}`, hidden: true });
            this.#pool.push({ element: row, index: -1, top: null, isStale: false, isSelected: false, classes: "" });
            added.append(row);
        }
        // Another number of slots gives each row another slot.
        for (const row of this.#pool) row.isStale = true;
        this.#content.append(added);
    }

    #markSelection(row) {
        const isSelected = row.index === this.#selected && row.index !== -1;
        if (isSelected === row.isSelected) return;
        row.isSelected = isSelected;
        row.element.classList.toggle("selected", isSelected);
        row.element.setAttribute("aria-selected", String(isSelected));
    }

    #withRow(event, callback) {
        const index = this.indexOf(event.target);
        if (index >= 0) callback(index);
    }

    #hover(index) {
        if (index === this.#hovered) return;
        this.#hovered = index;
        this.#options.onHover(index);
    }

    #onPointerDown(event) {
        if (event.button !== 0 || !this.#options.selection || event.target.closest("input, textarea, button")) return;
        this.#withRow(event, index => this.select(index, { reveal: false, event }));
    }

    #onContextMenu(event) {
        if (event.target.closest?.("input, textarea") || !this.#options.onContextMenu) return;
        let index = this.indexOf(event.target);
        if (index >= 0 && this.#options.selection) this.select(index, { reveal: false, event });
        else if (event.target === this.element && this.#selected >= 0 && event.clientY === 0) index = this.#selected;
        this.#options.onContextMenu(event, index);
    }

    #onKeyDown(event) {
        if (event.target !== this.element || event.isComposing) return;
        if (this.#options.onKeyDown?.(event, this.#selected)) {
            event.preventDefault();
            event.stopPropagation();
            return;
        }
        if (!this.#options.selection || event.altKey || event.ctrlKey || event.metaKey) return;
        const page = Math.max(1, Math.floor(this.#rowsHeight / this.#rowHeight) - 1);
        const selected = this.#selected;
        if (event.key === "ArrowDown") this.#selectFrom(selected + 1, 1, event);
        else if (event.key === "ArrowUp") this.#selectFrom(selected < 0 ? this.#count - 1 : selected - 1, -1, event);
        else if (event.key === "PageDown") this.#selectFrom(Math.min(selected + page, this.#count - 1), -1, event);
        else if (event.key === "PageUp") this.#selectFrom(Math.max(selected - page, 0), 1, event);
        else if (event.key === "Home") this.#selectFrom(0, 1, event);
        else if (event.key === "End") this.#selectFrom(this.#count - 1, -1, event);
        else if (event.key === "Enter" && selected >= 0) this.#options.onActivate?.(selected, event);
        else return;
        event.preventDefault();
        event.stopPropagation();
    }

    #selectFrom(index, step, event) {
        const { isSelectable } = this.#options;
        while (index >= 0 && index < this.#count) {
            if (!isSelectable || isSelectable(index)) return this.select(index, { event });
            index += step;
        }
    }
}

/**
 * A table on the virtual list, with columns to sort and to resize. Rows are the caller's objects, and the selection
 * follows the object. Changes are applied once per frame.
 *
 * A column is `{ id, label, width, minimum, align, flexible, sortable, compare(a, b), render(cell, row), priority }`. The
 * flexible columns share the space that the others leave. Columns with a higher `priority` number leave first when the
 * table gets narrow.
 */
export class VirtualTable {
    #columns;
    #options;
    #settings;
    #rows = [];
    #shown = [];
    #filter = null;
    #sort = null;
    #header;
    #headerCells = new Map();
    #visibleColumns = [];
    // The columns that the cells of a row's element were made for.
    #cellColumns = new WeakMap();
    #width = 0;
    #selectedRow = null;
    #pending = [];
    #needsArrange = false;
    #observer;
    #task = new FrameTask(() => this.#flush());

    constructor({
        id,
        label,
        columns,
        settings = null,
        rowHeight = 24,
        followEnd = false,
        onSelect,
        onActivate,
        onContextMenu,
        onKeyDown,
        rowClass = null,
    }) {
        this.#columns = columns.map(column => ({ minimum: 40, sortable: true, priority: 0, ...column }));
        this.#options = { id, onSelect, rowClass };
        this.#settings = settings;
        this.#header = element(
            "div",
            { class: "table-header", role: "row", onkeydown: event => this.#onHeaderKeyDown(event) },
            this.#columns.map(column => this.#createHeaderCell(column))
        );
        this.list = new VirtualList({
            label,
            role: "grid",
            className: "table",
            rowHeight,
            followEnd,
            header: this.#header,
            headerHeight: 26,
            renderRow: (target, index) => this.#renderRow(target, this.#shown[index]),
            onSelect: (index, event) => {
                this.#selectedRow = this.#shown[index] ?? null;
                onSelect?.(this.#selectedRow, event);
            },
            onActivate: (index, event) => onActivate?.(this.#shown[index], event),
            onContextMenu: onContextMenu ? (event, index) => onContextMenu(event, this.#shown[index] ?? null) : null,
            onKeyDown: onKeyDown ? (event, index) => onKeyDown(event, this.#shown[index] ?? null) : null,
        });
        this.element = this.list.element;
        // One stop for the Tab key, and the arrows go on from there.
        this.#header.querySelector("button:enabled")?.setAttribute("tabindex", "0");
        this.#observer = new ResizeObserver(entries => {
            const { width } = entries.at(-1).contentRect;
            if (width === 0 || width === this.#width) return;
            this.#width = width;
            this.#layOutColumns();
        });
        this.#observer.observe(this.element);
        this.#layOutColumns();
    }

    /** The rows that pass the filter, in the order shown. */
    get shownRows() {
        this.#flush();
        return this.#shown;
    }

    get selectedRow() {
        return this.#selectedRow;
    }

    setRows(rows) {
        this.#rows = [...rows];
        this.#pending = [];
        this.#arrangeLater();
    }

    append(rows) {
        for (const row of rows) this.#pending.push(row);
        this.#task.schedule();
    }

    /** Says that rows changed. They are drawn again, and take their new places. */
    update() {
        if (this.#sort || this.#filter) this.#arrangeLater();
        else this.list.refresh();
    }

    /** Takes rows out that are at the start of those that were given. */
    removeFirst(count) {
        this.#rows = this.#rows.concat(this.#pending).slice(count);
        this.#pending = [];
        this.#arrangeLater();
    }

    clear() {
        this.setRows([]);
    }

    /** Shows only rows that pass, or all for null. */
    setFilter(filter) {
        this.#filter = filter;
        this.#arrangeLater();
    }

    /** Sorts by a column. Null gives the order in which the rows came. */
    setSort(columnId, descending = false) {
        this.#sort = columnId === null ? null : { columnId, descending };
        for (const [id, cell] of this.#headerCells) {
            cell.setAttribute("aria-sort", id !== columnId ? "none" : descending ? "descending" : "ascending");
        }
        this.#arrangeLater();
    }

    select(row, { reveal = true } = {}) {
        this.#flush();
        const index = row === null ? -1 : this.#shown.indexOf(row);
        // The list has no selection to lose while a filter hides the selected row.
        const isHidden = this.#selectedRow !== null && this.list.selectedIndex === -1;
        this.list.select(index, { reveal });
        if (row === null && isHidden) {
            this.#selectedRow = null;
            this.#options.onSelect?.(null, null);
        }
    }

    dispose() {
        this.#observer.disconnect();
        this.#task.cancel();
        this.list.dispose();
    }

    #arrangeLater() {
        this.#needsArrange = true;
        this.#task.schedule();
    }

    #flush() {
        this.#task.cancel();
        const added = this.#pending;
        this.#pending = [];
        if (added.length) this.#rows = this.#rows.concat(added);
        if (this.#needsArrange || (added.length && this.#sort)) {
            this.#needsArrange = false;
            this.#arrange();
        } else if (added.length) {
            const shown = this.#filter ? added.filter(this.#filter) : added;
            const start = this.#shown.length;
            this.#shown = this.#shown.concat(shown);
            this.list.splice(start, 0, shown.length);
        }
    }

    #arrange() {
        // The engine's sort is fast on rows that are in order already, as most are after an update.
        const shown = this.#filter ? this.#rows.filter(this.#filter) : [...this.#rows];
        if (this.#sort) {
            const { columnId, descending } = this.#sort;
            const { compare } = this.#columns.find(({ id }) => id === columnId);
            shown.sort(descending ? (a, b) => compare(b, a) : compare);
        }
        this.#shown = shown;
        this.list.setCount(shown.length);
        if (this.#selectedRow === null) return;
        this.list.select(shown.indexOf(this.#selectedRow), { reveal: false, silent: true });
        // A filter that hides the selected row does not take its details away. Only a removal does.
        if (this.list.selectedIndex === -1 && !this.#rows.includes(this.#selectedRow)) {
            this.#selectedRow = null;
            this.#options.onSelect?.(null, null);
        }
    }

    #renderRow(target, row) {
        if (this.#cellColumns.get(target) !== this.#visibleColumns) {
            fill(
                target,
                this.#visibleColumns.map(column =>
                    element("div", { role: "gridcell", class: `cell ${column.align === "end" ? "number" : ""}`.trim() })
                )
            );
            this.#cellColumns.set(target, this.#visibleColumns);
        }
        for (const [index, column] of this.#visibleColumns.entries()) column.render(target.children[index], row);
        return this.#options.rowClass?.(row);
    }

    #widthOf(column) {
        const saved = this.#settings?.get(`table.${this.#options.id}.${column.id}`);
        return Math.max(column.minimum, Number.isFinite(saved) ? saved : (column.width ?? 100));
    }

    #layOutColumns() {
        let columns = [...this.#columns];
        if (this.#width > 0) {
            const byPriority = [...new Set(columns.map(({ priority }) => priority))].sort((a, b) => b - a);
            for (const priority of byPriority) {
                const needed = columns.reduce(
                    (sum, column) => sum + (column.flexible ? Math.max(column.minimum, 120) : this.#widthOf(column)),
                    0
                );
                if (needed <= this.#width || priority === 0) break;
                columns = columns.filter(column => column.priority !== priority);
            }
        }
        const isSame =
            columns.length === this.#visibleColumns.length &&
            columns.every((column, index) => column === this.#visibleColumns[index]);
        if (!isSame) {
            this.#visibleColumns = columns;
            for (const [id, cell] of this.#headerCells) cell.hidden = !columns.some(column => column.id === id);
            this.list.refresh();
        }
        const tracks = columns.map(column =>
            column.flexible
                ? `minmax(${column.minimum}px, ${column.flexible === true ? 1 : column.flexible}fr)`
                : `${this.#widthOf(column)}px`
        );
        this.element.style.setProperty("--columns", tracks.join(" "));
    }

    #createHeaderCell(column) {
        const button = element(
            "button",
            {
                type: "button",
                tabindex: "-1",
                onclick: () => {
                    if (this.#sort?.columnId !== column.id) this.setSort(column.id);
                    else if (!this.#sort.descending) this.setSort(column.id, true);
                    else this.setSort(null);
                },
            },
            column.label
        );
        if (!column.sortable || !column.compare) button.disabled = true;
        const cell = element(
            "div",
            {
                class: `header-cell ${column.align === "end" ? "number" : ""}`.trim(),
                role: "columnheader",
                "aria-sort": "none",
            },
            button,
            !column.flexible && this.#createColumnHandle(column)
        );
        this.#headerCells.set(column.id, cell);
        return cell;
    }

    #onHeaderKeyDown(event) {
        const step = { ArrowRight: 1, ArrowLeft: -1 }[event.key];
        if (!step) return;
        const buttons = [...this.#header.querySelectorAll(".header-cell:not([hidden]) button:enabled")];
        const next = buttons[buttons.indexOf(document.activeElement) + step];
        event.preventDefault();
        next?.focus({ preventScroll: true });
    }

    #createColumnHandle(column) {
        const handle = element("span", { class: "column-handle", "aria-hidden": "true" });
        handle.addEventListener("pointerdown", event => {
            if (event.button !== 0) return;
            event.preventDefault();
            handle.setPointerCapture(event.pointerId);
            const startX = event.clientX;
            const startWidth = this.#widthOf(column);
            // The handle is at the edge next to a flexible column when there is one before this column.
            const isAfterFlexible = this.#visibleColumns
                .slice(0, this.#visibleColumns.indexOf(column))
                .some(({ flexible }) => flexible);
            let width = startWidth;
            const task = new FrameTask(() => {
                this.#settings?.set(`table.${this.#options.id}.${column.id}`, width);
                column.width = width;
                this.#layOutColumns();
            });
            const controller = new AbortController();
            handle.addEventListener(
                "pointermove",
                moveEvent => {
                    width = Math.round(
                        Math.max(column.minimum, startWidth + (isAfterFlexible ? -1 : 1) * (moveEvent.clientX - startX))
                    );
                    task.schedule();
                },
                { signal: controller.signal }
            );
            for (const type of ["pointerup", "pointercancel", "lostpointercapture"]) {
                handle.addEventListener(type, () => controller.abort(), { signal: controller.signal });
            }
        });
        handle.addEventListener("dblclick", event => event.stopPropagation());
        if (this.#columns.slice(0, this.#columns.indexOf(column)).some(({ flexible }) => flexible))
            handle.classList.add("before");
        return handle;
    }
}
