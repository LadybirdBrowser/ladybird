/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The layers as they lie over each other: the pictures of what they hold, each in its place in the page, pulled apart
// toward the viewer, or flat as the page shows them.

import { ChoiceBar, element, icon, toolButton } from "./dom.js";

const TURNED = { x: -24, y: -34 };
const DEGREES_PER_PIXEL = 0.4;
const DISTANCE_OF_CLICK = 4;
const MINIMUM_ZOOM = 0.02;
const MAXIMUM_ZOOM = 8;
const DEFAULT_SPACING = 30;
// How much of what layers hold beside the viewport shows at most, on each side, as a share of the viewport.
const SHARE_SHOWN_BESIDE_VIEWPORT = 1;
// The controls lie over the bottom of the view.
const HEIGHT_OF_CONTROLS = 46;

// A picture is taken again when it needs another of these, so there are few.
const SIZES_OF_PICTURES = [128, 512, 1024];

const clamp = (value, minimum, maximum) => Math.min(Math.max(value, minimum), maximum);

/** The element that shows one layer. */
class Plane {
    #picture = null;
    #styles = new Map();
    #serial = 0;

    constructor(layer) {
        this.layer = layer;
        this.element = element("div", { class: "layer-plane" });
        this.element.layer = layer;
    }

    /** Sets a style only where it is another one than before. */
    #style(name, value) {
        if (this.#styles.get(name) === value) return;
        this.#styles.set(name, value);
        this.element.style.setProperty(name, value);
    }

    update() {
        const { bounds, matrix } = this.layer.data;
        this.#style("width", `${bounds.width}px`);
        this.#style("height", `${bounds.height}px`);
        this.#style("--layer", this.layer.color);
        this.#style("display", bounds.width > 0 && bounds.height > 0 ? "block" : "none");
        // The layer is flat in the frame, whatever depth its elements have.
        const flat = matrix.map((value, index) => (index % 4 === 2 ? (index === 10 ? 1 : 0) : value));
        this.placement = `matrix3d(${flat.join()}) translate(${bounds.x}px, ${bounds.y}px)`;
        this.#placePicture();
    }

    place(z, index) {
        this.#style("transform", z === 0 ? this.placement : `translateZ(${z}px) ${this.placement}`);
        this.#style("z-index", String(index));
    }

    mark({ isHidden, isSelected, isHovered }) {
        this.element.classList.toggle("hidden-layer", isHidden);
        this.element.classList.toggle("selected", isSelected);
        this.element.classList.toggle("hovered", isHovered);
    }

    /** Shows a picture once it is decoded, so that the one before it stays until then. */
    async show(picture) {
        const serial = ++this.#serial;
        const image =
            picture && element("img", { src: `data:image/png;base64,${picture.png}`, alt: "", draggable: "false" });
        try {
            await image?.decode();
        } catch {
            return;
        }
        if (serial !== this.#serial) return;
        this.#picture?.image.remove();
        this.#picture = picture && { image, rect: picture.rect };
        if (!image) return;
        this.#placePicture();
        this.element.append(image);
    }

    #placePicture() {
        if (!this.#picture) return;
        const { image, rect } = this.#picture;
        const { bounds } = this.layer.data;
        const place = `${rect.x - bounds.x}px ${rect.y - bounds.y}px ${rect.width}px ${rect.height}px`;
        if (image.place === place) return;
        image.place = place;
        image.style.left = `${rect.x - bounds.x}px`;
        image.style.top = `${rect.y - bounds.y}px`;
        image.style.width = `${rect.width}px`;
        image.style.height = `${rect.height}px`;
    }
}

/** Calls `onSelect(layer)` and `onHover(layer)`, with null for none, and `onZoom()` when pictures may need more pixels. */
export class LayerScene {
    #planes = new Map();
    #layers = [];
    #viewport = { width: 0, height: 0 };
    #size = { width: 0, height: 0 };
    #view = { ...TURNED, panX: 0, panY: 0, zoom: 1 };
    #isFlat;
    #isAdjusted = false;
    #spacing = 0;
    /** How far the highest layer lies from the lowest one. */
    #depth = 0;
    /** What the view shows when nobody moved it, in the pixels of the viewport. */
    #extent = { left: 0, top: 0, right: 0, bottom: 0 };
    #settings;
    #drag = null;
    #onSelect;
    #onHover;
    #onZoom;
    #observer;

