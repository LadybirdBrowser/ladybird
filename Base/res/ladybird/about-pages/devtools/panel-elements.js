/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The Elements panel: the tree, the rules of the selected element, and its box and computed values next to them, or in
// a tab of the same area when there is less space.

import {
    FilterField,
    SplitView,
    TabBar,
    element,
    emptyState,
    fill,
    hasCommandKey,
    isMac,
    loadStyleSheet,
    shortcutText,
    text,
    toolButton,
} from "./dom.js";
import { ComputedPane, Overlays } from "./panel-elements-layout.js";
import { StylesPane } from "./panel-elements-styles.js";
import { DomTree } from "./panel-elements-tree.js";
import { isGone } from "./protocol.js";
import { UndoStack } from "./undo.js";

const WIDTH_FOR_THREE_AREAS = 940;
const WIDTH_FOR_TWO_AREAS = 620;
// A page may change the selected element in every frame.
const STYLE_REFRESH_INTERVAL = 250;
// A search goes through the whole page, which is not worth it for each letter.
const SEARCH_DELAY = 120;

export async function create(shell) {
    await loadStyleSheet(new URL("panel-elements.css", import.meta.url));
    return new ElementsPanel(shell);
}

/** Finds elements by selector, and by text where the server can. */
class NodeSearch {
    #shell;
    #tree;
    #query = "";
    #serial = 0;
    #timer = 0;
    #index = -1;
    #list = null;
    #canListAll = true;

