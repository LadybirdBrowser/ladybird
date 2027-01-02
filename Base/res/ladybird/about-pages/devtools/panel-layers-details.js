/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// What the Layers panel says about the selected layer or effect group.

import { element, emptyState, fill, formatSize, text } from "./dom.js";
import { colorOf } from "./panel-layers-model.js";

const NAMES_OF_CAUSES = {
    "newly shown": "New",
    "key changed": "Content changed",
    "held pixels invalidated": "Pixels out of date",
    "held less than needed": "More of it needed",
    "held on another backend": "Moved to or from the GPU",
    "painted straight into the frame": "Painted into the frame",
};

const REASONS_FOR_ONE_LAYER = {
    "empty viewport": "the viewport is empty",
    "viewport is past the coordinate limit": "the viewport is too large",
    "empty display list": "it is empty",
    "root isolation effect is not a plain group": "an effect applies to all of it",
    "plan exceeds the limit on compositing nodes or run spans": "it would need too many layers",
    "an effect is entered twice": "an effect applies to parts of it that do not lie together",
    "plan shows more tiles than a frame holds": "its layers would need too many tiles",
};

const PRESENTERS = {
    frame: "The frame of the page",
    windowServer: "The window server",
    precompositedEffect: "An effect made beforehand",
};

const KINDS = {
    canvas: "It shows a canvas, whose pixels are made apart from the page.",
    video: "It shows a video, which changes without the page being painted again.",
    image: "It shows an animated image, which changes without the page being painted again.",
    nestedContext: "It shows another document, which is painted on its own.",
    caret: "It shows the text cursor, which blinks without the page being painted again.",
    scrollBar: "It shows a scroll bar, which moves without the page being painted again.",
};

const ANCHORS = {
    viewport: "It lies above a layer that it cannot be part of.",
    document: "It scrolls with the page, above a layer that it cannot be part of.",
    scroller: "It moves with the content of a scrolling element.",
    stickyBox: "It sticks to an edge while the page scrolls.",
    animatedTransform: "Its transform is animated, so it moves without being painted again.",
    plane: "It is turned in 3D, so it lies on a plane of its own.",
};

const position = ({ x, y }) => `${x}, ${y}`;
const size = ({ width, height }) => `${width} × ${height}`;
const place = rect => `${size(rect)} at ${position(rect)}`;
const toTenth = number => Math.round(number * 10) / 10;
const plural = (count, name) => `${count.toLocaleString("en")} ${name}${count === 1 ? "" : "s"}`;
const rounded = number => String(Math.round(number * 1000) / 1000 || 0);

export const nameOfCause = ({ name }) => NAMES_OF_CAUSES[name] ?? name;

export function textOfOneLayer(reason) {
    return `The page has only one layer: ${REASONS_FOR_ONE_LAYER[reason] ?? reason}.`;
}

/** Why there is a layer, in sentences. */
export function reasonsOf(layer, whyOneLayer) {
    const { kind, anchor, isBase } = layer.data;
    if (whyOneLayer) return [textOfOneLayer(whyOneLayer)];
    if (isBase) return ["It is the lowest layer, which all others lie on."];
    const reasons = [];
    if (kind !== "painted") reasons.push(KINDS[kind]);
    else if (layer.isFixed) reasons.push("It stays in its place while the page scrolls.");
    else reasons.push(ANCHORS[anchor]);
    if (kind !== "painted" && !["viewport", "document"].includes(anchor)) reasons.push(ANCHORS[anchor]);
    if (layer.group) reasons.push("An effect applies to it as a whole.");
    return reasons;
}

export const inDevicePixels = value => `${value} in device pixels`;

/** A fact about a rectangle, in CSS pixels, with the device pixels as its tooltip. */
function placeFact(name, rect, scale) {
    if (!rect) return [name, null];
    const inCSSPixels = {};
    for (const key of ["x", "y", "width", "height"]) inCSSPixels[key] = toTenth(rect[key] / scale);
    return [name, place(inCSSPixels), inDevicePixels(place(rect))];
}

