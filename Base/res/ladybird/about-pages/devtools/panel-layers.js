/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The Layers panel: what the compositor draws the page from. The tree of effects and layers, the layers in 3D, and the
// details of the selected one. The browser describes the layers only while the panel shows.

import {
    FrameTask,
    SplitView,
    element,
    emptyState,
    fill,
    formatSize,
    hasCommandKey,
    loadStyleSheet,
    setPressed,
    text,
    toolButton,
} from "./dom.js";
import { LayerDetails, inDevicePixels, setText, setTooltip, textOfOneLayer } from "./panel-layers-details.js";
import { LayersModel } from "./panel-layers-model.js";
import { LayerScene } from "./panel-layers-scene.js";
import { isGone } from "./protocol.js";
import { Tree } from "./tree.js";

const SHORTEST_TIME_BETWEEN_UPDATES = 100;
// Each picture costs the compositor some time, and the page needs most of it.
const SHORTEST_PAUSE_BETWEEN_PICTURES = 30;
const PAUSE_PER_TIME_TAKEN = 3;
const TIME_BETWEEN_PICTURES_OF_LIVE_LAYER = 1000;
const TIME_BETWEEN_PICTURES_OF_LAYER = 300;
// A picture that could not be taken is tried again, after twice as long each time.
const MAXIMUM_RETRIES_OF_PICTURE = 5;
const LENGTH_OF_RATE = 1000;
const LONGEST_NAME_IN_PAGE = 120;

export async function create(shell) {
    await loadStyleSheet(new URL("panel-layers.css", import.meta.url));
    return new LayersPanel(shell);
}

/** Runs one request after another, and only the latest of those that wait. */
class LatestTask {
    #run;
    #isRunning = false;
    #isWanted = false;

    constructor(run) {
        this.#run = run;
    }

    async schedule() {
        this.#isWanted = true;
        if (this.#isRunning) return;
        this.#isRunning = true;
        while (this.#isWanted) {
            this.#isWanted = false;
            await this.#run();
        }
        this.#isRunning = false;
    }
}

/** Gets the pictures of layers, one at a time and the selected one first, where they are not as they were. */
class Pictures {
    #taken = new Map();
    #timer = 0;
    #isTaking = false;
    #take;
    #next;

    /** `next()` gives the layers in the order to take them in, and `take(layer, size)` resolves once one is shown. */
    constructor({ next, take }) {
        this.#next = next;
        this.#take = take;
    }

    clear() {
        clearTimeout(this.#timer);
        this.#timer = 0;
        this.#taken.clear();
    }

    schedule(wait = 0) {
        if (this.#isTaking || this.#timer) return;
        this.#timer = setTimeout(() => {
            this.#timer = 0;
            this.#takeNext();
        }, wait);
    }

    async #takeNext() {
        const now = performance.now();
        let wait = Infinity;
        const layers = this.#next();
        const known = new Set(layers.map(({ layer }) => layer));
        for (const layer of this.#taken.keys()) if (!known.has(layer)) this.#taken.delete(layer);
        for (const { layer, size } of layers) {
            const taken = this.#taken.get(layer);
            const key = `${size} ${layer.pictureKey}`;
            const failureCount = taken?.key === key ? taken.failureCount : 0;
            const isDone = failureCount === 0 || failureCount > MAXIMUM_RETRIES_OF_PICTURE;
            if (taken && taken.key === key && !layer.isLive && isDone) continue;
            const interval = layer.isLive ? TIME_BETWEEN_PICTURES_OF_LIVE_LAYER : TIME_BETWEEN_PICTURES_OF_LAYER;
            const rest = taken && taken.size === size ? taken.time + interval * 2 ** failureCount - now : 0;
            if (rest > 0) {
                wait = Math.min(wait, rest);
                continue;
            }
            this.#isTaking = true;
            const picture = { key, size, time: now, failureCount: 0 };
            this.#taken.set(layer, picture);
            try {
                if (!(await this.#take(layer, size))) picture.failureCount = failureCount + 1;
            } finally {
                this.#isTaking = false;
            }
            this.schedule(Math.max(SHORTEST_PAUSE_BETWEEN_PICTURES, (performance.now() - now) * PAUSE_PER_TIME_TAKEN));
            return;
        }
        if (wait < Infinity) this.schedule(wait);
    }
}

class LayersPanel {
    #shell;
    #model = new LayersModel();
    #isShown = false;
    #actor = null;
    #selected = null;
    #hovered = null;
    #hidden = new Set();
    #isPicking = false;
    #changes = [];
    #lastUpdate = -Infinity;
    #updateTimer = 0;
    #update = new FrameTask(() => this.#applyChanges());
    #options = new LatestTask(() => this.#sendOptions());
    #pictures = new Pictures({
        next: () => this.#layersToShow(),
        take: (layer, size) => this.#takePicture(layer, size),
    });
    #rate = { time: 0, count: 0, shown: 0, timer: 0 };
    #nodesToReveal = null;
    #namesInPage = "";
    #serial = 0;
    #split;

