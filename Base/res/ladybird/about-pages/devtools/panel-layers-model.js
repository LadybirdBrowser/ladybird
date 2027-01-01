/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// What the Layers panel knows of the layers of the page. A layer and an effect group each have one object for as long
// as the compositor keeps them, so that what the panel keeps about them outlives every change.

/** A color that the compositor gives as 0xrrggbb. */
export const colorOf = number => `#${(number >>> 0).toString(16).padStart(6, "0").slice(-6)}`;

const WORDS_OF_KIND = {
    painted: "Content",
    canvas: "Canvas",
    video: "Video",
    image: "Image",
    nestedContext: "Frame",
    caret: "Text cursor",
    scrollBar: "Scroll bar",
};

const sum = numbers => (numbers ?? []).reduce((total, number) => total + number, 0);

export class Layer {
    isGroup = false;
    data = null;
    /** The position in the order of painting, from the lowest. */
    index = 0;
    group = null;
    /** The layer under it. */
    below = null;
    isOnlyLayer = false;
    /** Whether the layer stays where it is while the rest of the page scrolls. */
    isFixed = false;

    constructor(id) {
        this.id = id;
    }

    get color() {
        return colorOf(this.data.color);
    }

    /** Whether its picture can change without the compositor saying so. */
    get isLive() {
        return ["canvas", "video", "image", "nestedContext"].includes(this.data.kind);
    }

    /** The owner that names the layer: of its content, or else of what makes the content move on its own. */
    get owner() {
        const { nodes, kind, anchorNode } = this.data;
        const media = nodes.find(node => !["spatial", "effect"].includes(node.kind));
        if (media) return media.owner;
        const spatial = id => nodes.find(node => node.kind === "spatial" && node.id === id)?.owner ?? null;
        if (kind === "scrollBar") return nodes.find(node => node.kind === "spatial")?.owner ?? null;
        return anchorNode === null ? null : spatial(anchorNode);
    }

    get name() {
        const { kind, isBase } = this.data;
        const element = this.owner?.element;
        if (isBase) return this.isOnlyLayer ? "Page" : "Page background";
        if (kind === "scrollBar") return element && element !== "#document" ? `Scroll bar of ${element}` : "Scroll bar";
        if (element) return element;
        if (kind !== "painted") return WORDS_OF_KIND[kind] ?? kind;
        if (this.group) return "Content";
        if (this.isFixed) return "Fixed content";
        // The page is cut where something that is no part of it lies between.
        return this.below && !this.below.data.isBase ? `Above ${this.below.shortName}` : "Page content";
    }

    /** Names the layer without naming what is under it. */
    get shortName() {
        return this.owner?.element || this.group?.name || WORDS_OF_KIND[this.data.kind].toLowerCase();
    }

    /** The box that the pixels of the layer take in the viewport, whatever clips them. */
    get boxInViewport() {
        const { bounds, matrix } = this.data;
        const [xs, ys] = [[], []];
        for (const x of [bounds.x, bounds.x + bounds.width]) {
            for (const y of [bounds.y, bounds.y + bounds.height]) {
                const w = matrix[3] * x + matrix[7] * y + matrix[15] || 1;
                xs.push((matrix[0] * x + matrix[4] * y + matrix[12]) / w);
                ys.push((matrix[1] * x + matrix[5] * y + matrix[13]) / w);
            }
        }
        return { left: Math.min(...xs), top: Math.min(...ys), right: Math.max(...xs), bottom: Math.max(...ys) };
    }

    /** Every element that the layer comes from, each once. */
    get owners() {
        const owners = new Map();
        for (const { owner } of this.data.nodes) if (owner.element) owners.set(owner.domNodeId ?? owner.element, owner);
        return [...owners.values()];
    }

    /** Changes whenever the layer holds other pixels. */
    get pictureKey() {
        const { rasterCounts, bounds, tileCount, oneColorTileCount } = this.data;
        return [...rasterCounts, bounds.x, bounds.y, bounds.width, bounds.height, tileCount, oneColorTileCount].join();
    }
}

export class EffectGroup {
    isGroup = true;
    data = null;
    group = null;

    constructor(id) {
        this.id = id;
    }

    get owner() {
        return this.data.owner.element ? this.data.owner : null;
    }

    get owners() {
        return this.owner ? [this.owner] : [];
    }

    get name() {
        return this.data.owner.element || "Effect";
    }