/** The transform between CSS pixels, or nothing if it changes nothing. */
function transformText(deviceMatrix, scale) {
    const matrix = deviceMatrix.map((value, index) => {
        if ([12, 13, 14].includes(index)) return value / scale;
        return [3, 7, 11].includes(index) ? value * scale : value;
    });
    const isFlat = [2, 3, 6, 7, 8, 9, 11, 14].every(index => matrix[index] === 0) && matrix[10] === 1;
    if (!isFlat) return `matrix3d(${matrix.map(rounded).join(", ")})`;
    const [a, b, , , c, d, , , , , , , x, y] = matrix;
    if (a === 1 && b === 0 && c === 0 && d === 1) {
        const [right, down] = [rounded(x), rounded(y)];
        return right === "0" && down === "0" ? null : `Moved by ${right}, ${down}`;
    }
    return `matrix(${[a, b, c, d, x, y].map(rounded).join(", ")})`;
}

/** The horizontal and the vertical radius of each corner, as short as they can be said. */
function radiiText(deviceRadii, scale) {
    const radii = deviceRadii.map(radius => toTenth(radius / scale));
    const corners = [0, 2, 4, 6].map(index => {
        const [horizontal, vertical] = [radii[index], radii[index + 1]];
        return horizontal === vertical ? `${horizontal}` : `${horizontal}/${vertical}`;
    });
    return new Set(corners).size === 1 ? `radius ${corners[0]}` : `radii ${corners.join(" ")}`;
}

function roundedClipsFact(clips, scale) {
    const facts = clips.map(({ rect, cornerRadii }) => {
        const [, value, tooltip] = placeFact("", rect, scale);
        return { value: `${value}, ${radiiText(cornerRadii, scale)}`, tooltip };
    });
    return ["Rounded clip", facts.map(({ value }) => value).join("; "), facts.map(({ tooltip }) => tooltip).join("; ")];
}

/** A list of names and values, of which an update only touches those that changed. */
class Facts {
    #rows = new Map();

    constructor() {
        this.element = element("dl", { class: "facts" });
    }

    /** Takes `[name, value, tooltip]` in the same order each time. A fact without a value is hidden. */
    update(facts) {
        for (const [name, value, tooltip = ""] of facts) {
            let row = this.#rows.get(name);
            if (!row) {
                row = { term: element("dt", null, name), description: element("dd"), value: null };
                this.#rows.set(name, row);
                this.element.append(row.term, row.description);
            }
            const isHidden = value === null || value === undefined || value === "";
            if (row.term.hidden !== isHidden) row.term.hidden = row.description.hidden = isHidden;
            if (!isHidden) setTooltip(row.description, tooltip);
            if (isHidden || row.value === value) continue;
            row.value = value;
            row.description.textContent = value;
        }
    }
}

/** The tiles of a layer as small cells, in the color of what rastered each one last. */
class TileMap {
    #key = null;

    constructor() {
        this.canvas = element("canvas", { class: "layer-tiles", role: "img" });
        this.legend = element("ul", { class: "layer-causes" });
        this.element = element("div", null, this.canvas, this.legend);
        this.element.hidden = true;
    }

