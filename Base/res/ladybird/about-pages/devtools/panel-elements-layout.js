/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// What the page made of the styles of an element: its box, the lines of its flex or grid layout, and computed values.

import { isCustomProperty, isInitialValue } from "./css-model.js";
import { FilterField, element, fill, setPressed, showContextMenu, toolButton } from "./dom.js";
import { isGone } from "./protocol.js";

const HIGHLIGHTERS = { flex: "FlexboxHighlighter", grid: "CssGridHighlighter" };

// Shown for every element, next to what its rules set.
const ALWAYS_SHOWN = new Set(["display", "height", "position", "width"]);

/** The flex and grid lines that the page shows. Each has a highlighter of its own, as one only draws one element. */
export class Overlays {
    #target = null;
    #highlighters = new Map();
    #onChange;
    #onError;

    /** `onChange(actor)` runs when the lines of a node come or go, and `onError()` when they cannot be shown. */
    constructor({ onChange, onError }) {
        this.#onChange = onChange;
        this.#onError = onError;
    }

    setTarget(target) {
        const previous = this.#target;
        for (const highlighter of this.#highlighters.values()) this.#release(previous, highlighter);
        this.#target = target;
        this.#highlighters.clear();
    }

    isOn(actor) {
        return this.#highlighters.has(actor);
    }

    async toggle(actor, kind) {
        const target = this.#target;
        const highlighter = this.#highlighters.get(actor);
        if (highlighter) {
            this.#highlighters.delete(actor);
            this.#onChange(actor);
            return this.#release(target, highlighter);
        }
        const starting = this.#show(target, actor, HIGHLIGHTERS[kind]);
        this.#highlighters.set(actor, starting);
        this.#onChange(actor);
        if ((await starting) || this.#highlighters.get(actor) !== starting) return;
        this.#highlighters.delete(actor);
        this.#onChange(actor);
        if (!target.signal.aborted) this.#onError();
    }

    async #release(target, highlighter) {
        const actor = await highlighter;
        if (actor && !target.signal.aborted) target.requestActor(actor, "release").catch(() => {});
    }

    async #show(target, node, typeName) {
        try {
            const { highlighter } = await target.request("inspector", "getHighlighterByType", { typeName });
            const { value } = await target.requestActor(highlighter.actor, "show", { node, options: {} });
            return value === false ? null : highlighter.actor;
        } catch {
            return null;
        }
    }
}

const SIDES = ["top", "right", "bottom", "left"];

// At most two decimals, and none for whole numbers.
function pixels(value) {
    const number = parseFloat(value);
    return Number.isFinite(number) ? String(Math.round(number * 100) / 100) : null;
}

/** Shows the box and the computed values of an element. */
export class ComputedPane {
    #shell;
    #overlays;
    #target = null;
    #node = null;
    #computed = null;
    #winners = new Map();
    #showsAll = false;
    #rows = new Map();
    #serial = 0;
    #onReveal;

