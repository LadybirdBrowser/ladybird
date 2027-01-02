/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

import { element, icon } from "./dom.js";
import { VirtualList } from "./virtual-list.js";

/** What the tree knows about an item. Its rows are the objects that the list of rows holds. */
class ItemState {
    parent = null;
    expanded = false;
    children = null;
    loading = null;

    constructor(item) {
        this.item = item;
        this.row = { state: this, isClosing: false };
        this.closingRow = null;
    }
}

const DEEP_EXPANSION_LIMIT = 2000;

/**
 * A tree of the caller's objects on the virtual list. Children are asked for when an item first opens.
 *
 * Options:
 * - `label`, `rowHeight`, `inset`, `className`, `followEnd` as for the list
 * - `canExpand(item)`
 * - `loadChildren(item)`, which gives the children now or later, and `onLoadError(item, error)`. An item whose children
 *   failed to load stays closed.
 * - `renderRow(content, item, { expanded, closing, depth })`, which draws into an element that may have shown another
 *   item before, and may return further classes for the row
 * - `hasClosingRow(item)`: whether an open item has another row after its children, as an element has its end tag
 * - `onSelect(item, event)`, `onActivate(item, event)`, `onHover(item)` with null for none, `onContextMenu(event, item)`,
 *   `onKeyDown(event, item)`, which returns true for a key that it took, and `onToggle(item, expanded)`
 */
export class Tree {
    #options;
    #states = new Map();
    #roots = [];
    #rows = [];
    #selected = null;

    constructor(options) {
        this.#options = { canExpand: () => false, loadChildren: () => [], hasClosingRow: () => false, ...options };
        const { onContextMenu, onKeyDown, onHover } = this.#options;
        this.list = new VirtualList({
            label: options.label,
            role: "tree",
            rowHeight: options.rowHeight ?? 20,
            inset: options.inset ?? 6,
            className: `tree mono ${options.className ?? ""}`.trim(),
            followEnd: options.followEnd ?? false,
            renderRow: (target, index) => this.#renderRow(target, index),
            isSelectable: index => !this.#rows[index].isClosing,
            onSelect: (index, event) => this.#onSelect(index, event),
            onActivate: (index, event) => this.#onActivate(index, event),
            onRowClick: (event, index) => this.#onRowClick(event, index),
            onHover: onHover ? index => onHover(this.itemAt(index)) : null,
            onContextMenu: onContextMenu ? (event, index) => onContextMenu(event, this.itemAt(index)) : null,
            onKeyDown: (event, index) => this.#onKeyDown(event, index, onKeyDown),
        });
        this.element = this.list.element;
    }

    get selected() {
        return this.#selected;
    }

    get rowCount() {
        return this.#rows.length;
    }

    itemAt(index) {
        return this.#rows[index]?.state.item ?? null;
    }

    /** The index of an item's row, or -1 when a closed ancestor hides it. */
    indexOf(item) {
        const state = this.#states.get(item);
        return state ? this.#rows.indexOf(state.row) : -1;
    }

    has(item) {
        return this.#states.has(item);
    }

    isExpanded(item) {
        return this.#states.get(item)?.expanded ?? false;
    }

    parentOf(item) {
        return this.#states.get(item)?.parent?.item ?? null;
    }

    /** The children that were loaded, or null. */
    childrenOf(item) {
        return this.#states.get(item)?.children?.map(({ item: child }) => child) ?? null;
    }

