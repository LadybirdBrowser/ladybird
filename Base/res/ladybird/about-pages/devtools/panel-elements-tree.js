/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The DOM tree of the page, which loads node by node as it opens, follows the page's changes, and makes the user's.

import { editInline, element, fill, hasCommandKey, isMac, shortcutText, showContextMenu, text } from "./dom.js";
import { isGone } from "./protocol.js";
import { Tree } from "./tree.js";

const ELEMENT_NODE = 1;
const TEXT_NODE = 3;
const COMMENT_NODE = 8;
const DOCUMENT_NODE = 9;

// A node with more children than this shows the first ones, until the user asks for the others.
const CHILDREN_AT_ONCE = 500;
// How long a long list of children has to rest before it loads again, when it has not become what the page has.
const SETTLING_TIME = 500;
const MAXIMUM_TEXT_LENGTH = 300;
const MAXIMUM_ATTRIBUTE_LENGTH = 160;
const MAXIMUM_EDITED_HTML_LENGTH = 1_000_000;
const MUTATION_INTERVAL = 30;
const CHANGE_MARK_DURATION = 700;
const DRAG_THRESHOLD = 4;
const LONGEST_WAIT = 1000;

const VOID_ELEMENTS = new Set(
    "area base br col embed hr img input link meta param source track wbr".split(" ").map(name => name.toUpperCase())
);
const LINK_ATTRIBUTES = new Set(["action", "cite", "data", "formaction", "href", "poster", "src", "xlink:href"]);

/** A node of the page. There is one of these for each actor, and `form` is what the server last said of it. */
export class DomNode {
    /** The only child, when it is text that shows within the row of its element. */
    inlineText = null;
    /** Children that came before the node opened. */
    fetched = null;
    isStale = false;
    wasProbed = false;
    childLimit = CHILDREN_AT_ONCE;
    /** The rows that stand for the children that are not shown. */
    moreRows = null;
    changedAt = -Infinity;

    constructor(form) {
        this.form = form;
    }

    get actor() {
        return this.form.actor;
    }

    get isPseudoElement() {
        return Boolean(this.form.isPseudoElement);
    }

    get isElement() {
        return this.form.nodeType === ELEMENT_NODE && !this.isPseudoElement;
    }

    /** Whether the element never has an end tag. Pseudo-elements are all that can be in it. */
    get isVoid() {
        return this.isElement && VOID_ELEMENTS.has(this.form.nodeName);
    }

    get isText() {
        return this.form.nodeType === TEXT_NODE && !this.isPseudoElement;
    }

    get isComment() {
        return this.form.nodeType === COMMENT_NODE;
    }

    get isDocument() {
        return this.form.nodeType === DOCUMENT_NODE;
    }

    get isShadowRoot() {
        return Boolean(this.form.isShadowRoot);
    }

    /** Whether the page's styles say anything about it. */
    get hasStyles() {
        return this.isElement || this.isPseudoElement;
    }

    /** The name of a tag as its author writes it. Only the names of HTML are in capitals. */
    get name() {
        const { nodeName = "", displayName } = this.form;
        return nodeName === nodeName.toUpperCase() ? (displayName ?? nodeName.toLowerCase()) : nodeName;
    }

    get isHTML() {
        return this.isElement && this.form.nodeName === this.form.nodeName?.toUpperCase();
    }

    get attributes() {
        return this.form.attrs ?? [];
    }

    attribute(name) {
        return this.attributes.find(attribute => attribute.name === name)?.value ?? null;
    }

    /** "flex" or "grid" for a container of that kind, which the page can draw the lines of. */
    get layoutKind() {
        if (!this.isElement || this.form.isDisplayed === false) return null;
        return /\b(flex|grid)$/.exec(this.form.displayType ?? "")?.[1] ?? null;
    }

    /** A short name with the id and the classes, in pieces of [style class, text]. */
    get label() {
        if (!this.isElement) return [["t", this.name]];
        const pieces = [["t", this.name]];
        const id = this.attribute("id");
        if (id) pieces.push(["a", `#${id}`]);
        const classes = (this.attribute("class") ?? "").split(/\s+/).filter(Boolean);
        if (classes.length) pieces.push(["s", classes.map(name => `.${name}`).join("")]);
        return pieces;
    }
}

/** A row that stands for children that are not shown yet: the next ones, or all of them. */
class MoreRow {
    count = 0;

    constructor(parent, { isAll }) {
        this.parent = parent;
        this.isAll = isAll;
    }
}

/** Where a node is after the user's own changes, some of which put another node in its place. */
class NodeReference {
    constructor(node) {
        this.node = node;
    }
}

const hasLineBreak = content => /[\r\n]/.test(content);

const condensed = content => content.replace(/\s+/g, " ").trim();

const truncated = (content, limit) =>
    content.length > limit ? `${content.slice(0, limit - 30)}…${content.slice(-29)}` : content;

function quotedAttribute({ name, value }) {
    // Text that reads as an escaped quote gets an escape of its own, so that parseAttributes() gives the same value.
    const escaped = value.replace(/&(?=(?:amp;)*quot;)/g, "&amp;");
    if (!value.includes('"')) return `${name}="${escaped}"`;
    if (!value.includes("'")) return `${name}='${value}'`;
    return `${name}="${escaped.replaceAll('"', "&quot;")}"`;
}

const withQuotes = content =>
    content.replace(/&((?:amp;)*)quot;/g, (_, escapes) => (escapes ? `&${escapes.slice(4)}quot;` : '"'));