    /** What the group does to the layers in it, in a few words each. */
    get effects() {
        const { opacity, blendMode, hasFilter, hasBackdropFilter, hasMask, isIsolated, clip, roundedClips } = this.data;
        const effects = [];
        if (opacity !== 1) effects.push(`opacity ${Math.round(opacity * 100) / 100}`);
        if (blendMode !== "normal") effects.push(`blend ${blendMode}`);
        if (hasFilter) effects.push("filter");
        if (hasBackdropFilter) effects.push("backdrop filter");
        if (hasMask) effects.push("mask");
        if (isIsolated) effects.push("isolated");
        if (!effects.length && (clip || roundedClips.length)) effects.push("clip");
        return effects;
    }
}

export class LayersModel {
    /** From the lowest up. */
    layers = [];
    groups = [];
    causes = [];
    viewport = { width: 0, height: 0 };
    /** How many device pixels a CSS pixel of the page has. */
    scale = 1;
    rasterCounts = [];
    whyOneLayer = null;
    unlistedLayerCount = 0;
    isEmpty = true;
    #layersById = new Map();
    #groupsById = new Map();

    /**
     * Takes in a "layersChanged" event, and tells what changed: `{ isNew, changed, isStructureNew }`, where `changed`
     * has the layers that are not as they were.
     */
    apply({ order, layers = [], groups, causes, devicePixelsPerCssPixel, ...rest }) {
        // Only the first event after the start has the causes. It describes everything, and names the order as well.
        const isNew = Boolean(causes);
        if (isNew) this.causes = causes;
        let isStructureNew = isNew;
        const changed = new Set();
        for (const data of layers) {
            let layer = this.#layersById.get(data.id);
            if (!layer) this.#layersById.set(data.id, (layer = new Layer(data.id)));
            isStructureNew ||= layer.data?.effectGroup !== data.effectGroup;
            layer.data = data;
            changed.add(layer);
        }
        if (groups) {
            const known = this.#groupsById;
            this.#groupsById = new Map();
            this.groups = groups.map((data, index) => {
                const group = known.get(data.id) ?? new EffectGroup(data.id);
                const parent = data.parent !== null && data.parent < index ? data.parent : null;
                isStructureNew ||= group.data?.parent !== data.parent;
                group.data = data;
                group.parentIndex = parent;
                this.#groupsById.set(data.id, group);
                return group;
            });
            isStructureNew ||= known.size !== this.#groupsById.size;
            for (const group of this.groups) group.group = this.groups[group.parentIndex] ?? null;
        }
        if (order) {
            isStructureNew = true;
            const kept = new Map();
            for (const id of order) {
                const layer = this.#layersById.get(id);
                if (layer) kept.set(id, layer);
            }
            this.#layersById = kept;
            this.layers = [...kept.values()];
        }
        if (order || groups || layers.length) {
            const scrolls = this.layers.some(({ data }) => data.anchor === "document");
            for (const [index, layer] of this.layers.entries()) {
                layer.index = index;
                layer.below = this.layers[index - 1] ?? null;
                layer.isFixed = scrolls && layer.data.anchor === "viewport";
                layer.isOnlyLayer = this.layers.length === 1;
                layer.group = this.groups[layer.data.effectGroup] ?? null;
            }
        }
        const { viewport, rasterCounts, whyOneLayer, unlistedLayerCount } = rest;
        const scale = devicePixelsPerCssPixel > 0 ? devicePixelsPerCssPixel : 1;
        Object.assign(this, { viewport, rasterCounts, whyOneLayer, unlistedLayerCount, scale, isEmpty: false });
        return { isNew, changed, isStructureNew };
    }

    layer(id) {
        return this.#layersById.get(id) ?? null;
    }

    has(item) {
        return item.isGroup ? this.#groupsById.get(item.id) === item : this.#layersById.get(item.id) === item;
    }

    /** The groups and the layers as a tree, the topmost first: `{ roots, children }`, by group. */
    tree() {
        const roots = [];
        const children = new Map();
        const place = item => {
            for (let current = item; current; current = current.group) {
                const siblings = current.group ? (children.get(current.group) ?? []) : roots;
                if (current.group) children.set(current.group, siblings);
                if (current.isGroup && siblings.includes(current)) return;
                siblings.push(current);
            }
        };
        for (const layer of this.layers.toReversed()) place(layer);
        return { roots, children };
    }

    get memory() {
        return sum(this.layers.map(({ data }) => data.memory ?? 0));
    }

    get rasterCount() {
        return sum(this.rasterCounts);
    }

    /** The layer or the group that is nearest to the first of the nodes, which come from the inside out. */
    itemOfNodes(domNodeIds) {
        for (const id of domNodeIds) {
            if (id === null || id === undefined) continue;
            const owns = item => item.owners.some(owner => owner.domNodeId === id);
            const item = this.layers.find(layer => layer.owner?.domNodeId === id) ?? this.groups.find(owns);
            if (item) return item;
        }
        return this.layers.find(({ data }) => data.isBase) ?? this.layers[0] ?? null;
    }
}