    /** `onReveal(name)` shows the declaration that a computed value comes from. */
    constructor({ shell, overlays, onReveal, onHover }) {
        this.#shell = shell;
        this.#overlays = overlays;
        this.#onReveal = onReveal;
        this.box = element("div", {
            class: "box",
            role: "group",
            "aria-label": "Box",
            onpointerenter: () => onHover(this.#node),
            onpointerleave: () => onHover(null),
        });
        this.overlayButton = toolButton({
            label: "Show lines",
            text: "Show lines",
            pressed: false,
            className: "overlay-toggle",
            onClick: () => this.#node && overlays.toggle(this.#node.actor, this.#node.layoutKind),
        });
        this.filter = new FilterField({ label: "Filter computed", onChange: () => this.#renderValues() });
        this.allButton = toolButton({
            label: "Show all properties",
            text: "All",
            pressed: false,
            onClick: () => {
                this.#showsAll = !this.#showsAll;
                setPressed(this.allButton, this.#showsAll);
                this.#renderValues();
            },
        });
        this.values = element("dl", { class: "computed mono", oncontextmenu: event => this.#showMenu(event) });
        this.values.addEventListener("click", event => this.#onClick(event));
        this.values.addEventListener("pointerover", ({ target: name }) => {
            if (!name.matches("dt")) return;
            if (name.scrollWidth > name.clientWidth) name.dataset.tooltip = name.textContent;
            else delete name.dataset.tooltip;
        });
        this.nothing = element("p", { class: "nothing", hidden: true });
        this.element = element(
            "div",
            { class: "computed-pane" },
            this.box,
            this.overlayButton,
            element("div", { class: "subbar sticky" }, this.filter.element, this.allButton),
            this.values,
            this.nothing
        );
        this.element.hidden = true;
    }

    setTarget(target) {
        this.#target = target;
    }

    /** The winning declarations by longhand, which tell what the rules of the element set. */
    setWinners(winners) {
        this.#winners = winners;
        if (this.#computed) this.#renderValues();
    }

    /** Shows a node, or nothing for null. Shows the same one again with its latest values. */
    async show(node) {
        const serial = ++this.#serial;
        const target = this.#target;
        if (!node || !target) {
            this.#node = null;
            this.element.hidden = true;
            return;
        }
        try {
            const [layout, { computed }] = await Promise.all([
                target.request("pageStyle", "getLayout", { node: node.actor }),
                target.request("pageStyle", "getComputed", { node: node.actor }),
            ]);
            if (serial !== this.#serial) return;
            this.#node = node;
            this.#computed = computed ?? {};
            // The tree hears of a change of an attribute, but not of what it does to the layout.
            if (layout.display) node.form.displayType = layout.display;
            this.element.hidden = false;
            this.#renderBox(layout);
            this.updateOverlay();
            this.#renderValues();
        } catch (error) {
            if (serial !== this.#serial || isGone(error)) return;
            this.#node = null;
            this.element.hidden = true;
        }
    }

    updateOverlay() {
        const kind = this.#node?.layoutKind ?? null;
        this.overlayButton.hidden = kind === null;
        if (kind === null) return;
        const isOn = this.#overlays.isOn(this.#node.actor);
        setPressed(this.overlayButton, isOn);
        this.overlayButton.lastElementChild.textContent = `${isOn ? "Hide" : "Show"} ${kind} lines`;
    }

    #renderBox(layout) {
        const width = pixels(layout.width);
        const height = pixels(layout.height);
        if (width === null || height === null) {
            fill(this.box, element("p", { class: "nothing" }, "This element has no box"));
            return;
        }
        const ring = (className, label, name, inner) => {
            const values = SIDES.map(side => pixels(layout[name(side)]) ?? "0");
            return element(
                "div",
                { class: `ring ${className}` },
                element("i", null, label),
                SIDES.map((side, index) =>
                    element("span", { class: `side ${side} ${values[index] === "0" ? "zero" : ""}` }, values[index])
                ),
                inner
            );
        };
        fill(
            this.box,
            ring(
                "m",
                "margin",
                side => `margin-${side}`,
                ring(
                    "b",
                    "border",
                    side => `border-${side}-width`,
                    ring(
                        "p",
                        "padding",
                        side => `padding-${side}`,
                        element("div", { class: "c" }, `${width}\u00a0× ${height}`)
                    )
                )
            )
        );
    }

    // Rows are kept by name, as most of them stay when another element is selected.
    #renderValues() {
        if (!this.#computed) return;
        const words = this.filter.value.toLowerCase().split(/\s+/).filter(Boolean);
        const names = Object.keys(this.#computed)
            .filter(name => {
                if (words.length) {
                    const content = `${name}: ${this.#computed[name].value}`.toLowerCase();
                    return words.every(word => content.includes(word));
                }
                return this.#showsAll || ALWAYS_SHOWN.has(name) || this.#isSet(name);
            })
            .sort((a, b) => isCustomProperty(a) - isCustomProperty(b) || (a < b ? -1 : a > b ? 1 : 0));
        const rows = names.map(name => {
            let row = this.#rows.get(name);
            if (!row) {
                const value = element("dd");
                row = { value, element: element("div", { "data-name": name }, element("dt", null, name), value) };
                this.#rows.set(name, row);
            }
            const value = String(this.#computed[name].value ?? "");
            if (row.shown !== value) {
                row.shown = value;
                const isColor = /^(?:#|rgb|hsl|hwb|lab|lch|ok|color\()/.test(value) && CSS.supports("color", value);
                fill(row.value, isColor && element("span", { class: "swatch", style: { background: value } }), value);
            }
            row.element.classList.toggle("set", this.#winners.has(name));
            return row.element;
        });
        const longestName = names.reduce((longest, name) => Math.max(longest, name.length), 0);
        this.values.style.setProperty("--name-length", `${longestName}ch`);
        this.values.replaceChildren(...rows);
        this.nothing.hidden = rows.length > 0;
        this.nothing.textContent = "No matching properties";
    }

    // A shorthand also resets what its value does not tell, which is of no interest.
    #isSet(name) {
        const winner = this.#winners.get(name);
        if (!winner) return false;
        return winner.declaration.name === name || !isInitialValue(name, this.#computed[name].value);
    }

    #nameAt(event) {
        return event.target.closest?.("[data-name]")?.dataset.name ?? null;
    }

    #onClick(event) {
        const name = this.#nameAt(event);
        if (name && event.target.closest("dt") && this.#winners.has(name) && getSelection().isCollapsed)
            this.#onReveal(name);
    }

    #showMenu(event) {
        const name = this.#nameAt(event);
        if (!name) return;
        const value = String(this.#computed[name].value ?? "");
        const copy = content => this.#shell.copy(content);
        showContextMenu(event, [
            this.#winners.has(name) && { label: "Show in styles", action: () => this.#onReveal(name) },
            null,
            { label: "Copy value", action: () => copy(value) },
            { label: "Copy declaration", action: () => copy(`${name}: ${value};`) },
        ]);
    }
}