    update({ tiles, rasterCounts }, causes) {
        const key = JSON.stringify([tiles, rasterCounts]);
        if (key === this.#key) return;
        this.#key = key;
        this.element.hidden = !tiles.length && !rasterCounts.some(Boolean);
        this.canvas.hidden = !tiles.length;
        if (tiles.length) this.#draw(tiles, causes);
        fill(
            this.legend,
            causes.map(
                (cause, index) =>
                    Boolean(rasterCounts[index]) &&
                    element(
                        "li",
                        null,
                        element("span", { class: "swatch", style: { background: colorOf(cause.color) } }),
                        nameOfCause(cause),
                        text("layer-count", rasterCounts[index].toLocaleString("en"))
                    )
            )
        );
    }

    #draw(tiles, causes) {
        const left = Math.min(...tiles.map(({ column }) => column));
        const top = Math.min(...tiles.map(({ row }) => row));
        const columns = Math.max(...tiles.map(({ column }) => column)) - left + 1;
        const rows = Math.max(...tiles.map(({ row }) => row)) - top + 1;
        // A layer can be long and thin, and the cells stay within what can be shown.
        const cell = Math.max(3, Math.min(22, Math.floor(240 / columns), Math.floor(200 / rows)));
        const width = Math.min(columns, 1000) * cell;
        const height = Math.min(rows, 1000) * cell;
        const scale = devicePixelRatio;
        Object.assign(this.canvas, { width: width * scale, height: height * scale });
        Object.assign(this.canvas.style, { width: `${width}px`, height: `${height}px` });
        const context = this.canvas.getContext("2d");
        context.scale(scale, scale);
        const unknown = getComputedStyle(this.canvas).color;
        for (const { column, row, isOneColor, lastRasterCause } of tiles) {
            context.fillStyle = causes[lastRasterCause] ? colorOf(causes[lastRasterCause].color) : unknown;
            // A tile of one color has no pixels to keep.
            context.globalAlpha = isOneColor ? 0.3 : 0.8;
            context.fillRect((column - left) * cell, (row - top) * cell, cell - 1, cell - 1);
        }
        this.canvas.setAttribute("aria-label", `${plural(tiles.length, "tile")} in ${columns} by ${rows} cells`);
    }
}

/** Calls `onInspect(owner)` for the element to show in Elements, and `onSelect(group)` for an effect. */
export class LayerDetails {
    #item = null;
    #parts = null;
    #onInspect;
    #onSelect;

    constructor({ onInspect, onSelect }) {
        this.#onInspect = onInspect;
        this.#onSelect = onSelect;
        this.element = element("div", { class: "layer-details" });
        this.show(null);
    }