    constructor(shell) {
        this.#shell = shell;
        this.tree = new Tree({
            label: "Layers",
            rowHeight: 24,
            className: "layer-tree",
            canExpand: item => item.isGroup,
            renderRow: (content, item) => this.#renderRow(content, item),
            onSelect: item => this.#select(item),
            onActivate: item => item.owner && this.#inspect(item.owner),
            onHover: item => this.#hover(item && !item.isGroup ? item : null),
            onKeyDown: (event, item) => this.#onTreeKeyDown(event, item),
        });
        this.scene = new LayerScene({
            settings: shell.settings,
            onSelect: layer => this.select(layer),
            onHover: layer => this.#hover(layer),
            onZoom: () => this.#pictures.schedule(),
        });
        this.details = new LayerDetails({
            onInspect: owner => this.#inspect(owner),
            onSelect: group => this.select(group),
        });

        this.pickButton = toolButton({
            label: "Select a layer in the page",
            icon: "pick-layer",
            pressed: false,
            onClick: () => this.#togglePicker(),
        });
        this.bordersButton = this.#switch("Borders", "Show the borders of layers in the page", "border");
        this.tilesButton = this.#switch("Tiles", "Show the tiles of layers in the page", "grid");
        this.flashButton = this.#switch("Flash", "Flash what is rastered in the page", "flash");
        this.showAllButton = toolButton({
            label: "Show all layers",
            text: "Show all layers",
            onClick: () => this.#showAll(),
        });
        this.showAllButton.hidden = true;
        this.resetButton = toolButton({
            label: "Count rastered tiles from zero",
            icon: "clear",
            onClick: () => this.#request("resetRasterCounts"),
        });
        this.totals = element("span", { class: "layer-totals" });
        this.note = element("p", { class: "layer-page-note", hidden: true });
        this.treeArea = element("div", { class: "layer-tree-area" }, this.tree.element, this.note);
        this.#split = new SplitView({
            id: "layers",
            settings: shell.settings,
            panes: [
                { element: this.treeArea, label: "layers", size: 420, minimum: 120, shareWhenStacked: 0.3 },
                { element: this.scene.element, flexible: true, minimum: 240 },
                { element: this.details.element, label: "details", size: 280, minimum: 120, shareWhenStacked: 0.28 },
            ],
        });
        this.content = element("div", { class: "layers-content" }, this.#split.element);
        this.element = element(
            "div",
            { class: "layers-panel" },
            element(
                "div",
                { class: "subbar layers-bar" },
                this.pickButton,
                this.bordersButton,
                this.tilesButton,
                this.flashButton,
                this.showAllButton,
                element("span", { class: "space" }),
                this.totals,
                this.resetButton
            ),
            this.content
        );
        this.element.addEventListener("keydown", event => {
            if (event.key !== "Escape" || !this.#isPicking) return;
            event.stopPropagation();
            event.preventDefault();
            this.#togglePicker();
        });
    }

    onTarget() {
        // The compositor says by itself which layers the new page has.
        this.#hidden.clear();
        this.#updateShowAll();
        this.#options.schedule();
    }

    async show() {
        this.#isShown = true;
        const serial = ++this.#serial;
        const { session } = this.#shell;
        try {
            const actor = await session.front("layers");
            if (this.#actor !== actor) {
                this.#actor = actor;
                session.on(actor, "layersChanged", event => this.#onLayersChanged(event));
                session.on(actor, "layerPicker", event => this.#onPicker(event));
            }
            if (serial !== this.#serial) return;
            await session.requestActor(actor, "start");
            if (serial === this.#serial) this.#options.schedule();
        } catch (error) {
            if (isGone(error) || serial !== this.#serial) return;
            fill(
                this.content,
                emptyState("The layers of this page cannot be shown", {
                    label: "Try again",
                    onClick: () => {
                        fill(this.content, this.#split.element);
                        this.show();
                    },
                })
            );
        }
    }

    hide() {
        if (!this.#isShown) return;
        this.#isShown = false;
        ++this.#serial;
        this.#setPicking(false);
        // The browser shows the page as it is again by itself.
        if (this.#actor) this.#request("stop");
        this.#hidden.clear();
        this.#hovered = null;
        this.#stopWork();
        this.#updateShowAll();
        for (const layer of this.#model.layers) this.#mark(layer);
        // What there is then may be something else.
        this.#model.isEmpty = true;
    }

    reveal({ domNodeIds }) {
        this.#nodesToReveal = domNodeIds ?? null;
        this.#revealNodes();
    }

    dispose() {
        this.#isShown = false;
        ++this.#serial;
        this.#stopWork();
        this.#split.dispose();
        this.scene.dispose();
        this.tree.dispose();
    }

    /** Selects a layer, or an effect group, and scrolls to it. */
    select(item) {
        if (!item) return this.tree.select(null);
        this.tree.reveal(item);
    }

    #stopWork() {
        clearTimeout(this.#updateTimer);
        this.#updateTimer = 0;
        clearTimeout(this.#rate.timer);
        this.#rate = { time: 0, count: 0, shown: 0, timer: 0 };
        this.#update.cancel();
        this.#pictures.clear();
        this.#changes = [];
    }

    #switch(label, description, iconName) {
        const button = toolButton({
            label: description,
            icon: iconName,
            text: label,
            pressed: false,
            onClick: () => {
                setPressed(button, button.getAttribute("aria-pressed") !== "true");
                this.#options.schedule();
            },
        });
        return button;
    }

    async #request(type, args = {}) {
        try {
            return await this.#shell.session.requestActor(this.#actor, type, args);
        } catch (error) {
            // The panel may have closed meanwhile.
            if (!isGone(error) && error.code !== "wrongState") reportError(error);
            return null;
        }
    }

    async #sendOptions() {
        if (!this.#isShown || !this.#actor) return;
        const names = this.#namesToShowInPage();
        this.#namesInPage = JSON.stringify(names);
        const isPressed = button => button.getAttribute("aria-pressed") === "true";
        await this.#request("setOptions", {
            hidden: [...this.#hidden],
            selected: this.#selected && !this.#selected.isGroup ? [this.#selected.id] : [],
            hovered: this.#hovered?.id ?? null,
            showsBorders: isPressed(this.bordersButton),
            showsTiles: isPressed(this.tilesButton),
            flashesRasteredTiles: isPressed(this.flashButton),
            names,
        });
    }

    /** The names that the page shows at the selected layer and at the one pointed at, by ID. */
    #namesToShowInPage() {
        const names = {};
        for (const layer of [this.#selected, this.#hovered]) {
            if (!layer || layer.isGroup) continue;
            const { name } = layer;
            names[layer.id] =
                name.length > LONGEST_NAME_IN_PAGE ? `${name.slice(0, LONGEST_NAME_IN_PAGE).toWellFormed()}…` : name;
        }
        return names;
    }

    // --- What changes

    #onLayersChanged(event) {
        if (!this.#isShown) return;
        // What came before the start of this description does not belong to it.
        if (event.causes) this.#changes = [];
        this.#changes.push(event);
        if (this.#updateTimer) return;
        const wait = this.#lastUpdate + SHORTEST_TIME_BETWEEN_UPDATES - performance.now();
        if (wait <= 0) return this.#update.schedule();
        this.#updateTimer = setTimeout(() => {
            this.#updateTimer = 0;
            this.#update.schedule();
        }, wait);
    }

    #applyChanges() {
        if (!this.#changes.length) return;
        this.#lastUpdate = performance.now();
        const model = this.#model;
        const changed = new Set();
        const hiddenCount = this.#hidden.size;
        let isNew = false;
        let isStructureNew = false;
        for (const event of this.#changes) {
            const change = model.apply(event);
            isNew ||= change.isNew;
            isStructureNew ||= change.isStructureNew;
            for (const layer of change.changed) changed.add(layer);
            // Another page can have the same IDs, and comes after a description without layers.
            for (const id of this.#hidden) if (!model.layer(id)) this.#hidden.delete(id);
        }
        this.#changes = [];
        if (this.#hidden.size !== hiddenCount) this.#options.schedule();
        if (this.#hovered && !model.has(this.#hovered)) this.#hovered = null;
        if (isNew) {
            this.#pictures.clear();
            this.#rate.count = model.rasterCount;
        }
        const shown = new Set([...changed].filter(layer => model.has(layer)));
        this.scene.update({
            layers: model.layers,
            viewport: model.viewport,
            changed: shown,
            isOrderNew: isStructureNew,
        });
        if (isStructureNew) {
            const { roots, children } = model.tree();
            this.tree.replaceAll(roots, item => (item.isGroup ? (children.get(item) ?? []) : null));
            for (const layer of model.layers) this.#mark(layer);
        }
        this.tree.refresh();
        this.#updateShowAll();
        this.details.show(this.#selected, model);
        this.#updateNote();
        this.#updateTotals();
        this.#revealNodes();
        // The owners of the layers come a moment after the layers, and name them.
        if (JSON.stringify(this.#namesToShowInPage()) !== this.#namesInPage) this.#options.schedule();
        this.#pictures.schedule();
    }

    #updateNote() {
        const { whyOneLayer, unlistedLayerCount } = this.#model;
        const note = whyOneLayer
            ? textOfOneLayer(whyOneLayer)
            : unlistedLayerCount
              ? `${unlistedLayerCount.toLocaleString("en")} more layers are not listed.`
              : "";
        this.note.hidden = note === "";
        setText(this.note, note);
    }

    #updateTotals() {
        const model = this.#model;
        const rate = this.#rate;
        const now = performance.now();
        const count = model.rasterCount;
        if (count < rate.count) rate.count = 0;
        if (now - rate.time >= LENGTH_OF_RATE) {
            const isMeasured = rate.time > 0 && now - rate.time < 3 * LENGTH_OF_RATE;
            rate.shown = isMeasured ? Math.round(((count - rate.count) * 1000) / (now - rate.time)) : 0;
            Object.assign(rate, { time: now, count });
        }
        // The rate falls to zero once nothing is rastered, which nothing tells of.
        if (!rate.timer && (rate.shown > 0 || count !== rate.count)) {
            rate.timer = setTimeout(() => {
                rate.timer = 0;
                this.#updateTotals();
            }, LENGTH_OF_RATE);
        }
        const layerCount = model.layers.length + model.unlistedLayerCount;
        setText(
            this.totals,
            [
                `${layerCount.toLocaleString("en")} ${layerCount === 1 ? "layer" : "layers"}`,
                formatSize(model.memory),
                `${rate.shown.toLocaleString("en")} tiles/s`,
            ].join(" · ")
        );
    }

    // --- The selection

    #revealNodes() {
        if (!this.#nodesToReveal || this.#model.isEmpty || !this.#isShown) return;
        // The owners of the layers come a moment after the layers.
        const item = this.#model.itemOfNodes(this.#nodesToReveal);
        const { layers } = this.#model;
        if (!item || (item.data.isBase && layers.length > 1 && !layers.some(({ owner }) => owner?.element))) return;
        this.#nodesToReveal = null;
        this.select(item);
    }

    #select(item) {
        const previous = this.#selected;
        this.#selected = item;
        for (const layer of this.#layersIn(previous)) this.#mark(layer);
        for (const layer of this.#layersIn(item)) this.#mark(layer);
        this.details.show(item, this.#model);
        this.#options.schedule();
        this.#pictures.schedule();
    }

    #layersIn(item) {
        if (!item) return [];
        if (!item.isGroup) return [item];
        return this.#model.layers.filter(layer => this.#isIn(layer, item));
    }

    #isIn(layer, item) {
        for (let current = layer; current; current = current.group) if (current === item) return true;
        return false;
    }

    #mark(layer) {
        this.scene.mark(layer, {
            isHidden: this.#hidden.has(layer.id),
            isSelected: this.#selected !== null && this.#isIn(layer, this.#selected),
            isHovered: layer === this.#hovered,
        });
    }

    #hover(layer) {
        if (layer === this.#hovered) return;
        const previous = this.#hovered;
        this.#hovered = layer;
        if (previous) this.#mark(previous);
        if (layer) this.#mark(layer);
        this.#options.schedule();
    }

    #inspect({ domNodeId }) {
        if (domNodeId === null) return;
        this.#shell.inspectNode({
            contentDomReference: { browsingContextId: this.#shell.target?.form.browsingContextID, id: domNodeId },
        });
    }

    // --- Hidden layers

    #setHidden(item, isHidden) {
        for (const layer of this.#layersIn(item)) {
            if (isHidden) this.#hidden.add(layer.id);
            else this.#hidden.delete(layer.id);
            this.#mark(layer);
        }
        this.tree.refresh();
        this.#updateShowAll();
        this.#options.schedule();
    }

    #showAll() {
        const hidden = this.#model.layers.filter(({ id }) => this.#hidden.has(id));
        for (const layer of hidden) this.#setHidden(layer, false);
    }

    #updateShowAll() {
        this.showAllButton.hidden = this.#hidden.size === 0;
    }

    #onTreeKeyDown(event, item) {
        if (event.key !== " " || !item || hasCommandKey(event)) return false;
        event.preventDefault();
        this.#setHidden(
            item,
            this.#layersIn(item).some(({ id }) => !this.#hidden.has(id))
        );
        return true;
    }

    // --- Rows

    #renderRow(content, item) {
        let { parts } = content;
        if (!parts) {
            parts = content.parts = {
                item: null,
                check: element("input", {
                    type: "checkbox",
                    tabindex: "-1",
                    onclick: event => event.stopPropagation(),
                    onchange: () => this.#setHidden(parts.item, !parts.check.checked),
                }),
                chip: element("span", { class: "swatch" }),
                name: element("span", { class: "layer-name mono" }),
                badge: text("pill", ""),
                size: element("span", { class: "layer-size" }),
                memory: element("span", { class: "layer-memory" }),
            };
            const title = element("span", { class: "layer-title" }, parts.check, parts.chip, parts.name, parts.badge);
            content.append(title, element("span", { class: "layer-measures" }, parts.size, parts.memory));
        }
        parts.item = item;
        const layers = this.#layersIn(item);
        const hiddenCount = layers.filter(({ id }) => this.#hidden.has(id)).length;
        parts.check.checked = hiddenCount < layers.length;
        parts.check.indeterminate = hiddenCount > 0 && hiddenCount < layers.length;
        parts.check.setAttribute("aria-label", `Show ${item.name} in the page`);
        setText(parts.name, item.name);
        setTooltip(parts.name, item.name);
        parts.chip.hidden = item.isGroup;
        const badge = item.isGroup
            ? [...item.effects, ...(item.data.isAnimated ? ["animated"] : [])].join(", ")
            : this.#badgeOf(item);
        setText(parts.badge, badge);
        parts.badge.hidden = badge === "";
        const isDirect = !item.isGroup && item.data.presenter === "windowServer";
        setTooltip(parts.badge, isDirect ? "Shown by the window server" : item.isGroup ? badge : "");
        if (item.isGroup) {
            setText(parts.size, "");
            setTooltip(parts.size, "");
            setText(parts.memory, "");
        } else {
            const { bounds, memory } = item.data;
            parts.chip.style.background = item.color;
            const isEmpty = bounds.width === 0 || bounds.height === 0;
            const [width, height] = [bounds.width, bounds.height].map(length => Math.round(length / this.#model.scale));
            setText(parts.size, isEmpty ? "" : `${width} × ${height}`);
            setTooltip(parts.size, isEmpty ? "" : inDevicePixels(`${bounds.width} × ${bounds.height}`));
            setText(parts.memory, memory ? formatSize(memory) : "");
        }
        return `${item.isGroup ? "layer-group" : ""} ${hiddenCount === layers.length ? "hidden-layer" : ""}`;
    }

    #badgeOf({ data }) {
        const badges = [];
        if (data.isAnimated) badges.push("animated");
        if (data.presenter === "windowServer") badges.push("direct");
        else if (data.presenter === "precompositedEffect") badges.push("made beforehand");
        return badges.join(", ");
    }

    // --- Pictures

    #layersToShow() {
        if (!this.#isShown) return [];
        const layers = this.#model.layers.filter(layer => layer !== this.#selected && layer.data.bounds.width > 0);
        if (this.#selected && !this.#selected.isGroup && this.#model.has(this.#selected))
            layers.unshift(this.#selected);
        return layers.map(layer => ({ layer, size: this.scene.sizeOfPicture(layer) }));
    }

    async #takePicture(layer, maximumSize) {
        const reply = await this.#request("getPicture", { layer: layer.id, maximumSize });
        if (reply && this.#isShown && this.#model.has(layer)) await this.scene.showPicture(layer, reply.picture);
        return Boolean(reply?.picture);
    }

    // --- The picker

    async #togglePicker() {
        const picks = !this.#isPicking;
        this.#setPicking(picks);
        if (!picks) {
            this.#hover(null);
            return this.#request("stopPicker");
        }
        if (await this.#request("startPicker")) this.#shell.sendMessage("focus-page");
        else this.#setPicking(false);
    }

    #setPicking(isPicking) {
        this.#isPicking = isPicking;
        setPressed(this.pickButton, isPicking);
    }

    #onPicker({ event, layer: id }) {
        if (!this.#isPicking) return;
        const layer = id === null ? null : this.#model.layer(id);
        if (event === "hovered") return this.#hover(layer);
        if (event === "previewed") return this.select(layer);
        this.#setPicking(false);
        this.#hover(null);
        if (event === "picked" && layer) this.select(layer);
    }
}