    constructor({ shell, tree }) {
        this.#shell = shell;
        this.#tree = tree;
        this.field = new FilterField({ label: "Find an element", onChange: () => this.#schedule() });
        this.previousButton = toolButton({ label: "Previous", icon: "chevron", onClick: () => this.#go(-1) });
        this.nextButton = toolButton({ label: "Next", icon: "chevron", onClick: () => this.#go(1) });
        this.previousButton.classList.add("up");
        this.nextButton.classList.add("down");
        this.element = element(
            "div",
            { class: "subbar search-bar", role: "search", hidden: true },
            this.field.element,
            this.previousButton,
            this.nextButton,
            toolButton({ label: "Close", icon: "close", onClick: () => this.close() })
        );
        // Ahead of the field, where the first press of Escape would only empty it.
        this.element.addEventListener(
            "keydown",
            event => {
                if (event.key === "Enter" && event.target === this.field.input) this.#go(event.shiftKey ? -1 : 1);
                else if (event.key === "Escape") this.close();
                else return;
                event.preventDefault();
                event.stopPropagation();
            },
            { capture: true }
        );
        this.#updateButtons();
    }

    open() {
        this.element.hidden = false;
        this.field.focus();
    }

    close() {
        this.element.hidden = true;
        this.#tree.tree.focus();
    }

    /** Forgets the results, which are nodes of a page that went away. */
    reset() {
        clearTimeout(this.#timer);
        ++this.#serial;
        this.#list = null;
        this.#index = -1;
        this.#query = "";
        this.field.status.textContent = "";
        this.#updateButtons();
    }

    dispose() {
        clearTimeout(this.#timer);
    }

    #schedule() {
        clearTimeout(this.#timer);
        this.#timer = setTimeout(() => this.#find(this.field.value), SEARCH_DELAY);
    }

    async #find(value) {
        clearTimeout(this.#timer);
        const query = value.trim();
        const serial = ++this.#serial;
        this.#release();
        this.#query = query;
        this.#index = -1;
        this.field.status.textContent = "";
        this.#updateButtons();
        if (query === "") return;
        const { target } = this.#tree;
        if (!target) return;
        try {
            const list = this.#canListAll ? await this.#listAll(target, query) : null;
            if (serial !== this.#serial) {
                if (list) target.release([list.actor]);
                return;
            }
            if (list) {
                this.#list = { ...list, target };
                if (list.length) await this.#go(1);
                else this.field.status.textContent = "No matches";
            } else {
                const { root } = await target.walker();
                const found = await target.request("walker", "querySelector", { node: root.actor, selector: query });
                if (serial !== this.#serial) return;
                if (found.node) await this.#tree.reveal(found);
                else this.field.status.textContent = "No matches";
            }
        } catch (error) {
            // Most selectors are none yet while the user still types.
            if (serial === this.#serial && !isGone(error)) this.field.status.textContent = "No matches";
        }
        this.#updateButtons();
    }

    async #listAll(target, query) {
        try {
            const { list } = await target.request("walker", "search", { query });
            return list?.list ?? null;
        } catch (error) {
            if (error.code !== "unrecognizedPacketType") throw error;
            this.#canListAll = false;
            return null;
        }
    }

    async #go(step) {
        if (this.field.value.trim() !== this.#query) return this.#find(this.field.value);
        const list = this.#list;
        if (!list?.length) return;
        const serial = this.#serial;
        this.#index = (this.#index + step + list.length) % list.length;
        const index = this.#index;
        this.field.status.textContent = `${index + 1} of ${list.length}`;
        try {
            const reply = await list.target.requestActor(list.actor, "item", { item: index });
            if (serial === this.#serial && index === this.#index && reply.node) await this.#tree.reveal(reply);
        } catch (error) {
            if (!isGone(error)) this.#shell.notify("This element is no longer in the page");
        }
    }

    #release() {
        if (this.#list) this.#list.target.release([this.#list.actor]);
        this.#list = null;
    }

    #updateButtons() {
        const hasSeveral = (this.#list?.length ?? 0) > 1;
        this.previousButton.hidden = !hasSeveral;
        this.nextButton.hidden = !hasSeveral;
    }
}

class ElementsPanel {
    #shell;
    #observer;
    #split = null;
    #arrangement = null;
    #tabs;
    #isComputedSelected = false;
    #styleTimer = 0;
    #lastStyleRefresh = 0;
    #crumbs;

    constructor(shell) {
        this.#shell = shell;
        this.undo = new UndoStack(() => shell.notify("This change could not be undone"));
        this.overlays = new Overlays({
            onChange: actor => {
                const node = this.tree.nodeOf(actor);
                if (node) this.tree.refresh(node);
                this.computed.updateOverlay();
            },
            onError: () => shell.notify("The lines could not be shown"),
        });
        this.tree = new DomTree({
            shell,
            undo: this.undo,
            overlays: this.overlays,
            onSelect: node => this.#onSelect(node),
            onNodeChange: node => this.#onNodeChange(node),
            onStyleChange: () => this.#scheduleStyles(),
            onRootChange: target => target === this.#shell.target && this.onTarget(target),
        });
        const onHover = node => this.tree.highlight(node);
        this.styles = new StylesPane({
            shell,
            undo: this.undo,
            tree: this.tree,
            onWinners: winners => this.computed.setWinners(winners),
            onEdit: () => this.#showComputed(),
            onHover,
        });
        this.computed = new ComputedPane({
            shell,
            overlays: this.overlays,
            onReveal: name => {
                this.#selectSide("styles");
                this.styles.reveal(name);
            },
            onHover,
        });
        this.search = new NodeSearch({ shell, tree: this.tree });

        this.#crumbs = element("div", { class: "crumbs", role: "navigation", "aria-label": "Selected element" });
        this.#crumbs.addEventListener("click", event => {
            const node = this.#crumbAt(event);
            if (node) this.tree.select(node);
        });
        this.#crumbs.addEventListener("pointerover", event => onHover(this.#crumbAt(event)));
        this.#crumbs.addEventListener("pointerleave", () => onHover(null));
        this.treeHost = element("div", { class: "tree-host" }, this.tree.element);
        this.treeArea = element(
            "div",
            { class: "tree-area" },
            this.search.element,
            this.treeHost,
            element(
                "div",
                { class: "crumb-bar" },
                this.#crumbs,
                toolButton({ label: "Show its layer", icon: "layers", onClick: () => this.#showLayer() }),
                toolButton({
                    label: `Find an element (${shortcutText("F")})`,
                    icon: "search",
                    onClick: () => this.find(),
                })
            )
        );

        this.#tabs = new TabBar({
            label: "Element",
            tabs: [
                { id: "styles", label: "Styles" },
                { id: "computed", label: "Computed" },
            ],
            selected: "styles",
            onSelect: id => this.#selectSide(id),
        });
        this.sideBar = element(
            "div",
            { class: "subbar side-bar" },
            this.#tabs.element,
            this.styles.filter.element,
            this.styles.addButton
        );
        this.sideContent = element("div", { class: "side-content" }, this.styles.element);
        this.side = element("div", { class: "side-area" }, this.sideBar, this.sideContent);
        this.computedArea = element("div", { class: "side-content" });

        this.element = element("div", { class: "elements-panel" });
        this.element.addEventListener("keydown", event => this.#onKeyDown(event));
        // The size of the page and what the pointer is over may have changed its styles meanwhile.
        this.element.addEventListener("pointerenter", () => this.#scheduleStyles());
        this.#observer = new ResizeObserver(entries => this.#arrange(entries.at(-1).contentRect.width));
        this.#observer.observe(this.element);
        this.#arrange(WIDTH_FOR_THREE_AREAS);
    }

    async onTarget(target) {
        this.overlays.setTarget(target);
        this.search.reset();
        this.styles.setTarget(target);
        this.computed.setTarget(target);
        const isLoaded = await this.tree.load(target);
        if (target !== this.#shell.target) return;
        this.treeArea.classList.toggle("unavailable", !isLoaded);
        if (isLoaded) {
            if (!this.tree.element.isConnected) fill(this.treeHost, this.tree.element);
            return;
        }
        this.#onSelect(null);
        fill(
            this.treeHost,
            emptyState("This page cannot be inspected", { label: "Try again", onClick: () => this.onTarget(target) })
        );
    }

    show() {
        this.#scheduleStyles();
    }

    hide() {
        this.tree.highlight(null);
    }

    reveal(details) {
        return this.tree.reveal(details, { focus: true });
    }

    find() {
        if (!this.treeArea.classList.contains("unavailable")) this.search.open();
    }

    dispose() {
        this.#observer.disconnect();
        this.#split?.dispose();
        this.#tabs.dispose();
        this.tree.dispose();
        this.search.dispose();
        clearTimeout(this.#styleTimer);
    }

    // --- Areas

    #arrange(width) {
        if (width === 0) return;
        const arrangement = width >= WIDTH_FOR_THREE_AREAS ? "three" : "two";
        if (arrangement === this.#arrangement) return;
        this.#arrangement = arrangement;
        const hasThree = arrangement === "three";
        this.#split?.dispose();
        this.#split = new SplitView({
            id: `elements.${arrangement}`,
            settings: this.#shell.settings,
            stackBelow: WIDTH_FOR_TWO_AREAS,
            panes: [
                { element: this.treeArea, flexible: true, minimum: 160 },
                { element: this.side, label: "styles", size: 330, minimum: 200 },
                ...(hasThree ? [{ element: this.computedArea, label: "computed", size: 284, minimum: 190 }] : []),
            ],
        });
        fill(this.element, this.#split.element);
        this.#placeSides();
    }

    #placeSides() {
        const hasThree = this.#arrangement === "three";
        const showsComputed = !hasThree && this.#isComputedSelected;
        this.#tabs.element.hidden = hasThree;
        this.styles.filter.element.hidden = showsComputed;
        this.sideBar.classList.toggle("without-filter", showsComputed);
        this.styles.element.hidden = showsComputed;
        const host = hasThree ? this.computedArea : this.sideContent;
        if (this.computedHost !== host) {
            this.computedHost = host;
            host.append(this.computed.element);
        }
        this.computed.element.classList.toggle("out", !hasThree && !showsComputed);
    }

    #selectSide(id) {
        // This comes back here for the new tab.
        if (this.#tabs.selected !== id) return this.#tabs.select(id);
        this.#isComputedSelected = id === "computed";
        this.#placeSides();
        if (this.#isComputedSelected) this.#showComputed();
    }

    get #showsComputed() {
        return this.#arrangement === "three" || this.#isComputedSelected;
    }

    // --- The selected element

    // Text has the styles of the element that it is in.
    get #styledNode() {
        let node = this.tree.selected;
        if (node?.isText) node = this.tree.ancestorsOf(node)[0] ?? null;
        return node?.hasStyles ? node : null;
    }

    #onSelect(node) {
        this.#renderCrumbs();
        this.#lastStyleRefresh = performance.now();
        this.styles.show(node && this.#styledNode);
        this.#showComputed();
    }

    #showComputed() {
        if (this.#showsComputed) this.computed.show(this.#styledNode);
    }

    #onNodeChange(node) {
        const { selected } = this.tree;
        if (selected && (node === selected || this.tree.ancestorsOf(selected).includes(node))) this.#renderCrumbs();
    }

    #scheduleStyles() {
        if (this.#styleTimer || !this.tree.selected) return;
        const wait = Math.max(0, this.#lastStyleRefresh + STYLE_REFRESH_INTERVAL - performance.now());
        this.#styleTimer = setTimeout(() => {
            this.#styleTimer = 0;
            this.#lastStyleRefresh = performance.now();
            this.styles.refresh();
            this.#showComputed();
        }, wait);
    }

    #renderCrumbs() {
        const { selected } = this.tree;
        const path = selected ? [...this.tree.ancestorsOf(selected).reverse(), selected] : [];
        fill(
            this.#crumbs,
            path.map(node =>
                element(
                    "button",
                    {
                        type: "button",
                        class: "crumb mono",
                        "data-actor": node.actor,
                        "aria-current": node === selected ? "true" : null,
                    },
                    node.label.map(([className, content]) => text(className, content))
                )
            )
        );
        this.#crumbs.scrollLeft = this.#crumbs.scrollWidth;
    }

    async #showLayer() {
        const { selected, target } = this.tree;
        if (!selected || !target) return;
        const nodes = [selected, ...this.tree.ancestorsOf(selected)].map(({ actor }) => actor);
        try {
            const { references } = await target.request("walker", "getContentDomReferences", { nodes });
            await this.#shell.showPanel("layers", { domNodeIds: references.map(reference => reference?.id) });
        } catch (error) {
            if (!isGone(error)) this.#shell.notify("The layer could not be found");
        }
    }

    #crumbAt(event) {
        const actor = event.target.closest?.("[data-actor]")?.dataset.actor;
        return actor ? this.tree.nodeOf(actor) : null;
    }

    #onKeyDown(event) {
        // Fields have an undo of their own.
        if (event.defaultPrevented || event.target.closest?.("input:not([type=checkbox]), textarea")) return;
        const key = event.key.toLowerCase();
        if (hasCommandKey(event) && key === "z") this.undo.undo();
        else if (hasCommandKey(event, { shift: true }) && key === "z") this.undo.redo();
        else if (!isMac && hasCommandKey(event) && key === "y") this.undo.redo();
        else return;
        event.preventDefault();
    }
}