    constructor({ settings, onSelect, onHover, onZoom }) {
        this.#settings = settings;
        this.#onSelect = onSelect;
        this.#onHover = onHover;
        this.#onZoom = onZoom;
        this.#isFlat = settings.get("layers.flat") === true;

        this.frame = element("div", { class: "layer-viewport" });
        this.world = element("div", { class: "layer-world" }, this.frame);
        this.stage = element(
            "div",
            {
                class: "layer-stage",
                tabindex: "0",
                role: "group",
                "aria-label": "Layers of the page",
                onpointerdown: event => this.#onPointerDown(event),
                onpointermove: event => this.#onPointerMove(event),
                onpointerup: event => this.#onPointerUp(event),
                onpointercancel: () => this.#endDrag(),
                onpointerleave: () => this.#onHover(null),
                onkeydown: event => this.#onKeyDown(event),
            },
            this.world
        );
        this.stage.addEventListener("wheel", event => this.#onWheel(event), { passive: false });
        this.choice = new ChoiceBar({
            label: "View",
            options: [
                { value: "turned", label: "3D" },
                { value: "flat", label: "Flat" },
            ],
            value: this.#isFlat ? "flat" : "turned",
            onChange: value => this.#setFlat(value === "flat"),
        });
        this.distance = element("input", {
            type: "range",
            min: "0",
            max: "100",
            value: String(this.#distance),
            "aria-label": "Distance between layers",
            "data-tooltip": "Distance between layers",
            oninput: () => this.#setDistance(Number(this.distance.value)),
        });
        this.element = element(
            "div",
            { class: "layer-scene" },
            this.stage,
            element(
                "div",
                { class: "layer-view-controls" },
                this.choice.element,
                element("span", { class: "layer-distance" }, icon("layers"), this.distance),
                toolButton({ label: "Reset the view", icon: "fit", onClick: () => this.reset() })
            )
        );
        this.element.classList.toggle("flat", this.#isFlat);
        this.#observer = new ResizeObserver(entries => {
            const { width, height } = entries.at(-1).contentRect;
            if (width === 0 || height === 0) return;
            this.#size = { width, height };
            if (!this.#isAdjusted) this.#fit();
            this.#apply();
        });
        this.#observer.observe(this.stage);
    }

    dispose() {
        this.#observer.disconnect();
    }

    /** Takes in the layers, from the lowest up, of which `changed` are not as they were. */
    update({ layers, viewport, changed, isOrderNew }) {
        const isResized = viewport.width !== this.#viewport.width || viewport.height !== this.#viewport.height;
        const isFirst = !layers.some(layer => this.#planes.has(layer));
        this.#viewport = viewport;
        this.#layers = layers;
        if (isResized) {
            this.frame.style.width = `${viewport.width}px`;
            this.frame.style.height = `${viewport.height}px`;
        }
        if (isOrderNew) {
            const kept = new Set(layers);
            for (const [layer, plane] of this.#planes) {
                if (kept.has(layer)) continue;
                plane.element.remove();
                this.#planes.delete(layer);
            }
        }
        for (const layer of isOrderNew ? layers : changed) {
            let plane = this.#planes.get(layer);
            if (!plane) {
                this.#planes.set(layer, (plane = new Plane(layer)));
                plane.update();
                this.world.append(plane.element);
            } else if (changed.has(layer)) plane.update();
        }
        // The view stays as the user has turned or moved it, also for another page.
        if (this.#isAdjusted ? isFirst : isFirst || isResized || this.#needsMoreRoom()) {
            if (this.#isAdjusted) this.#computeSpacing();
            else this.#fit();
            this.#apply();
            changed = new Set(layers);
        }
        this.#placePlanes(isOrderNew ? layers : changed);
    }

    mark(layer, state) {
        this.#planes.get(layer)?.mark(state);
    }

    /** The longest side that a picture of the layer needs, as large as it shows now. */
    sizeOfPicture({ data: { bounds } }) {
        const shown = Math.max(bounds.width, bounds.height) * this.#view.zoom * devicePixelRatio;
        // Somewhat fewer pixels than the screen has are no loss.
        return SIZES_OF_PICTURES.find(size => size >= shown * 0.75) ?? SIZES_OF_PICTURES.at(-1);
    }

    showPicture(layer, picture) {
        return this.#planes.get(layer)?.show(picture);
    }

    reset() {
        this.#isAdjusted = false;
        this.#fit();
        this.#apply();
        this.#placePlanes(this.#layers);
    }

    get #distance() {
        const distance = this.#settings.get("layers.distance");
        return Number.isFinite(distance) ? clamp(distance, 0, 100) : DEFAULT_SPACING;
    }

    #setDistance(distance) {
        this.#settings.set("layers.distance", distance);
        if (this.#isAdjusted) this.#computeSpacing();
        else this.#fit();
        this.#apply();
        this.#placePlanes(this.#layers);
    }

    #setFlat(isFlat) {
        this.#isFlat = isFlat;
        this.#settings.set("layers.flat", isFlat);
        this.element.classList.toggle("flat", isFlat);
        this.reset();
    }

    // Few layers lie far apart. Many share the depth that the view has room for.
    #computeSpacing() {
        const length = Math.max(this.#viewport.width, this.#viewport.height);
        const count = Math.max(this.#layers.length - 1, 1);
        this.#spacing = this.#isFlat
            ? 0
            : (this.#distance / DEFAULT_SPACING) * Math.min(length * 0.16, (length * 0.75) / count);
        this.#depth = this.#spacing * (this.#layers.length - 1);
    }

    // All of the viewport, and a part of what layers hold around it, which can be a lot of a long page.
    #extentOfLayers() {
        const { width, height } = this.#viewport;
        let [left, top, right, bottom] = [0, 0, 0, 0];
        for (const layer of this.#layers) {
            const box = layer.boxInViewport;
            left = Math.max(left, -box.left);
            top = Math.max(top, -box.top);
            right = Math.max(right, box.right - width);
            bottom = Math.max(bottom, box.bottom - height);
        }
        const shown = (length, whole) => Math.min(length, whole * SHARE_SHOWN_BESIDE_VIEWPORT);
        return {
            left: -shown(left, width),
            top: -shown(top, height),
            right: width + shown(right, width),
            bottom: height + shown(bottom, height),
        };
    }

    // What the user looks at stays as large as it is for small changes, and does not grow back while the page scrolls.
    #needsMoreRoom() {
        const extent = this.#extentOfLayers();
        const { left, top, right, bottom } = this.#extent;
        const more = Math.max(left - extent.left, top - extent.top, extent.right - right, extent.bottom - bottom);
        const depth = this.#spacing * (this.#layers.length - 1);
        const { width, height } = this.#viewport;
        const length = Math.max(width, height);
        return more > Math.min(width, height) / 20 || Math.abs(depth - this.#depth) > length / 4;
    }

    #fit() {
        this.#computeSpacing();
        this.#extent = this.#extentOfLayers();
        const width = this.#extent.right - this.#extent.left;
        const height = this.#extent.bottom - this.#extent.top;
        if (!width || !height || !this.#size.width) return;
        const turn = this.#isFlat ? { x: 0, y: 0 } : TURNED;
        const [x, y] = [turn.x, turn.y].map(degrees => (Math.abs(degrees) * Math.PI) / 180);
        const [cosX, sinX, cosY, sinY] = [Math.cos(x), Math.sin(x), Math.cos(y), Math.sin(y)];
        const shownWidth = width * cosY + this.#depth * sinY;
        const shownHeight = height * cosX + (width * sinY + this.#depth * cosY) * sinX;
        const edge = clamp(Math.min(this.#size.width, this.#size.height) * 0.05, 6, 24);
        const room = {
            width: this.#size.width - 2 * edge,
            height: this.#size.height - 2 * edge - HEIGHT_OF_CONTROLS,
        };
        const zoom = Math.min(room.width / shownWidth, room.height / shownHeight);
        this.#view = {
            ...turn,
            panX: 0,
            panY: -HEIGHT_OF_CONTROLS / 2,
            zoom: clamp(zoom, MINIMUM_ZOOM, MAXIMUM_ZOOM),
        };
    }

    #apply() {
        const { x, y, panX, panY, zoom } = this.#view;
        const { left, top, right, bottom } = this.#extent;
        const turn = this.#isFlat ? "" : `rotateX(${x}deg) rotateY(${y}deg) `;
        this.world.style.transform =
            `translate(${panX}px, ${panY}px) scale(${zoom}) ${turn}` +
            `translate3d(${-(left + right) / 2}px, ${-(top + bottom) / 2}px, ${-this.#depth / 2}px)`;
        // Lines stay about as wide on the screen. A new width paints every plane again, so not each step of a zoom has one.
        const line = `${2 ** -Math.round(Math.log2(zoom))}px`;
        if (this.line !== line) {
            this.line = line;
            this.world.style.setProperty("--line", line);
            this.#onZoom();
        }
    }

    #placePlanes(layers) {
        for (const layer of layers) this.#planes.get(layer)?.place(layer.index * this.#spacing, layer.index + 1);
    }

    #turn(x, y) {
        const view = this.#view;
        this.#isAdjusted = true;
        view.x = clamp(view.x + x, -90, 90);
        view.y = (view.y + y) % 360;
        this.#apply();
    }

    #move(x, y) {
        this.#isAdjusted = true;
        this.#view.panX += x;
        this.#view.panY += y;
        this.#apply();
    }

    #zoomBy(factor, { x = 0, y = 0 } = {}) {
        const view = this.#view;
        const zoom = clamp(view.zoom * factor, MINIMUM_ZOOM, MAXIMUM_ZOOM);
        const change = zoom / view.zoom;
        this.#isAdjusted = true;
        view.panX = x - (x - view.panX) * change;
        view.panY = y - (y - view.panY) * change;
        view.zoom = zoom;
        this.#apply();
    }