    /** Shows an item, or brings what shows of it up to date. */
    show(item, model = null) {
        if (!item) {
            if (this.#item !== null || !this.#parts)
                fill(this.element, emptyState("Select a layer to see its details"));
            this.#item = null;
            this.#parts = {};
            return;
        }
        if (item !== this.#item) {
            this.#item = item;
            this.#build(item);
            this.element.scrollTop = 0;
        }
        const parts = this.#parts;
        setText(parts.name, item.name);
        if (item.isGroup) this.#updateGroup(item, model);
        else this.#updateLayer(item, model);
        this.#updateOwners(item);
    }

    #build(item) {
        const section = (title, ...content) => element("section", null, element("h3", null, title), content);
        const parts = (this.#parts = {
            name: element("h2", { class: "mono" }),
            why: element("p"),
            shownBy: element("p"),
            facts: new Facts(),
            owners: element("ul", { class: "layer-owners" }),
            effects: element("ul", { class: "layer-owners" }),
            tiles: new TileMap(),
            memory: new Facts(),
        });
        if (item.isGroup) {
            parts.ownersSection = section("Element", parts.owners);
            fill(this.element, parts.name, section("Effect", parts.why, parts.facts.element), parts.ownersSection);
            return;
        }
        parts.ownersSection = section("Elements", parts.owners);
        parts.effectsSection = section("Effects around it", parts.effects);
        fill(
            this.element,
            parts.name,
            section("Why it is a layer", parts.why),
            parts.ownersSection,
            parts.effectsSection,
            section("Place", parts.facts.element),
            section("Shown by", parts.shownBy),
            section("Tiles and memory", parts.memory.element, parts.tiles.element)
        );
    }

    #updateGroup(group, { scale }) {
        const { data } = group;
        setText(this.#parts.why, "It applies to everything in it as a whole.");
        this.#parts.facts.update([
            ["Opacity", data.opacity === 1 ? null : rounded(data.opacity)],
            ["Blend mode", data.blendMode === "normal" ? null : data.blendMode],
            ["Filter", data.hasFilter ? "Yes" : null],
            ["Backdrop filter", data.hasBackdropFilter ? "Yes" : null],
            ["Mask", data.hasMask ? "Yes" : null],
            ["Isolated", data.isIsolated ? "Yes" : null],
            ["Animated", data.isAnimated ? "Yes" : null],
            ["Made beforehand", data.isPrecomposited ? "Yes" : null],
            placeFact("Clip", data.clip, scale),
            roundedClipsFact(data.roundedClips, scale),
        ]);
    }

    #updateLayer(layer, model) {
        const { data } = layer;
        const { scale } = model;
        const { facts, memory, tiles, why, shownBy, effects, effectsSection } = this.#parts;
        setText(why, reasonsOf(layer, model.whyOneLayer).join(" "));
        setText(
            shownBy,
            data.whyNotWindowServer
                ? `${PRESENTERS[data.presenter]}. Not the window server: ${data.whyNotWindowServer}.`
                : `${PRESENTERS[data.presenter]}.`
        );
        facts.update([
            data.visibleRect.width > 0
                ? placeFact("In the viewport", data.visibleRect, scale)
                : ["In the viewport", "Not in view"],
            data.bounds.width > 0 ? placeFact("Holds", data.bounds, scale) : ["Holds", "Nothing"],
            placeFact("Can draw", data.reach, scale),
            ["Transform", transformText(data.matrix, scale)],
            placeFact("Clip", data.clip, scale),
            roundedClipsFact(data.roundedClips, scale),
        ]);
        const rasterCount = data.rasterCounts.reduce((total, count) => total + count, 0);
        const tileText = plural(data.tileCount, "tile");
        memory.update([
            ["Memory", data.memory === null ? "Held by its source" : formatSize(data.memory)],
            [
                "Tiles",
                data.kind !== "painted"
                    ? null
                    : data.oneColorTileCount
                      ? `${tileText}, ${data.oneColorTileCount.toLocaleString("en")} of one color`
                      : tileText,
            ],
            ["Rastered", data.kind === "painted" ? plural(rasterCount, "time") : null],
        ]);
        tiles.update(data, model.causes);

        const groups = [];
        for (let { group } = layer; group; group = group.group) groups.push(group);
        effectsSection.hidden = groups.length === 0;
        const key = groups.map(group => [group.id, group.name, group.effects].join()).join("\n");
        if (effects.key === key) return;
        effects.key = key;
        fill(
            effects,
            groups.map(group =>
                element(
                    "li",
                    null,
                    this.#link(group.name, () => this.#onSelect(group)),
                    " ",
                    text("layer-note", group.effects.join(", "))
                )
            )
        );
    }

    #updateOwners(item) {
        const { owners, ownersSection } = this.#parts;
        const shown = item.owners;
        ownersSection.hidden = shown.length === 0;
        const key = JSON.stringify(shown);
        if (owners.key === key) return;
        owners.key = key;
        fill(
            owners,
            shown.map(owner =>
                element(
                    "li",
                    null,
                    owner.domNodeId === null
                        ? text("mono", owner.element)
                        : this.#link(owner.element, () => this.#onInspect(owner))
                )
            )
        );
    }

    #link(label, onClick) {
        return element("button", { type: "button", class: "link-button mono", onclick: onClick }, label);
    }
}

export function setText(target, content) {
    if (target.textContent !== content) target.textContent = content;
}

/** Gives an element a tooltip, or takes it away. */
export function setTooltip(target, content) {
    if (!content) delete target.dataset.tooltip;
    else if (target.dataset.tooltip !== content) target.dataset.tooltip = content;
}