/** The attributes in text like `class="a b" hidden`. */
function parseAttributes(content) {
    const attributes = [];
    for (const [, name, double, single, bare] of content.matchAll(
        /([^\s"'<>/=\0]+)(?:\s*=\s*(?:"([^"]*)"?|'([^']*)'?|([^\s>]*)))?/g
    ))
        attributes.push({ name, value: double === undefined ? (single ?? bare ?? "") : withQuotes(double) });
    return attributes;
}

/**
 * The tree. It tells its owner of what happens through `onSelect(node, event)`, `onNodeChange(node)` when what it shows
 * of a node changed, `onStyleChange()` when a change may give the selected element other styles, and
 * `onRootChange(target)` when the server has started over with the document, whose old nodes it does not know any more.
 */
export class DomTree {
    #shell;
    #undo;
    #overlays;
    #callbacks;
    #target = null;
    #root = null;
    #roots = [];
    #nodes = new Map();
    #sweepAt = 5000;
    #references = new WeakMap();
    #probes = new Set();
    #refreshing = new Map();
    #settling = new Map();
    #awaited = new Map();
    #mutationTimer = 0;
    #marked = new Set();
    #markTimer = 0;
    #loading = Promise.resolve();
    #loadSerial = 0;
    #revealSerial = 0;
    #listening = new WeakSet();
    #drag = null;

    constructor({ shell, undo, overlays, ...callbacks }) {
        this.#shell = shell;
        this.#undo = undo;
        this.#overlays = overlays;
        this.#callbacks = callbacks;
        this.tree = new Tree({
            label: "Page structure",
            rowHeight: 20,
            inset: 6,
            canExpand: item => this.#canExpand(item),
            loadChildren: item => this.#loadChildren(item),
            onLoadError: (item, error) => !isGone(error) && shell.notify("This element could not be opened"),
            hasClosingRow: item => item instanceof DomNode && item.isElement && !item.isVoid,
            renderRow: (content, item, state) => this.#renderRow(content, item, state),
            onSelect: (item, event) => this.#onSelect(item, event),
            onActivate: (item, event) => this.#onActivate(item, event),
            onHover: item => this.highlight(item instanceof DomNode ? item : null),
            onContextMenu: (event, item) => item instanceof DomNode && this.#showMenu(event, item),
            onKeyDown: (event, item) => item instanceof DomNode && this.#onKeyDown(event, item),
            onToggle: (item, expanded) => expanded && item.isStale && this.#refreshChildren(item),
        });
        this.element = this.tree.element;
        this.element.addEventListener("pointerdown", event => this.#startDrag(event));
        this.element.addEventListener("click", event => this.#onClick(event));
    }

    dispose() {
        clearTimeout(this.#mutationTimer);
        clearTimeout(this.#markTimer);
        this.#stopSettling();
        ++this.#loadSerial;
        this.#drag?.abort();
        this.tree.dispose();
    }

    get target() {
        return this.#target;
    }

    /** The selected node, or null. */
    get selected() {
        return this.tree.selected instanceof DomNode ? this.tree.selected : null;
    }

    /** Shows the document of a page. The old one stays until the new one is there. Resolves with whether it has one. */
    load(target) {
        this.#loading = this.#load(target);
        return this.#loading;
    }

    async #load(target) {
        const serial = ++this.#loadSerial;
        const isOver = () => serial !== this.#loadSerial || target.signal.aborted;
        const path = this.#target ? this.#pathTo(this.selected) : null;
        const isSamePage = this.#target?.url === target.url;
        let walker;
        let roots;
        try {
            walker = await target.walker();
            this.#listen(target);
            const reply = await target.request("walker", "children", { node: walker.root.actor });
            roots = reply.nodes ?? [];
        } catch {
            return isOver();
        }
        if (isOver()) return true;

        clearTimeout(this.#mutationTimer);
        this.#mutationTimer = 0;
        this.#stopSettling();
        this.#target = target;
        this.#nodes = new Map();
        this.#sweepAt = 5000;
        this.#refreshing.clear();
        this.#probes.clear();
        this.#marked.clear();
        this.#undo.clear();
        this.#root = this.#adopt(walker.root);
        this.#setRoots(roots.map(form => this.#adopt(form)));
        // The server tells of changes once, and then not again until somebody asks for them. It may have told already.
        this.#scheduleMutations(target);

        const html = this.#roots.find(node => node.isElement);
        if (!html) return true;
        await this.tree.expand(html);
        const body = this.tree.childrenOf(html)?.find(node => node.form.nodeName === "BODY") ?? html;
        await this.tree.expand(body);
        if (isOver()) return true;
        const node = (isSamePage && path && (await this.#nodeAt(path))) || body;
        if (isOver()) return true;
        if (this.selected === null) await this.tree.reveal(node, { align: node === body ? "nearest" : "center" });
        return true;
    }

    #listen(target) {
        if (this.#listening.has(target)) return;
        this.#listening.add(target);
        target.on("walker", "newMutations", () => this.#scheduleMutations(target)).catch(() => {});
        target.on("walker", "root-available", () => this.#callbacks.onRootChange(target)).catch(() => {});
    }

    /**
     * Selects a node that the server named, with the nodes above it that this may not know yet. Only the last one that
     * was asked for gets selected, and none once the user selects another.
     */
    async reveal({ node: form, newParents = [] }, { focus = false } = {}) {
        if (!form?.actor) return;
        const serial = ++this.#revealSerial;
        let loading;
        do await (loading = this.#loading);
        while (loading !== this.#loading);
        const target = this.#target;
        const isOver = () => serial !== this.#revealSerial || target !== this.#target || target.signal.aborted;
        if (!target || isOver()) return;
        for (const parent of newParents) this.#adopt(parent);
        const node = this.#adopt(form);
        const path = [];
        for (let next = node; next && next !== this.#root && !this.tree.has(next); next = this.#parentOf(next))
            path.unshift(next);
        for (const next of path) {
            const parent = this.#parentOf(next);
            if (!parent || parent === this.#root) break;
            await this.#showChild(parent, next, isOver);
            if (isOver()) return;
        }
        // Text that shows in the row of its element has no row of its own.
        const shown = this.tree.has(node) ? node : this.#parentOf(node);
        if (shown) await this.tree.reveal(shown, { align: "center", focus });
    }

    // Opens a node, and loads more of its children until the one is there.
    async #showChild(parent, child, isOver = () => false) {
        await this.tree.expand(parent);
        while (!this.tree.has(child) && !isOver()) {
            await this.#refreshChildren(parent);
            if (this.tree.has(child) || !this.#hasMore(parent)) return;
            parent.childLimit = this.#shownChildren(parent).length * 2;
        }
    }

    /** Selects a node that is in the tree. */
    select(node, { focus = false } = {}) {
        return this.tree.reveal(node, { focus });
    }

    highlight(node) {
        this.#target?.highlight(node && !node.isDocument ? node.actor : null);
    }

    nodeOf(actor) {
        return this.#nodes.get(actor) ?? null;
    }

    /** The nodes above one, from its parent up to the topmost one in the tree. */
    ancestorsOf(node) {
        const ancestors = [];
        for (let parent = this.tree.parentOf(node); parent; parent = this.tree.parentOf(parent)) ancestors.push(parent);
        return ancestors;
    }

    /** The node, or the one that the user's changes put in its place. */
    referenceTo(node) {
        let reference = this.#references.get(node);
        if (!reference) this.#references.set(node, (reference = new NodeReference(node)));
        return reference;
    }

    /** Draws a node again, when something that it shows comes from elsewhere. */
    refresh(node) {
        this.tree.refreshItem(node);
    }

    // --- Nodes

    #setRoots(roots) {
        this.#roots = roots;
        this.tree.setRoots(roots);
    }

    #siblingsOf(node) {
        const parent = this.tree.parentOf(node);
        return parent ? this.#shownChildren(parent) : this.#roots;
    }

    #shownChildren(node) {
        return (this.tree.childrenOf(node) ?? []).filter(child => child instanceof DomNode);
    }

    /** Whether the page has more children than the tree shows. */
    #hasMore(node) {
        return this.tree.childrenOf(node)?.at(-1) instanceof MoreRow;
    }

    #parentOf(node) {
        return this.tree.parentOf(node) ?? this.#nodes.get(node.form.parent) ?? null;
    }

    #adopt(form) {
        let node = this.#nodes.get(form.actor);
        if (node) node.form = form;
        else this.#nodes.set(form.actor, (node = new DomNode(form)));
        // A server that tells of the text spares a request for it.
        if (form.inlineTextChild) node.inlineText = this.#adopt(form.inlineTextChild);
        else if (form.numChildren !== 1) node.inlineText = null;
        return node;
    }

    // Nodes that left the page are dropped now and then.
    #sweep() {
        if (this.#nodes.size < this.#sweepAt) return;
        const isKept = node => this.tree.has(node) || node === this.#root;
        for (const [actor, node] of this.#nodes) {
            const parent = this.#nodes.get(node.form.parent);
            if (!isKept(node) && !(parent && isKept(parent))) this.#nodes.delete(actor);
        }
        this.#sweepAt = Math.max(5000, this.#nodes.size * 2);
    }

    #canExpand(item) {
        if (!(item instanceof DomNode) || !item.form.numChildren) return false;
        return item.inlineText === null || this.tree.isExpanded(item);
    }

    async #fetchChildren(node) {
        // A list that followed the page may have grown past its limit.
        const limit = Math.max(node.childLimit, this.#shownChildren(node).length);
        node.isStale = false;
        const { nodes = [], hasLast } = await this.#target.request("walker", "children", {
            node: node.actor,
            ...(Number.isFinite(limit) ? { maxNodes: limit } : {}),
        });
        const children = nodes.map(form => this.#adopt(form));
        return hasLast === false ? this.#withMoreRows(node, children, node.form.numChildren) : children;
    }

    // The children with the rows for the others of `count`, of which there is at least one.
    #withMoreRows(node, children, count) {
        const rest = Math.max(1, count - children.length);
        node.moreRows ??= [new MoreRow(node, { isAll: false }), new MoreRow(node, { isAll: true })];
        const [next, all] = node.moreRows;
        next.count = Math.min(rest, CHILDREN_AT_ONCE);
        all.count = count;
        for (const row of node.moreRows) this.tree.refreshItem(row);
        return rest > CHILDREN_AT_ONCE ? [...children, next, all] : [...children, next];
    }

    async #loadChildren(node) {
        const { fetched } = node;
        node.fetched = null;
        return fetched && !node.isStale ? fetched : this.#fetchChildren(node);
    }

    // Brings the children of a node up to date: with a patch, which is `{ addedIds, removed }`, only what that names.
    // Resolves once nothing is left to do, with what came meanwhile.
    #refreshChildren(node, patch = null) {
        const state = this.#refreshing.get(node) ?? { wantsAll: false, patches: [], done: null };
        if (patch) state.patches.push(patch);
        else state.wantsAll = true;
        if (!state.done) {
            this.#refreshing.set(node, state);
            state.done = this.#refresh(node, state);
        }
        return state.done;
    }

    async #refresh(node, state) {
        try {
            while (state.wantsAll || state.patches.length) {
                let children;
                if (state.wantsAll) {
                    // This has all that the patches so far would bring.
                    state.wantsAll = false;
                    state.patches = [];
                    children = await this.#fetchChildren(node);
                } else children = await this.#patchedChildren(node, state.patches.splice(0));
                if (node === this.#root) await this.#replaceRoots(children);
                else this.tree.setChildren(node, children);
            }
            this.#sweep();
        } catch (error) {
            if (!isGone(error)) node.isStale = true;
        } finally {
            if (this.#refreshing.get(node) === state) this.#refreshing.delete(node);
        }
    }

    // The children that are shown, without those that left and with those that came next to one that is shown.
    async #patchedChildren(node, patches) {
        const target = this.#target;
        const removed = new Set(patches.flatMap(patch => patch.removed));
        const ids = [...new Set(patches.flatMap(({ addedIds }) => addedIds))];
        node.isStale = false;
        const { places = [], count = node.form.numChildren } = ids.length
            ? await target.request("walker", "getChildPlaces", { node: node.actor, ids })
            : {};
        const following = new Map();
        for (const { node: form, previous, isFirst } of places) {
            const child = this.#adopt(form);
            // It may only have moved.
            removed.add(child.actor);
            if (isFirst || previous) following.set(isFirst ? null : previous, child);
        }
        const hadMore = this.#hasMore(node);
        const children = [];
        const append = first => {
            for (let child = first; child; child = following.get(child.actor)) children.push(child);
        };
        append(following.get(null));
        for (const child of this.#shownChildren(node)) if (!removed.has(child.actor)) append(child);

        clearTimeout(this.#settling.get(node));
        this.#settling.delete(node);
        if (children.length === count) return children;
        if (hadMore && children.length < count) return this.#withMoreRows(node, children, count);
        // Something else changed as well, as a pseudo-element, or the page has gone on.
        this.#settling.set(
            node,
            setTimeout(() => {
                this.#settling.delete(node);
                if (this.tree.isExpanded(node)) this.#refreshChildren(node);
                else node.isStale = true;
            }, SETTLING_TIME)
        );
        return children;
    }

    #stopSettling() {
        for (const timer of this.#settling.values()) clearTimeout(timer);
        this.#settling.clear();
    }

    async #replaceRoots(roots) {
        const current = this.#roots;
        if (roots.length === current.length && roots.every((node, index) => node === current[index])) return;
        const path = this.#pathTo(this.selected);
        this.#setRoots(roots);
        const html = roots.find(node => node.isElement);
        if (!html) return this.#callbacks.onSelect(null, null);
        await this.tree.expand(html);
        await this.tree.reveal((path && (await this.#nodeAt(path))) || html);
    }

    // Asks for the only child of an element, which goes into the element's row if it is text.
    #probe(node) {
        if (node.wasProbed || node.form.numChildren !== 1 || node.inlineText || this.tree.childrenOf(node)) return;
        node.wasProbed = true;
        this.#fetchChildren(node).then(
            children => {
                if (this.tree.childrenOf(node)) return;
                if (children.length === 1 && children[0].isText) node.inlineText = children[0];
                else node.fetched = children;
                this.tree.refreshItem(node);
            },
            () => {}
        );
    }

    // The way to a node, to find it again after the page loads again.
    #pathTo(node) {
        if (!node) return null;
        return [node, ...this.ancestorsOf(node)].reverse().map(step => ({
            name: step.form.nodeName,
            id: step.attribute("id"),
            index: this.#siblingsOf(step).indexOf(step),
        }));
    }

    async #nodeAt(path) {
        let siblings = this.#roots;
        let found = null;
        for (const { name, id, index } of path) {
            const isIt = node => node instanceof DomNode && node.form.nodeName === name;
            const next =
                (id && siblings.find(node => isIt(node) && node.attribute("id") === id)) ||
                (isIt(siblings[index]) ? siblings[index] : siblings.find(isIt));
            if (!next) break;
            found = next;
            if (!this.#canExpand(next)) break;
            await this.tree.expand(next);
            siblings = this.tree.childrenOf(next) ?? [];
        }
        return found;
    }

    /** A selector that finds an element in its document or shadow root. */
    selectorOf(node) {
        const parts = [];
        for (let step = node; step?.isElement; step = this.tree.parentOf(step)) {
            const id = step.attribute("id");
            if (id) {
                parts.unshift(`#${CSS.escape(id)}`);
                break;
            }
            const alike = this.#siblingsOf(step).filter(({ isElement, name }) => isElement && name === step.name);
            const place = alike.length > 1 ? `:nth-of-type(${alike.indexOf(step) + 1})` : "";
            parts.unshift(`${CSS.escape(step.name)}${place}`);
        }
        return parts.join(" > ");
    }

    // --- What the page changes

    #scheduleMutations(target) {
        // A page that is still on its way here has its changes asked for once it is there.
        if (this.#mutationTimer || target !== this.#target) return;
        // A frame would not come while the tools are out of sight, and the server would go on to collect changes.
        this.#mutationTimer = setTimeout(() => {
            // The next event may come together with the answer.
            this.#mutationTimer = 0;
            target.request("walker", "getMutations", { cleanup: true }).then(
                ({ mutations }) => target === this.#target && this.#applyMutations(mutations ?? []),
                () => {}
            );
        }, MUTATION_INTERVAL);
    }

    #applyMutations(mutations) {
        const { selected } = this;
        const styled = new Set(selected ? [selected, ...this.ancestorsOf(selected)] : []);
        const changed = new Set();
        let changesStyles = false;
        for (const mutation of mutations) {
            const node = this.#nodes.get(mutation.target);
            if (!node) continue;
            changed.add(node);
            if (styled.has(node)) changesStyles = true;
            if (mutation.type === "attributes") this.#setAttribute(node, mutation.attributeName, mutation.newValue);
            else if (mutation.type === "characterData") node.form.nodeValue = mutation.newValue ?? "";
            else if (mutation.type === "childList") this.#childrenChanged(node, mutation);
        }
        for (const node of changed) this.#mark(node);
        if (changesStyles) this.#callbacks.onStyleChange();
    }

    #childrenChanged(node, { numChildren, addedIds, removed }) {
        if (Number.isInteger(numChildren)) node.form.numChildren = numChildren;
        node.inlineText = null;
        node.fetched = null;
        node.wasProbed = false;
        delete node.form.inlineTextChild;
        node.isStale = true;
        this.#awaited.get(node)?.();
        if (node !== this.#root && !this.tree.isExpanded(node)) return;
        // A long list is too much to ask for with each change. Without the names of the nodes there is no other way.
        const isLong = this.#shownChildren(node).length > CHILDREN_AT_ONCE;
        const isNamed = Array.isArray(addedIds) && Array.isArray(removed) && addedIds.length + removed.length > 0;
        this.#refreshChildren(node, isLong && isNamed ? { addedIds, removed } : null);
    }

    #setAttribute(node, name, value) {
        const attributes = node.attributes.filter(attribute => attribute.name !== name);
        const index = node.attributes.findIndex(attribute => attribute.name === name);
        if (value !== null && value !== undefined)
            attributes.splice(index < 0 ? attributes.length : index, 0, { name, value: String(value) });
        node.form.attrs = attributes;
    }

    // Lets a row stand out for a moment after the page changed it.
    #mark(node) {
        const shown = node.isText && !this.tree.has(node) ? this.#nodes.get(node.form.parent) : node;
        if (!shown || !this.tree.has(shown)) return;
        shown.changedAt = performance.now();
        this.#marked.add(shown);
        this.tree.refreshItem(shown);
        this.#callbacks.onNodeChange(shown);
        if (!this.#markTimer) this.#markTimer = setTimeout(() => this.#unmark(), CHANGE_MARK_DURATION);
    }

    #unmark() {
        this.#markTimer = 0;
        const now = performance.now();
        for (const node of this.#marked) {
            if (now - node.changedAt < CHANGE_MARK_DURATION - 20) continue;
            this.#marked.delete(node);
            node.changedAt = -Infinity;
            this.tree.refreshItem(node);
        }
        if (this.#marked.size) this.#markTimer = setTimeout(() => this.#unmark(), CHANGE_MARK_DURATION / 2);
    }

    // --- Rows

    #renderRow(content, item, { expanded, closing }) {
        if (!(item instanceof DomNode)) {
            const count = item.count.toLocaleString();
            fill(content, text("show-more", item.isAll ? `Show all ${count}` : `Show ${count} more`));
            return "more";
        }
        if (closing) {
            fill(content, text("t", `</${item.name}>`));
            return "end";
        }
        if (item.isElement) fill(content, this.#tag(item, expanded));
        else if (item.isText) fill(content, part("text", condensedText(item.form.nodeValue)));
        else if (item.isComment)
            fill(content, text("d", "<!-- "), part("text", condensedText(item.form.nodeValue), "d"), text("d", " -->"));
        else if (item.isShadowRoot) {
            const mode = item.form.shadowRootMode;
            fill(content, text("d", `#shadow-root${mode ? ` (${mode})` : ""}`));
        } else fill(content, text("d", item.isDocument ? "#document" : item.name));
        const isHidden = item.isElement && item.form.isDisplayed === false;
        return `${isHidden ? "hidden-node" : ""} ${item.changedAt > 0 ? "changed" : ""}`;
    }

    #tag(node, expanded) {
        const { name } = node;
        const pieces = [text("t", "<"), part("tag", name, "t")];
        for (const attribute of node.attributes) {
            const value = truncated(attribute.value, MAXIMUM_ATTRIBUTE_LENGTH);
            const mark = value.includes('"') && !value.includes("'") ? "'" : '"';
            pieces.push(
                " ",
                element(
                    "span",
                    { "data-part": "attribute", "data-name": attribute.name },
                    text("a", attribute.name),
                    attribute.value !== "" && ["=", text("s", `${mark}${value}${mark}`)]
                )
            );
        }
        pieces.push(part("end", ">", "t"));
        if (!expanded) {
            if (node.inlineText) {
                pieces.push(part("text", condensedText(node.inlineText.form.nodeValue)), text("t", `</${name}>`));
            } else if (node.form.numChildren) {
                this.#probe(node);
                pieces.push(text("d", "…"), !node.isVoid && text("t", `</${name}>`));
            } else if (!node.isVoid) pieces.push(text("t", `</${name}>`));
        }
        pieces.push(this.#badges(node));
        return pieces;
    }

    #badges(node) {
        const badges = [];
        const kind = node.layoutKind;
        if (kind) {
            const isOn = this.#overlays.isOn(node.actor);
            badges.push(
                element(
                    "button",
                    {
                        type: "button",
                        class: "pill",
                        tabindex: "-1",
                        "data-overlay": kind,
                        "aria-pressed": String(isOn),
                        "data-tooltip": `${isOn ? "Hide" : "Show"} ${kind} lines`,
                    },
                    kind
                )
            );
        }
        if (node.form.isScrollable) badges.push(element("span", { class: "pill quiet" }, "scroll"));
        if (node.form.nodeName === "IFRAME" && !node.form.numChildren && node.attribute("src"))
            badges.push(element("span", { class: "note" }, "runs in another process"));
        return badges;
    }

    #onClick(event) {
        const item = this.tree.itemAt(this.tree.list.indexOf(event.target));
        if (item instanceof MoreRow) return this.#showMore(item);
        const button = event.target.closest?.("[data-overlay]");
        if (button && item instanceof DomNode) this.#overlays.toggle(item.actor, button.dataset.overlay);
    }

    async #showMore({ parent, isAll }) {
        const count = this.#shownChildren(parent).length;
        parent.childLimit = isAll ? Infinity : count + CHILDREN_AT_ONCE;
        const serial = this.#revealSerial;
        await this.#refreshChildren(parent);
        const first = this.#shownChildren(parent)[count];
        if (first && serial === this.#revealSerial) this.tree.select(first);
    }

    #onSelect(item, event) {
        if (event) ++this.#revealSerial;
        this.#callbacks.onSelect(item instanceof DomNode ? item : null, event);
    }

    #onActivate(item, event) {
        if (item instanceof MoreRow && event.type === "keydown") return this.#showMore(item);
        if (!(item instanceof DomNode)) return;
        const anchor = event.target.closest?.("[data-part]");
        if (event.type === "dblclick" && anchor && this.#canEdit(item)) {
            if (anchor.dataset.part === "attribute") return this.#editAttribute(item, anchor.dataset.name);
            if (anchor.dataset.part === "tag") return this.#editTagName(item);
            if (anchor.dataset.part === "text") return this.#editText(item);
            if (anchor.dataset.part === "end" && item.isElement) return this.#editAttribute(item, null);
        }
        if (event.type === "keydown" && this.#canEdit(item)) {
            if (item.isElement) this.#editAttribute(item, item.attributes[0]?.name ?? null);
            else this.#editText(item);
            return;
        }
        this.tree.toggle(item);
    }

    #onKeyDown(event, node) {
        const isPlain = !event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey;
        if (isPlain && (event.key === "Delete" || event.key === "Backspace")) this.#remove(node);
        else if (isPlain && event.key === "F2") this.#editHTML(node);
        else if (hasCommandKey(event) && event.key.toLowerCase() === "c") this.#copyHTML(node);
        else if (event.altKey && !event.ctrlKey && !event.metaKey && event.key === "ArrowUp") this.#moveBy(node, -1);
        else if (event.altKey && !event.ctrlKey && !event.metaKey && event.key === "ArrowDown") this.#moveBy(node, 1);
        else return false;
        return true;
    }

    #showMenu(event, node) {
        const anchor = event.target.closest?.("[data-part]");
        const attribute = anchor?.dataset.part === "attribute" ? anchor.dataset.name : null;
        const canEdit = this.#canEdit(node);
        const canReplace = canEdit && this.#canReplace(node);
        const link = attribute && this.#linkOf(node, attribute);
        showContextMenu(event, [
            link && { label: "Open in new tab", action: () => this.#shell.openURL(link) },
            link && { label: "Copy link", action: () => this.#shell.copy(link) },
            null,
            canEdit && attribute && { label: "Edit attribute", action: () => this.#editAttribute(node, attribute) },
            canEdit && node.isElement && { label: "Add attribute", action: () => this.#editAttribute(node, null) },
            canEdit && !node.isElement && { label: "Edit text", action: () => this.#editText(node) },
            canReplace &&
                node.isElement && { label: "Edit as HTML", shortcut: "F2", action: () => this.#editHTML(node) },
            canReplace && { label: "Duplicate", action: () => this.#duplicate(node) },
            canReplace && { label: "Delete", shortcut: isMac ? "⌫" : "Del", action: () => this.#remove(node) },
            null,
            (node.isElement || node.isText || node.isComment) && {
                label: node.isElement ? "Copy HTML" : "Copy text",
                shortcut: shortcutText("C"),
                action: () => this.#copyHTML(node),
            },
            node.isElement && { label: "Copy selector", action: () => this.#shell.copy(this.selectorOf(node)) },
            null,
            this.#canExpand(node) && { label: "Expand all", action: () => this.tree.expand(node, { deep: true }) },
            this.tree.isExpanded(node) && { label: "Collapse", action: () => this.tree.collapse(node) },
        ]);
    }

    #linkOf(node, name) {
        if (!LINK_ATTRIBUTES.has(name)) return null;
        const url = URL.parse(node.attribute(name) ?? "", node.form.baseURI || undefined);
        return url && /^https?:$/.test(url.protocol) ? url.href : null;
    }

    async #copyHTML(node) {
        if (!node.isElement && !node.isText && !node.isComment) return;
        try {
            await this.#shell.copy(node.isElement ? await this.#outerHTML(node) : (node.form.nodeValue ?? ""));
        } catch (error) {
            this.#report(error, "This could not be copied");
        }
    }

    // --- What the user changes

    #canEdit(node) {
        return node.isElement || node.isText || node.isComment;
    }

    // The document's own element can only be changed in place.
    #canReplace(node) {
        return this.tree.parentOf(node) !== null;
    }

    #report(error, message = "This could not be changed") {
        if (!isGone(error)) this.#shell.notify(message);
    }

    #perform(change) {
        return this.#undo.perform(change).catch(error => this.#report(error));
    }

    async #outerHTML(node) {
        const { value } = await this.#target.request("walker", "outerHTML", { node: node.actor });
        return String(value ?? "");
    }

    #edit(node, partName, attributeName, options) {
        const index = this.tree.indexOf(node);
        const row = this.tree.list.rowElement(index);
        const anchors = [...(row?.querySelectorAll(`[data-part="${partName}"]`) ?? [])];
        const anchor = attributeName ? anchors.find(({ dataset }) => dataset.name === attributeName) : anchors[0];
        if (!anchor) return null;
        const handle = editInline(anchor, options);
        this.tree.list.attachEditor(index, handle);
        return handle;
    }

    /** Edits an attribute, or adds one for null. */
    #editAttribute(node, name) {
        const attribute = node.attributes.find(attribute => attribute.name === name) ?? null;
        const names = node.attributes.map(attribute => attribute.name);
        const before = attribute ? quotedAttribute(attribute) : "";
        const handle = this.#edit(node, attribute ? "attribute" : "end", attribute?.name, {
            value: before,
            label: attribute ? "Attribute" : "New attribute",
            multiline: hasLineBreak(before),
            commit: (value, { move, changed }) => {
                if (changed) {
                    const attributes = parseAttributes(value);
                    const changes = attributes.map(({ name, value }) => ({
                        attributeName: node.isHTML ? name.toLowerCase() : name,
                        newValue: value,
                    }));
                    if (attribute && !changes.some(({ attributeName }) => attributeName === attribute.name))
                        changes.unshift({ attributeName: attribute.name });
                    if (changes.length) this.changeAttributes(node, changes);
                }
                if (move !== "next" && move !== "previous") return;
                const position = attribute ? names.indexOf(attribute.name) : names.length;
                const next = names[position + (move === "next" ? 1 : -1)];
                if (next === undefined && (move === "previous" || !attribute)) return;
                // The row shows the change in the next frame.
                requestAnimationFrame(() => requestAnimationFrame(() => this.#editAttribute(node, next ?? null)));
            },
        });
        if (handle && !attribute) handle.element.placeholder = 'name="value"';
    }

    /** Sets attributes, and removes those without a new value. */
    changeAttributes(node, changes) {
        changes = changes.filter(({ attributeName, newValue = null }) => newValue !== node.attribute(attributeName));
        if (changes.length === 0) return;
        const reference = this.referenceTo(node);
        const before = changes.map(({ attributeName }) => {
            const value = node.attribute(attributeName);
            return value === null ? { attributeName } : { attributeName, newValue: value };
        });
        const set = modifications => async () => {
            const current = reference.node;
            await this.#target.requestActor(current.actor, "modifyAttributes", { modifications });
            // The page tells of it as well, but this is there at once.
            for (const { attributeName, newValue } of modifications)
                this.#setAttribute(current, attributeName, newValue);
            this.#mark(current);
            if (current === this.selected) this.#callbacks.onStyleChange();
        };
        return this.#perform({ apply: set(changes), revert: set(before) });
    }

    #editText(node) {
        const content = node.isElement ? node.inlineText : node;
        if (!content) return;
        const before = content.form.nodeValue ?? "";
        // The space around it, which the row does not show, stays as it is.
        const [, start, shown, end] = /^(\s*)([^]*?)(\s*)$/.exec(before);
        this.#edit(node, "text", null, {
            value: shown,
            label: "Text",
            multiline: hasLineBreak(shown),
            commit: (value, { changed }) => {
                if (!changed) return;
                const reference = this.referenceTo(content);
                const set = value => async () => {
                    const current = reference.node;
                    await this.#target.requestActor(current.actor, "setNodeValue", { value });
                    current.form.nodeValue = value;
                    this.#mark(current);
                };
                this.#perform({ apply: set(start + value + end), revert: set(before) });
            },
        });
    }

    #editTagName(node) {
        if (!this.#canReplace(node)) return;
        const before = node.name;
        this.#edit(node, "tag", null, {
            value: before,
            label: "Tag name",
            commit: (value, { changed }) => {
                const name = value.trim();
                if (!changed || name === before) return;
                if (!/^[a-z][^\s/>\0]*$/i.test(name)) return this.#shell.notify("Not a valid tag name");
                const reference = this.referenceTo(node);
                const set = tagName => async () => {
                    const { added } = await this.#changeChildren(reference.node, () =>
                        this.#target.request("walker", "editTagName", { node: reference.node.actor, tagName })
                    );
                    this.#putInPlace(reference, added[0]);
                };
                this.#perform({ apply: set(name), revert: set(before) });
            },
        });
    }

    async #editHTML(node) {
        if (!node.isElement || !this.#canReplace(node)) return;
        let before;
        try {
            before = await this.#outerHTML(node);
        } catch (error) {
            return this.#report(error);
        }
        if (before.length > MAXIMUM_EDITED_HTML_LENGTH) return this.#shell.notify("This element is too large to edit");
        const handle = this.#edit(node, "tag", null, {
            value: before,
            label: "HTML",
            multiline: true,
            select: "end",
            commit: (value, { changed }) => changed && this.#setHTML(node, value, before),
        });
        if (!handle) return;
        handle.element.classList.add("html-editor");
        handle.element.style.minWidth = `min(560px, ${handle.element.style.maxWidth})`;
        handle.element.scrollTop = 0;
        handle.element.setSelectionRange(0, 0);
    }

    #setHTML(node, html, before) {
        const reference = this.referenceTo(node);
        let added = [];
        let parent;
        let next;
        return this.#perform({
            apply: async () => {
                const { node: current } = reference;
                parent = this.referenceTo(this.tree.parentOf(current));
                next = await this.#nextReference(current);
                const nodes = await this.#insertNodes(parent.node, next, { html }, current);
                const first =
                    nodes.find(({ form }) => form.nodeName === current.form.nodeName) ??
                    nodes.find(({ isElement }) => isElement) ??
                    nodes[0];
                if (first) {
                    this.#putInPlace(reference, first);
                    await this.#selectChild(parent.node, first);
                }
                added = nodes.map(node => this.referenceTo(node));
            },
            revert: async () => {
                const [first, ...others] = added;
                for (const { node } of others) await this.#removeNode(node);
                const nodes = await this.#insertNodes(parent.node, next, { html: before }, first?.node);
                this.#putInPlace(reference, nodes[0]);
                await this.#selectChild(parent.node, nodes[0]);
            },
        });
    }

    #remove(node) {
        if (!this.#canEdit(node) || !this.#canReplace(node)) return;
        const siblings = this.#siblingsOf(node);
        const index = siblings.indexOf(node);
        const successor = siblings[index + 1] ?? siblings[index - 1] ?? this.tree.parentOf(node);
        const reference = this.referenceTo(node);
        let content;
        let parent;
        let next;
        return this.#perform({
            apply: async () => {
                const { node: current } = reference;
                if (current.isElement) content = { html: await this.#outerHTML(current) };
                else content = { [current.isText ? "text" : "comment"]: current.form.nodeValue ?? "" };
                parent = this.referenceTo(this.tree.parentOf(current));
                next = await this.#nextReference(current);
                const isSelected = this.selected === current;
                await this.#removeNode(current);
                if (isSelected && this.tree.has(successor)) this.tree.select(successor);
            },
            revert: async () => {
                const nodes = await this.#insertNodes(parent.node, next, content);
                this.#putInPlace(reference, nodes[0]);
                await this.#selectChild(parent.node, nodes[0]);
            },
        });
    }

    #duplicate(node) {
        const reference = this.referenceTo(node);
        let copy = null;
        return this.#perform({
            apply: async () => {
                const { node: current } = reference;
                await this.#target.request("walker", "duplicateNode", { node: current.actor });
                const { node: form } = await this.#target.request("walker", "nextSibling", { node: current.actor });
                if (!form) throw new Error("The page did not add a copy");
                const added = this.#adopt(form);
                if (copy) this.#putInPlace(copy, added);
                else copy = this.referenceTo(added);
                const parent = this.tree.parentOf(current);
                await this.#refreshChildren(parent);
                await this.#selectChild(parent, added);
            },
            revert: async () => {
                await this.#removeNode(copy.node);
                if (this.tree.has(reference.node)) this.tree.select(reference.node);
            },
        });
    }

    async #moveBy(node, step) {
        if (!this.#canEdit(node) || !this.#canReplace(node)) return;
        const siblings = this.#siblingsOf(node).filter(sibling => this.#canEdit(sibling));
        const index = siblings.indexOf(node);
        try {
            let next = siblings[index - 1] ?? null;
            if (step > 0) {
                const following = await this.#nextReference(node);
                next = following && ((await this.#nextReference(following.node))?.node ?? null);
                if (!following) return;
            } else if (!next) return;
            await this.#move(node, this.tree.parentOf(node), next);
        } catch (error) {
            this.#report(error);
        }
    }

    #move(node, parent, next) {
        const reference = this.referenceTo(node);
        const to = { parent: this.referenceTo(parent), next: next && this.referenceTo(next) };
        let from;
        const go = async ({ parent, next }) => {
            const { node } = reference;
            const previous = this.tree.parentOf(node);
            const isSelected = this.selected === node;
            await this.#target.request("walker", "insertBefore", {
                node: node.actor,
                parent: parent.node.actor,
                ...((await this.#isInPage(next)) ? { sibling: next.node.actor } : {}),
            });
            if (previous && previous !== parent.node) await this.#refreshChildren(previous);
            await this.tree.expand(parent.node);
            await this.#refreshChildren(parent.node);
            // It may be further down than the tree shows.
            await this.#showChild(parent.node, node);
            if (isSelected) this.tree.select(node);
        };
        return this.#perform({
            apply: async () => {
                from = {
                    parent: this.referenceTo(this.tree.parentOf(reference.node)),
                    next: await this.#nextReference(reference.node),
                };
                await go(to);
            },
            revert: () => go(from),
        });
    }

    async #removeNode(node) {
        const parent = this.tree.parentOf(node);
        await this.#target.request("walker", "removeNode", { node: node.actor });
        if (parent) await this.#refreshChildren(parent);
    }

    // Whether the page still has the node of a reference, which the tree may not show.
    async #isInPage(reference) {
        if (!reference) return false;
        if (this.tree.has(reference.node)) return true;
        const { attached } = await this.#target.request("walker", "isInDOMTree", { node: reference.node.actor });
        return Boolean(attached);
    }

    // Makes a change to the siblings of a node, and tells which ones are new.
    async #changeChildren(node, change) {
        const isSelected = this.selected === node;
        const added = await this.#addedTo(this.tree.parentOf(node), change);
        if (isSelected && !this.tree.has(node) && added[0]) this.tree.select(added[0]);
        return { added };
    }

    // Makes a change that gives a node more children, and finds them. The answer may come before the server itself
    // knows of the new children, which it tells of in a moment then.
    async #addedTo(parent, change) {
        const before = new Set(this.tree.childrenOf(parent));
        const isTold = new Promise(resolve => this.#awaited.set(parent, resolve));
        const find = async () => {
            await this.#refreshChildren(parent);
            const children = this.tree.childrenOf(parent) ?? [];
            return children.filter(child => child instanceof DomNode && !before.has(child));
        };
        try {
            await change();
            const added = await find();
            if (added.length) return added;
            await Promise.race([isTold, new Promise(resolve => setTimeout(resolve, LONGEST_WAIT))]);
            return await find();
        } finally {
            this.#awaited.delete(parent);
        }
    }

    // Puts `{ html }`, `{ text }` or `{ comment }` before a node, at the end, or in place of a node. Resolves with the
    // new nodes.
    async #insertNodes(parent, next, content, replaced = null) {
        const { nodes = [] } = await this.#target.request("walker", "insertNodes", {
            parent: parent.actor,
            ...content,
            ...(replaced ? { replaced: replaced.actor } : {}),
            ...(!replaced && (await this.#isInPage(next)) ? { sibling: next.node.actor } : {}),
        });
        const added = nodes.map(form => this.#adopt(form));
        await this.#refreshChildren(parent);
        return added;
    }

    async #selectChild(parent, child) {
        await this.#showChild(parent, child);
        this.tree.select(child);
    }

    // What the page has after a node, which the tree may not show. What the browser adds itself does not count.
    async #nextReference(node) {
        const parent = this.tree.parentOf(node);
        const children = parent ? this.tree.childrenOf(parent) : [];
        let next = children[children.indexOf(node) + 1] ?? null;
        if (!parent || next instanceof MoreRow) {
            const { node: form } = await this.#target.request("walker", "nextSibling", { node: node.actor });
            next = form && this.#adopt(form);
        }
        return next && this.#canEdit(next) ? this.referenceTo(next) : null;
    }

    #putInPlace(reference, node) {
        if (!node) throw new Error("The page has nothing in the node's place");
        reference.node = node;
        this.#references.set(node, reference);
    }

    // --- Moving a node with the pointer

    #startDrag(event) {
        if (event.button !== 0 || event.target.closest("button, input, textarea, .twisty")) return;
        const node = this.tree.itemAt(this.tree.list.indexOf(event.target));
        if (!(node instanceof DomNode) || !this.#canEdit(node) || !this.#canReplace(node)) return;
        this.#drag?.abort();
        const controller = new AbortController();
        this.#drag = controller;
        const options = { signal: controller.signal };
        const line = element("div", { class: "drop-line", hidden: true });
        let isMoving = false;
        let place = null;
        const end = () => {
            controller.abort();
            line.remove();
            this.element.classList.remove("dragging");
        };
        addEventListener(
            "pointermove",
            moveEvent => {
                if (!isMoving) {
                    const distance = Math.hypot(moveEvent.clientX - event.clientX, moveEvent.clientY - event.clientY);
                    if (distance < DRAG_THRESHOLD) return;
                    isMoving = true;
                    this.element.setPointerCapture(event.pointerId);
                    this.element.classList.add("dragging");
                    this.element.querySelector(".scroll-content").append(line);
                }
                this.#scrollWhileDragging(moveEvent.clientY);
                place = this.#dropPlace(node, moveEvent.clientY, line);
                line.hidden = place === null;
            },
            options
        );
        addEventListener(
            "pointerup",
            () => {
                end();
                if (place) this.#drop(node, place);
            },
            options
        );
        addEventListener("pointercancel", end, options);
        addEventListener(
            "keydown",
            keyEvent => {
                if (!isMoving || keyEvent.key !== "Escape") return;
                keyEvent.preventDefault();
                keyEvent.stopPropagation();
                end();
            },
            { ...options, capture: true }
        );
    }

    async #drop(node, { parent, next, previous }) {
        try {
            if (previous) next = (await this.#nextReference(previous))?.node ?? null;
            if (next !== node && previous !== node) await this.#move(node, parent, next);
        } catch (error) {
            this.#report(error);
        }
    }

    #scrollWhileDragging(clientY) {
        const { top, bottom } = this.element.getBoundingClientRect();
        const { rowHeight } = this.tree.list;
        if (clientY < top + rowHeight) this.element.scrollTop -= rowHeight;
        else if (clientY > bottom - rowHeight) this.element.scrollTop += rowHeight;
    }

    // Where a dragged node would go, or null: the parent and the node that it would come before, or `previous` when that
    // one is not shown.
    #dropPlace(node, clientY, line) {
        const { list } = this.tree;
        const index = Math.max(0, Math.min(list.indexAt(clientY), this.tree.rowCount - 1));
        const row = list.rowElement(index);
        const item = this.tree.itemAt(index);
        if (!row || !(item instanceof DomNode)) return null;
        const rect = row.getBoundingClientRect();
        const isBelow = clientY > rect.top + rect.height / 2;
        const isClosing = row.classList.contains("end");
        let parent = this.tree.parentOf(item);
        let next = item;
        let previous = null;
        let depth = this.ancestorsOf(item).length;
        if (isClosing ? !isBelow : isBelow && this.tree.isExpanded(item)) {
            parent = item;
            next = isClosing ? null : this.tree.childrenOf(item)[0];
            ++depth;
        } else if (isBelow) {
            const siblings = (parent && this.tree.childrenOf(parent)) ?? [];
            next = siblings[siblings.indexOf(item) + 1] ?? null;
            if (next instanceof MoreRow) previous = item;
        }
        if (!(next instanceof DomNode)) next = null;
        if (!parent?.isElement || parent === node || this.ancestorsOf(parent).includes(node)) return null;
        // What the browser adds to an element has a fixed place.
        if (next && !this.#canEdit(next)) return null;
        const content = row.parentElement.getBoundingClientRect();
        line.style.top = `${(isBelow ? rect.bottom : rect.top) - content.top}px`;
        line.style.left = `${depth * 14 + 24}px`;
        return { parent, next, previous };
    }
}

function part(name, content, className = null) {
    return element("span", { class: className, "data-part": name }, content);
}

function condensedText(content) {
    return truncated(condensed(content ?? ""), MAXIMUM_TEXT_LENGTH);
}