    #onPointerDown(event) {
        if (event.button !== 0 && event.button !== 1) return;
        event.preventDefault();
        this.stage.focus({ preventScroll: true });
        this.stage.setPointerCapture(event.pointerId);
        const moves = this.#isFlat || event.shiftKey || event.button === 1;
        this.#drag = { x: event.clientX, y: event.clientY, layer: this.#layerAt(event), moves, isClick: true };
    }

    #onPointerMove(event) {
        const drag = this.#drag;
        if (!drag) return this.#onHover(this.#layerAt(event));
        const [x, y] = [event.clientX - drag.x, event.clientY - drag.y];
        if (drag.isClick && Math.hypot(x, y) < DISTANCE_OF_CLICK) return;
        Object.assign(drag, { x: event.clientX, y: event.clientY, isClick: false });
        this.stage.classList.add("dragging");
        if (drag.moves) this.#move(x, y);
        else this.#turn(-y * DEGREES_PER_PIXEL, x * DEGREES_PER_PIXEL);
    }

    #onPointerUp() {
        if (this.#drag?.isClick) this.#onSelect(this.#drag.layer);
        this.#endDrag();
    }

    #endDrag() {
        this.#drag = null;
        this.stage.classList.remove("dragging");
    }

    #layerAt(event) {
        return event.target.closest?.(".layer-plane")?.layer ?? null;
    }

    #onWheel(event) {
        event.preventDefault();
        const bounds = this.stage.getBoundingClientRect();
        const lines = event.deltaMode === WheelEvent.DOM_DELTA_PIXEL ? 1 : 16;
        this.#zoomBy(Math.exp(-clamp(event.deltaY * lines, -120, 120) * 0.0025), {
            x: event.clientX - bounds.left - bounds.width / 2,
            y: event.clientY - bounds.top - bounds.height / 2,
        });
    }

    #onKeyDown(event) {
        if (event.altKey || event.ctrlKey || event.metaKey) return;
        const arrow = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] }[event.key];
        if (arrow) {
            if (this.#isFlat || event.shiftKey) this.#move(arrow[0] * 24, arrow[1] * 24);
            else this.#turn(-arrow[1] * 6, arrow[0] * 6);
        } else if (event.key === "+" || event.key === "=") this.#zoomBy(1.25);
        else if (event.key === "-") this.#zoomBy(0.8);
        else if (event.key === "0") this.reset();
        else return;
        event.preventDefault();
        event.stopPropagation();
    }
}