    setRoots(items) {
        this.#states.clear();
        this.#selected = null;
        this.#roots = items.map(item => this.#adopt(item, null));
        this.#rows = this.#rowsOf(this.#roots);
        this.list.select(-1, { silent: true });
        this.list.setCount(this.#rows.length);
    }

    /**
     * Replaces everything at once. `childrenOf(item)` gives the children of an item, or null where it can have none.
     * Items that stay keep their state, and new ones are open.
     */
    replaceAll(roots, childrenOf) {
        const previous = this.#states;
        this.#states = new Map();
        const pending = [];
        const adopt = (item, parent) => {
            let state = previous.get(item);
            if (!state) {
                state = new ItemState(item);
                state.expanded = true;
            }
            state.parent = parent;
            this.#states.set(item, state);
            pending.push(state);
            return state;
        };
        this.#roots = roots.map(item => adopt(item, null));
        for (let state = pending.pop(); state; state = pending.pop()) {
            const parent = state;
            parent.children = childrenOf(parent.item)?.map(child => adopt(child, parent)) ?? null;
        }
        this.#replaceRows(0, this.#rows.length, this.#rowsOf(this.#roots));
        this.#checkSelection(null);
    }

    appendRoots(items) {
        const roots = items.map(item => this.#adopt(item, null));
        this.#roots = this.#roots.concat(roots);
        this.#replaceRows(this.#rows.length, this.#rows.length, this.#rowsOf(roots));
    }

    /** Takes the first roots out, with everything in them. */
    removeFirstRoots(count) {
        const removed = this.#roots.slice(0, count);
        this.#roots = this.#roots.slice(count);
        const next = this.#roots[0];
        this.#replaceRows(0, next ? this.#rows.indexOf(next.row) : this.#rows.length, []);
        for (const state of removed) this.#forget(state);
        this.#checkSelection(null);
    }

    /** Opens an item. With `deep`, opens everything in it as well, up to a limit. */
    async expand(item, { deep = false } = {}) {
        const state = this.#states.get(item);
        if (!state || !this.#options.canExpand(item)) return;
        await this.#open(state);
        if (!deep) return;
        // Level by level, so that the limit cuts off the deepest items.
        let level = [state];
        let opened = 0;
        while (level.length && opened < DEEP_EXPANSION_LIMIT) {
            const next = level
                .flatMap(({ children }) => children ?? [])
                .filter(child => this.#options.canExpand(child.item));
            level = next.slice(0, DEEP_EXPANSION_LIMIT - opened);
            opened += level.length;
            await Promise.all(level.map(child => this.#open(child)));
        }
    }

    collapse(item) {
        const state = this.#states.get(item);
        if (!state?.expanded) return;
        const range = this.#rangeOf(state);
        state.expanded = false;
        if (range) this.#replaceRows(range[0], range[1], [state.row]);
        // The selection moves out with the keyboard's place in the tree.
        if (this.#selected !== null && this.#selected !== item && this.#isInside(this.#selected, state))
            this.select(item, { reveal: false });
        this.#options.onToggle?.(item, false);
    }

    toggle(item, options) {
        if (this.isExpanded(item)) this.collapse(item);
        else this.expand(item, options);
    }

    /** Replaces the children of an item that were loaded. Children that stay keep their state. */
    setChildren(item, children) {
        const state = this.#states.get(item);
        if (!state) return;
        const previous = state.children ?? [];
        const range = state.expanded ? this.#rangeOf(state) : null;
        state.children = children.map(child => this.#adopt(child, state));
        if (children.length === 0 && !this.#options.canExpand(item)) state.expanded = false;
        if (range) this.#replaceRows(range[0], range[1], this.#rowsOf([state]));
        const kept = new Set(state.children);
        for (const child of previous) {
            // A child that moved has another parent by now.
            if (!kept.has(child) && child.parent === state) this.#forget(child);
        }
        this.#checkSelection(item);
        this.refreshItem(item);
    }

    /** Opens all ancestors of an item that the tree knows, selects it and scrolls to it. */
    async reveal(item, { align = "nearest", focus = false } = {}) {
        const ancestors = [];
        for (let state = this.#states.get(item)?.parent; state; state = state.parent) ancestors.unshift(state);
        for (const ancestor of ancestors) await this.#open(ancestor);
        if (this.indexOf(item) < 0) return false;
        this.select(item, { align });
        if (focus) this.list.focus();
        return true;
    }

    select(item, { reveal = true, align = "nearest", event = null } = {}) {
        if (item === null) return this.list.select(-1, { event });
        const index = this.indexOf(item);
        if (index < 0) return;
        this.list.select(index, { reveal: false, event });
        if (reveal) this.list.scrollToIndex(index, align);
    }

    /** Draws an item again. */
    refreshItem(item) {
        const state = this.#states.get(item);
        if (!state) return;
        const index = this.#rows.indexOf(state.row);
        if (index < 0) return;
        this.list.refreshRow(index);
        if (state.closingRow) this.list.refreshRow(this.#rows.indexOf(state.closingRow, index));
    }

    refresh() {
        this.list.refresh();
    }

    focus() {
        this.list.focus();
    }

    dispose() {
        this.list.dispose();
    }

    #adopt(item, parent) {
        let state = this.#states.get(item);
        if (!state) this.#states.set(item, (state = new ItemState(item)));
        state.parent = parent;
        return state;
    }

    #forget(first) {
        const pending = [first];
        while (pending.length) {
            const state = pending.pop();
            if (this.#states.get(state.item) === state) this.#states.delete(state.item);
            for (const child of state.children ?? []) if (child.parent === state) pending.push(child);
        }
    }

    #checkSelection(fallback) {
        if (this.#selected === null || this.#states.has(this.#selected)) return;
        this.#selected = null;
        const index = fallback === null ? -1 : this.indexOf(fallback);
        // The list may have this index already, for the row that left.
        this.list.select(-1, { silent: true });
        if (index >= 0) this.list.select(index, { reveal: false });
        else this.#options.onSelect?.(null, null);
    }

    async #open(state) {
        if (state.expanded) return;
        if (state.children === null) {
            state.loading ??= (async () => this.#options.loadChildren(state.item))();
            let children;
            try {
                children = await state.loading;
            } catch (error) {
                this.#options.onLoadError?.(state.item, error);
                return;
            } finally {
                state.loading = null;
            }
            // Somebody else may have opened or removed it meanwhile.
            if (state.expanded || this.#states.get(state.item) !== state) return;
            state.children ??= children.map(child => this.#adopt(child, state));
        }
        const index = this.#rows.indexOf(state.row);
        state.expanded = true;
        if (index >= 0) this.#replaceRows(index, index + 1, this.#rowsOf([state]));
        this.list.refreshRow(index);
        this.#options.onToggle?.(state.item, true);
    }

    // The rows of states and of everything open in them. Pages can nest deeper than the script's stack.
    #rowsOf(states) {
        const rows = [];
        const pending = [];
        for (let index = states.length - 1; index >= 0; --index) pending.push(states[index]);
        while (pending.length) {
            const next = pending.pop();
            if (!(next instanceof ItemState)) {
                rows.push(next);
                continue;
            }
            rows.push(next.row);
            if (!next.expanded || !next.children) continue;
            if (this.#options.hasClosingRow(next.item))
                pending.push((next.closingRow ??= { state: next, isClosing: true }));
            for (let index = next.children.length - 1; index >= 0; --index) pending.push(next.children[index]);
        }
        return rows;
    }

    // The rows that an item and everything in it take, as [start, end).
    #rangeOf(state) {
        const start = this.#rows.indexOf(state.row);
        if (start < 0) return null;
        // The next row that is not inside belongs to a sibling of the item or of an ancestor, or ends an ancestor.
        for (let current = state; current; current = current.parent) {
            const siblings = current.parent ? current.parent.children : this.#roots;
            const sibling = siblings[siblings.indexOf(current) + 1];
            const next = sibling?.row ?? (current.parent?.expanded ? current.parent.closingRow : null);
            const end = next ? this.#rows.indexOf(next, start) : -1;
            if (end >= 0) return [start, end];
        }
        return [start, this.#rows.length];
    }

    #replaceRows(start, end, rows) {
        // Rows that stay at either side are no change, so the view can hold on to them.
        let removed = end - start;
        let skip = 0;
        while (skip < removed && skip < rows.length && this.#rows[start + skip] === rows[skip]) ++skip;
        let keep = 0;
        while (
            keep < removed - skip &&
            keep < rows.length - skip &&
            this.#rows[end - 1 - keep] === rows[rows.length - 1 - keep]
        )
            ++keep;
        const added = rows.slice(skip, rows.length - keep);
        removed -= skip + keep;
        if (removed === 0 && added.length === 0) return;
        this.#rows = this.#rows.slice(0, start + skip).concat(added, this.#rows.slice(end - keep));
        this.list.splice(start + skip, removed, added.length);

        // The selection is an item, whose row may have moved.
        const state = this.#states.get(this.#selected);
        if (state) this.list.select(this.#rows.indexOf(state.row), { reveal: false, silent: true });
    }

    #depthOf(state) {
        let depth = 0;
        for (let parent = state.parent; parent; parent = parent.parent) ++depth;
        return depth;
    }

    #isInside(item, ancestor) {
        for (let state = this.#states.get(item); state; state = state.parent) if (state === ancestor) return true;
        return false;
    }

    #renderRow(target, index) {
        const { state, isClosing } = this.#rows[index];
        let [twisty, content] = target.children;
        if (!content) {
            twisty = element("span", { class: "twisty" }, icon("chevron"));
            content = element("span", { class: "row-content" });
            target.append(twisty, content);
        }
        const depth = this.#depthOf(state);
        const canExpand = !isClosing && this.#options.canExpand(state.item);
        const expanded = state.expanded;
        target.style.setProperty("--depth", String(depth));
        target.setAttribute("aria-level", String(depth + 1));
        if (canExpand) target.setAttribute("aria-expanded", String(expanded));
        else target.removeAttribute("aria-expanded");
        const classes = this.#options.renderRow(content, state.item, { expanded, closing: isClosing, depth });
        return `${canExpand ? "" : "leaf"} ${canExpand && expanded ? "open" : ""} ${classes ?? ""}`;
    }

    #onSelect(index, event) {
        const row = this.#rows[index];
        // An end tag stands for its element.
        if (row?.isClosing) return this.select(row.state.item, { reveal: false, event });
        const item = row?.state.item ?? null;
        if (item === this.#selected) return;
        this.#selected = item;
        this.#options.onSelect?.(item, event);
    }

    #onActivate(index, event) {
        const row = this.#rows[index];
        if (!row || (event.target instanceof Element && event.target.closest(".twisty"))) return;
        if (this.#options.onActivate) this.#options.onActivate(row.state.item, event);
        else this.toggle(row.state.item);
    }

    #onRowClick(event, index) {
        const row = this.#rows[index];
        if (row && !row.isClosing && event.target.closest(".twisty") && this.#options.canExpand(row.state.item)) {
            this.toggle(row.state.item, { deep: event.altKey });
        }
    }

    #onKeyDown(event, index, onKeyDown) {
        const state = this.#rows[index]?.state;
        if (onKeyDown?.(event, state?.item ?? null)) return true;
        if (!state || event.ctrlKey || event.metaKey) return false;
        if (event.key === "ArrowRight") {
            if (!this.#options.canExpand(state.item)) return true;
            if (!state.expanded) this.expand(state.item, { deep: event.altKey });
            else if (state.children?.length) this.select(state.children[0].item, { event });
            return true;
        }
        if (event.key === "ArrowLeft") {
            if (state.expanded) this.collapse(state.item);
            else if (state.parent) this.select(state.parent.item, { event });
            return true;
        }
        return false;
    }
}
