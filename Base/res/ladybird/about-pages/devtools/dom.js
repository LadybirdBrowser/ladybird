/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The only module that builds DOM. Text from the inspected page always ends up in text nodes or in attributes that
// cannot run script or load anything.

const SVG_NAMESPACE = "http://www.w3.org/2000/svg";

const ICONS = {
    pick: "M13.5 7V3.8a1.3 1.3 0 0 0-1.3-1.3H3.8a1.3 1.3 0 0 0-1.3 1.3v8.4a1.3 1.3 0 0 0 1.3 1.3H7M8 8l5.5 2-2.4 1.1L10 13.5z",
    error: "M8 2.5a5.5 5.5 0 1 1 0 11 5.5 5.5 0 0 1 0-11M8 5.2v3.2M8 10.8v.1",
    warning: "M8 2.6 14 13H2zM8 6.4v3M8 11.2v.1",
    information: "M8 2.5a5.5 5.5 0 1 1 0 11 5.5 5.5 0 0 1 0-11M8 7.6v3.2M8 5.2v.1",
    "dock-bottom":
        "M4 3h8a1.5 1.5 0 0 1 1.5 1.5v7A1.5 1.5 0 0 1 12 13H4a1.5 1.5 0 0 1-1.5-1.5v-7A1.5 1.5 0 0 1 4 3M2.5 9.5h11",
    "dock-right":
        "M4 3h8a1.5 1.5 0 0 1 1.5 1.5v7A1.5 1.5 0 0 1 12 13H4a1.5 1.5 0 0 1-1.5-1.5v-7A1.5 1.5 0 0 1 4 3M9.5 3v10",
    "dock-left":
        "M4 3h8a1.5 1.5 0 0 1 1.5 1.5v7A1.5 1.5 0 0 1 12 13H4a1.5 1.5 0 0 1-1.5-1.5v-7A1.5 1.5 0 0 1 4 3M6.5 3v10",
    "dock-window":
        "M6.5 5.5V4.3a1.3 1.3 0 0 1 1.3-1.3h4.4a1.3 1.3 0 0 1 1.3 1.3v4.4a1.3 1.3 0 0 1-1.3 1.3H11M3.8 6h5.4a1.3 1.3 0 0 1 1.3 1.3v4.4A1.3 1.3 0 0 1 9.2 13H3.8a1.3 1.3 0 0 1-1.3-1.3V7.3A1.3 1.3 0 0 1 3.8 6",
    close: "m4 4 8 8M12 4l-8 8",
    chevron: "M6 3.5 10.5 8 6 12.5",
    more: "m3.5 4 4 4-4 4M8.5 4l4 4-4 4",
    menu: "M3.5 7.5v1M3 8h1M8 7.5v1M7.5 8h1M12.5 7.5v1M12 8h1",
    add: "M8 3.5v9M3.5 8h9",
    check: "m3.5 8.4 3 3 6-6.6",
    search: "M7 2.8a4.2 4.2 0 1 1 0 8.4 4.2 4.2 0 0 1 0-8.4M10.2 10.2l3 3",
    clear: "M8 2.5a5.5 5.5 0 1 1 0 11 5.5 5.5 0 0 1 0-11M4.2 11.8l7.6-7.6",
    remove: "M3 4.5h10M6.2 4.5V3h3.6v1.5M4.4 4.5l.6 8.5h6l.6-8.5",
    copy: "M6 6h7v7.5H6zM10 6V2.5H3V10h3",
    reload: "M12.8 6.5A5.2 5.2 0 1 0 13.2 9M13.2 3v3.6H9.6",
    resume: "M5 3.5v9L12.5 8z",
    pause: "M5.5 3.5v9M10.5 3.5v9",
    "step-over": "M2.5 8.5a5.5 5.5 0 0 1 10.6-1.8M13.4 3.4v3.5H10M8 12v.1",
    "step-into": "M8 2.5v7M5 6.8l3 3 3-3M8 13v.1",
    "step-out": "M8 9.8v-7M5 5.5l3-3 3 3M8 13v.1",
    exception: "M5.7 2.5h4.6l3.2 3.2v4.6l-3.2 3.2H5.7l-3.2-3.2V5.7zM6.7 6v4M9.3 6v4",
    breakpoint: "M3.8 4.5h5.4L12.8 8l-3.6 3.5H3.8a1.3 1.3 0 0 1-1.3-1.3V5.8a1.3 1.3 0 0 1 1.3-1.3",
    "breakpoint-off": "M5.2 11.5H3.8a1.3 1.3 0 0 1-1.3-1.3V5.8M7 4.5h2.2L12.8 8l-1.9 1.9M3.2 3.2l9.6 9.6",
    layers: "M8 2.5 14 5.7 8 8.9 2 5.7zM2.3 8.3 8 11.3l5.7-3M2.3 10.8 8 13.8l5.7-3",
    "pick-layer": "M7 2.2l5.5 2.9L7 8 1.5 5.1zM1.8 8 6 10.2M9 8.6l5.5 2-2.4 1.1-1.1 2.4z",
    border: "M3.5 3.5h9v9h-9z",
    grid: "M3 3h10v10H3zM3 8h10M8 3v10",
    flash: "M9 2 4 9h3.5L7 14l5-7H8.5z",
    fit: "M6 2.8H2.8V6M10 2.8h3.2V6M6 13.2H2.8V10M10 13.2h3.2V10",
    braces: "M6.5 3C5 3 5 3.9 5 5.5S4.4 8 3.3 8C4.4 8 5 8.9 5 10.5S5 13 6.5 13M9.5 3C11 3 11 3.9 11 5.5S11.6 8 12.7 8C11.6 8 11 8.9 11 10.5S11 13 9.5 13",
    ignore: "M6.3 4.4A6 6 0 0 1 8 4.2c3.6 0 5.7 3.8 5.7 3.8a9 9 0 0 1-1.6 2M4.3 5.4A9 9 0 0 0 2.3 8S4.4 11.8 8 11.8a6 6 0 0 0 2.6-.6M3 3l10 10",
};

// Attributes that load a resource or run script are not for this module's callers to set, whatever the value is.
const REFUSED_ATTRIBUTE = /^(?:on|srcdoc$|href$|action$|formaction$|data$|xlink:)/i;
const SAFE_SOURCE = /^(?:data:image\/|resource:)/;

function setAttribute(target, name, value) {
    if (name === "class") {
        target.setAttribute("class", value);
    } else if (name === "style") {
        for (const [property, propertyValue] of Object.entries(value))
            target.style.setProperty(property, propertyValue);
    } else if (typeof value === "function" && name.startsWith("on")) {
        target.addEventListener(name.slice(2), value);
    } else if (REFUSED_ATTRIBUTE.test(name) || (name === "src" && !SAFE_SOURCE.test(value))) {
        throw new TypeError(`The attribute ${name} cannot be set here`);
    } else if (name === "value" || name === "checked" || name === "indeterminate") {
        target[name] = value;
    } else if (value === true) {
        target.setAttribute(name, "");
    } else {
        target.setAttribute(name, String(value));
    }
}

/**
 * Builds an element. Attributes that are null, undefined or false are left out; `style` is an object of properties, and
 * `on<event>` takes a function. Children are nodes, strings, numbers, or nested arrays of them.
 */
export function element(name, attributes = null, ...children) {
    const target = document.createElement(name);
    if (attributes) {
        for (const key in attributes) {
            const value = attributes[key];
            if (value !== null && value !== undefined && value !== false) setAttribute(target, key, value);
        }
    }
    append(target, children);
    return target;
}

function append(target, children) {
    for (const child of children) {
        if (child === null || child === undefined || child === false) continue;
        if (Array.isArray(child)) append(target, child);
        else if (child instanceof Node) target.appendChild(child);
        else target.appendChild(document.createTextNode(String(child)));
    }
}

/** Replaces the children of an element. */
export function fill(target, ...children) {
    target.textContent = "";
    append(target, children);
    return target;
}

/** A span of text in one of the style sheet's classes. */
export function text(className, content) {
    const target = document.createElement("span");
    target.className = className;
    target.textContent = content;
    return target;
}

export function icon(name) {
    const svg = document.createElementNS(SVG_NAMESPACE, "svg");
    svg.setAttribute("viewBox", "0 0 16 16");
    svg.setAttribute("aria-hidden", "true");
    const path = document.createElementNS(SVG_NAMESPACE, "path");
    path.setAttribute("d", ICONS[name] ?? "");
    svg.appendChild(path);
    return svg;
}

const styleSheets = new Map();

/** Loads a style sheet of the developer tools once. Resolves when it applies. */
export function loadStyleSheet(url) {
    const address = String(url);
    let loading = styleSheets.get(address);
    if (!loading) {
        loading = new Promise(resolve => {
            const link = document.createElement("link");
            link.rel = "stylesheet";
            // A panel without its styles is still of use, so a failure does not stop it.
            link.onload = link.onerror = () => resolve();
            link.href = address;
            document.head.append(link);
        });
        styleSheets.set(address, loading);
    }
    return loading;
}

/** Runs a callback at most once per frame, however often it is asked for. */
export class FrameTask {
    #callback;
    #request = 0;

    constructor(callback) {
        this.#callback = callback;
    }

    schedule() {
        if (this.#request !== 0) return;
        this.#request = requestAnimationFrame(() => {
            this.#request = 0;
            this.#callback();
        });
    }

    cancel() {
        if (this.#request !== 0) cancelAnimationFrame(this.#request);
        this.#request = 0;
    }
}

export const isMac = /Mac/.test(navigator.platform);
export const isWindows = /Win/.test(navigator.platform);

/** Whether only the platform's command key, Cmd or Ctrl, is held, with Shift where `shift` is true. */
export function hasCommandKey(event, { shift = false } = {}) {
    return (
        (isMac ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey) &&
        !event.altKey &&
        event.shiftKey === shift
    );
}

export function shortcutText(key, { shift = false } = {}) {
    if (isMac) return `${shift ? "⇧" : ""}⌘${key}`;
    return `Ctrl+${shift ? "Shift+" : ""}${key}`;
}

/** Copies text. Call it straight from a click or key event, as writing to the clipboard takes a user's gesture. */
export function copyText(value) {
    return navigator.clipboard.writeText(String(value).toWellFormed()).then(
        () => true,
        () => false
    );
}

/** A short name for an address, which is the last part of its path, or its host. */
export function nameOfURL(address) {
    const url = URL.parse(address);
    if (!url) return address;
    if (url.protocol === "data:") return `${address.slice(0, 40)}${address.length > 40 ? "…" : ""}`;
    const name = url.pathname.split("/").findLast(Boolean);
    if (!name) return url.host || address;
    try {
        return decodeURIComponent(name);
    } catch {
        return name;
    }
}

/** A number of bytes, in the unit that suits it. */
export function formatSize(bytes) {
    if (bytes < 1000) return `${bytes} B`;
    const units = ["kB", "MB", "GB"];
    let value = bytes / 1000;
    let unit = 0;
    while (value >= 999.5 && unit < units.length - 1) {
        value /= 1000;
        ++unit;
    }
    return `${value < 99.95 ? value.toFixed(1) : Math.round(value)} ${units[unit]}`;
}

/** A flat button of the bar and the sub-bars. With an icon only, the label is its tooltip. */
export function toolButton({
    label,
    icon: iconName = null,
    text: content = null,
    pressed = null,
    onClick,
    className = "",
}) {
    const button = element(
        "button",
        {
            type: "button",
            class: `tool ${className}`.trim(),
            "aria-label": content === label ? null : label,
            "data-tooltip": content === label ? null : label,
            "aria-pressed": pressed === null ? null : String(pressed),
            onclick: onClick,
        },
        iconName && icon(iconName),
        content !== null && element("span", null, content)
    );
    return button;
}

export function setPressed(button, pressed) {
    button.setAttribute("aria-pressed", String(pressed));
}

/** A quiet message in the middle of an empty area. */
export function emptyState(message, action = null) {
    return element(
        "div",
        { class: "empty" },
        element("p", null, message),
        action &&
            element("button", { type: "button", class: "secondary-button", onclick: action.onClick }, action.label)
    );
}

/** A search field. `onChange(value)` runs at most once per frame. */
export class FilterField {
    #onChange;
    #value = "";
    #task = new FrameTask(() => this.#apply());

    constructor({ label, onChange, className = "" }) {
        this.#onChange = onChange;
        this.input = element("input", {
            type: "search",
            class: "search-input",
            placeholder: label,
            "aria-label": label,
            autocomplete: "off",
            spellcheck: "false",
            oninput: () => this.#task.schedule(),
            onkeydown: event => this.#onKeyDown(event),
        });
        this.status = element("span", { class: "filter-status", role: "status" });
        const mark = icon("search");
        mark.classList.add("search-icon");
        this.element = element(
            "label",
            { class: `search-container filter ${className}`.trim() },
            mark,
            this.input,
            this.status
        );
    }

    get value() {
        return this.#value;
    }

    set value(value) {
        this.input.value = value;
        this.#apply();
    }

    focus() {
        this.input.focus();
        this.input.select();
    }

    #apply() {
        const value = this.input.value;
        if (value === this.#value) return;
        this.#value = value;
        this.#onChange(value);
    }

    #onKeyDown(event) {
        if (event.key === "Escape" && this.input.value !== "") {
            event.preventDefault();
            event.stopPropagation();
            this.value = "";
        } else if (event.key === "Enter") {
            this.#apply();
        }
    }
}

/**
 * Tabs with arrow keys. Tabs that do not fit move into a menu, and the selected one always shows. Panels of the tabs
 * are the caller's: give each one the id `panelId(id)` and the role "tabpanel".
 */
export class TabBar {
    #tabs = new Map();
    #selected = null;
    #onSelect;
    #more;
    #prefix;
    #available = Infinity;
    #observer;
    static #count = 0;

    constructor({ label, tabs, selected = null, onSelect }) {
        this.#onSelect = onSelect;
        this.#prefix = `tabs${++TabBar.#count}`;
        this.#more = toolButton({
            label: "More",
            icon: "more",
            className: "tabs-more",
            onClick: () => this.#showMore(),
        });
        this.#more.setAttribute("aria-haspopup", "menu");
        this.#more.hidden = true;
        this.list = element("div", {
            class: "tabs",
            role: "tablist",
            "aria-label": label,
            onkeydown: event => this.#onKeyDown(event),
        });
        this.element = element("div", { class: "tab-bar" }, this.list, this.#more);
        for (const { id, label: tabLabel } of tabs) {
            const button = element(
                "button",
                {
                    type: "button",
                    role: "tab",
                    id: `${this.#prefix}-tab-${id}`,
                    "aria-controls": this.panelId(id),
                    "aria-selected": "false",
                    tabindex: "-1",
                    onclick: () => this.select(id),
                },
                tabLabel
            );
            this.#tabs.set(id, { id, label: tabLabel, button, width: 0 });
            this.list.append(button);
        }
        this.#observer = new ResizeObserver(entries => this.#onResize(entries.at(-1).contentRect.width));
        this.#observer.observe(this.element);
        this.#mark(selected ?? tabs[0]?.id ?? null);
    }

    panelId(id) {
        return `${this.#prefix}-panel-${id}`;
    }

    get selected() {
        return this.#selected;
    }

    get ids() {
        return [...this.#tabs.keys()];
    }

    select(id, { focus = false } = {}) {
        if (!this.#tabs.has(id)) return;
        const changed = id !== this.#selected;
        this.#mark(id);
        if (focus) this.#tabs.get(id).button.focus();
        if (changed) this.#onSelect(id);
    }

    selectRelative(offset, options) {
        const ids = this.ids;
        const index = ids.indexOf(this.#selected);
        this.select(ids[(index + offset + ids.length) % ids.length], options);
    }

    dispose() {
        this.#observer.disconnect();
    }

    #mark(id) {
        const previous = this.#tabs.get(this.#selected)?.button;
        previous?.setAttribute("aria-selected", "false");
        previous?.setAttribute("tabindex", "-1");
        this.#selected = id;
        const current = this.#tabs.get(id)?.button;
        current?.setAttribute("aria-selected", "true");
        current?.setAttribute("tabindex", "0");
        this.#arrange();
    }

    #onKeyDown(event) {
        if (event.altKey || event.ctrlKey || event.metaKey) return;
        const ids = this.ids;
        if (event.key === "ArrowRight") this.selectRelative(1, { focus: true });
        else if (event.key === "ArrowLeft") this.selectRelative(-1, { focus: true });
        else if (event.key === "Home") this.select(ids[0], { focus: true });
        else if (event.key === "End") this.select(ids.at(-1), { focus: true });
        else return;
        event.preventDefault();
        event.stopPropagation();
    }

    #onResize(width) {
        // The widths of the labels do not change, so they are measured once, while every tab still shows.
        const tabs = [...this.#tabs.values()];
        if (width > 0 && tabs.some(tab => tab.width === 0 && !tab.button.hidden)) {
            for (const tab of tabs) tab.width ||= tab.button.getBoundingClientRect().width + 2;
        }
        this.#available = width;
        this.#arrange();
    }

    #arrange() {
        const tabs = [...this.#tabs.values()];
        const total = tabs.reduce((sum, tab) => sum + tab.width, 0);
        const overflows = total > this.#available;
        let room = overflows ? this.#available - 30 - (this.#tabs.get(this.#selected)?.width ?? 0) : Infinity;
        for (const tab of tabs) {
            if (tab.id === this.#selected) {
                tab.button.hidden = false;
                continue;
            }
            room -= tab.width;
            tab.button.hidden = room < 0;
            // Once one tab is out, those after it go too, so the order stays clear.
            if (room < 0) room = -Infinity;
        }
        this.#more.hidden = !overflows;
    }

    #showMore() {
        const items = [...this.#tabs.values()]
            .filter(tab => tab.button.hidden)
            .map(tab => ({ label: tab.label, action: () => this.select(tab.id, { focus: true }) }));
        showMenu(items, { anchor: this.#more });
    }
}

/** A few options of which one applies, as the kinds of request in the network panel. */
export class ChoiceBar {
    #buttons = new Map();
    #value;
    #onChange;

    constructor({ label, options, value, onChange }) {
        this.#onChange = onChange;
        this.element = element("div", {
            class: "tabs choices",
            role: "radiogroup",
            "aria-label": label,
            onkeydown: event => this.#onKeyDown(event),
        });
        for (const option of options) {
            const button = element(
                "button",
                {
                    type: "button",
                    role: "radio",
                    "aria-checked": "false",
                    tabindex: "-1",
                    onclick: () => this.#choose(option.value),
                },
                option.label
            );
            this.#buttons.set(option.value, button);
            this.element.append(button);
        }
        this.value = value;
    }

    get value() {
        return this.#value;
    }

    set value(value) {
        this.#value = value;
        for (const [optionValue, button] of this.#buttons) {
            button.setAttribute("aria-checked", String(optionValue === value));
            button.setAttribute("tabindex", optionValue === value ? "0" : "-1");
        }
    }

    #choose(value) {
        if (value === this.#value) return;
        this.value = value;
        this.#onChange(value);
    }

    #onKeyDown(event) {
        const offset = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 }[event.key];
        if (!offset) return;
        event.preventDefault();
        const values = [...this.#buttons.keys()];
        const value = values[(values.indexOf(this.#value) + offset + values.length) % values.length];
        this.#choose(value);
        this.#buttons.get(value).focus();
    }
}

/** A choice bar for a sub-bar of the class "filter-bar". Where that is narrow, a button with a menu takes its place. */
export class FilterChoices {
    #options;
    #bar;
    #current = element("span");
    #onChange;

    constructor({ label, options, value, onChange }) {
        this.#options = options;
        this.#onChange = onChange;
        this.#bar = new ChoiceBar({ label, options, value, onChange: () => this.#changed() });
        const button = element(
            "button",
            {
                type: "button",
                class: "tool choice-menu",
                "aria-label": label,
                "aria-haspopup": "menu",
                onclick: () =>
                    showMenu(
                        options.map(option => ({
                            label: option.label,
                            checked: option.value === this.value,
                            action: () => {
                                this.value = option.value;
                                this.#onChange(option.value);
                            },
                        })),
                        { anchor: button }
                    ),
            },
            this.#current,
            icon("chevron")
        );
        this.element = element("div", { class: "filter-choices" }, this.#bar.element, button);
        this.value = value;
    }

    get value() {
        return this.#bar.value;
    }

    set value(value) {
        this.#bar.value = value;
        this.#current.textContent = this.#options.find(option => option.value === value)?.label ?? "";
    }

    #changed() {
        this.value = this.#bar.value;
        this.#onChange(this.value);
    }
}

const MINIMUM_PANE_SIZE = 120;
const KEYBOARD_RESIZE_STEP = 16;

/**
 * Areas side by side, with dividers to drag. One pane, the flexible one, takes the space that the others leave. Below
 * `stackBelow` pixels of width the panes stack. Sizes are kept per direction under `settings` with the key `split.<id>`.
 *
 * Each pane is `{ element, label, size, minimum, flexible, hideWhenStacked, shareWhenStacked }`.
 */
export class SplitView {
    #id;
    #direction;
    #stackBelow;
    #settings;
    #panes;
    #dividers = [];
    #bounds = { width: 0, height: 0 };
    #stacked = false;
    #roomForFixedPanes = Infinity;
    #observer;

    constructor({ id, panes, direction = "row", stackBelow = 760, settings = null, className = "" }) {
        this.#id = id;
        this.#direction = direction;
        this.#stackBelow = direction === "row" ? stackBelow : 0;
        this.#settings = settings;
        this.#panes = panes.map(pane => ({
            minimum: MINIMUM_PANE_SIZE,
            flexible: false,
            hideWhenStacked: false,
            shareWhenStacked: 0.5,
            hidden: false,
            ...pane,
        }));
        this.element = element("div", { class: `split ${className}`.trim() });
        const flexibleIndex = this.#panes.findIndex(pane => pane.flexible);
        for (const [index, pane] of this.#panes.entries()) {
            pane.element.classList.add("split-pane");
            if (index > 0)
                this.#dividers.push(
                    this.#createDivider(index > flexibleIndex ? index : index - 1, index > flexibleIndex ? -1 : 1)
                );
            this.element.append(...(index > 0 ? [this.#dividers.at(-1).element] : []), pane.element);
        }
        this.#observer = new ResizeObserver(entries => {
            const { width, height } = entries.at(-1).contentRect;
            if (width === 0 || height === 0) return;
            this.#bounds = { width, height };
            this.#apply();
        });
        this.#observer.observe(this.element);
        this.#apply();
    }

    get stacked() {
        return this.#stacked;
    }

    setPaneHidden(index, hidden) {
        this.#panes[index].hidden = hidden;
        this.#apply();
    }

    dispose() {
        this.#observer.disconnect();
    }

    get #isColumn() {
        return this.#direction === "column" || this.#stacked;
    }

    get #settingsKey() {
        return `split.${this.#id}${this.#isColumn && this.#direction === "row" ? ".stacked" : ""}`;
    }

    #sizes() {
        const saved = this.#settings?.get(this.#settingsKey);
        const length = this.#isColumn ? this.#bounds.height : this.#bounds.width;
        return this.#panes.map((pane, index) => {
            const size = Array.isArray(saved) && Number.isFinite(saved[index]) ? saved[index] : pane.size;
            // A size that was meant for a width says nothing about a height, so a stacked pane starts at a share.
            return size !== undefined && (Array.isArray(saved) || !this.#stacked)
                ? size
                : Math.round(length * pane.shareWhenStacked);
        });
    }

    #apply() {
        this.#stacked = this.#stackBelow > 0 && this.#bounds.width > 0 && this.#bounds.width < this.#stackBelow;
        const column = this.#isColumn;
        this.element.classList.toggle("column", column);
        const length = column ? this.#bounds.height : this.#bounds.width;
        const sizes = this.#sizes();
        const shown = this.#panes.map(pane => !pane.hidden && !(this.#stacked && pane.hideWhenStacked));
        const flexibleIndex = this.#panes.findIndex(pane => pane.flexible);

        // The flexible pane keeps its minimum for as long as the others can give way.
        let room =
            length > 0
                ? length - (shown[flexibleIndex] ? Math.min(this.#panes[flexibleIndex].minimum, length / 2) : 0)
                : Infinity;
        // Panes that do not fit beside it get narrower together, and not the last one alone.
        const fixed = this.#panes.flatMap((pane, index) =>
            shown[index] && !pane.flexible ? [Math.max(sizes[index], pane.minimum)] : []
        );
        this.#roomForFixedPanes = room;
        const scale = Math.min(1, room / fixed.reduce((sum, size) => sum + size, 0));
        const tracks = [];
        for (const [index, pane] of this.#panes.entries()) {
            pane.element.hidden = !shown[index];
            const divider = this.#dividers[index - 1];
            if (divider) {
                divider.element.hidden = !shown[index] || !shown.slice(0, index).includes(true);
                divider.element.setAttribute("aria-orientation", column ? "horizontal" : "vertical");
                if (!divider.element.hidden) tracks.push("1px");
            }
            if (!shown[index]) continue;
            if (pane.flexible) {
                tracks.push("minmax(0, 1fr)");
                continue;
            }
            pane.current = Math.max(0, Math.min(Math.max(sizes[index] * scale, pane.minimum), room));
            room -= pane.current;
            tracks.push(`${pane.current}px`);
        }
        // With the flexible pane hidden, the last one that shows takes its place.
        if (!shown[flexibleIndex] && tracks.length) tracks[tracks.length - 1] = "minmax(0, 1fr)";
        this.element.style.gridTemplateColumns = column ? "minmax(0, 1fr)" : tracks.join(" ");
        this.element.style.gridTemplateRows = column ? tracks.join(" ") : "minmax(0, 1fr)";
        for (const divider of this.#dividers) {
            divider.element.setAttribute(
                "aria-valuenow",
                String(Math.round(this.#panes[divider.paneIndex].current ?? 0))
            );
        }
    }

    #resize(paneIndex, size) {
        const pane = this.#panes[paneIndex];
        const sizes = this.#sizes();
        // The other panes stay as they show, so the divider stays under the pointer.
        let room = this.#roomForFixedPanes;
        for (const [index, other] of this.#panes.entries()) {
            if (index === paneIndex || other.flexible || other.element.hidden) continue;
            sizes[index] = Math.round(other.current ?? sizes[index]);
            room -= sizes[index];
        }
        sizes[paneIndex] = Math.round(Math.max(pane.minimum, Math.min(size, room)));
        this.#settings?.set(this.#settingsKey, sizes);
        pane.size = sizes[paneIndex];
        this.#apply();
    }

    #createDivider(paneIndex, sign) {
        const defaultSize = this.#panes[paneIndex].size;
        const divider = element("div", {
            class: "divider",
            role: "separator",
            tabindex: "0",
            "aria-label": this.#panes[paneIndex].label ? `Resize ${this.#panes[paneIndex].label}` : "Resize",
        });
        divider.addEventListener("pointerdown", event => {
            if (event.button !== 0) return;
            event.preventDefault();
            divider.setPointerCapture(event.pointerId);
            const start = this.#isColumn ? event.clientY : event.clientX;
            const startSize = this.#panes[paneIndex].current ?? 0;
            let size = startSize;
            const task = new FrameTask(() => this.#resize(paneIndex, size));
            const controller = new AbortController();
            const options = { signal: controller.signal };
            const onMove = moveEvent => {
                size = startSize + sign * ((this.#isColumn ? moveEvent.clientY : moveEvent.clientX) - start);
                task.schedule();
            };
            divider.addEventListener("pointermove", onMove, options);
            for (const type of ["pointerup", "pointercancel", "lostpointercapture"]) {
                divider.addEventListener(type, () => controller.abort(), options);
            }
        });
        divider.addEventListener("dblclick", () => {
            if (defaultSize !== undefined) this.#resize(paneIndex, defaultSize);
        });
        divider.addEventListener("keydown", event => {
            const forward = this.#isColumn ? "ArrowDown" : "ArrowRight";
            const backward = this.#isColumn ? "ArrowUp" : "ArrowLeft";
            if (event.key !== forward && event.key !== backward) return;
            event.preventDefault();
            const step = (event.key === forward ? 1 : -1) * sign * KEYBOARD_RESIZE_STEP;
            this.#resize(paneIndex, (this.#panes[paneIndex].current ?? 0) + step);
        });
        return { element: divider, paneIndex };
    }
}

function placeFloating(target, { anchor = null, x = 0, y = 0, above = false, alignEnd = false }) {
    const margin = 6;
    const { width, height } = target.getBoundingClientRect();
    let left = x;
    let top = y;
    if (anchor) {
        const rect = anchor.getBoundingClientRect();
        left = alignEnd ? rect.right - width : rect.left;
        const below = rect.bottom + 4;
        const over = rect.top - height - 4;
        const fitsBelow = below + height <= innerHeight - margin;
        top = (above && over >= margin) || (!fitsBelow && over >= margin) ? over : below;
    } else if (y + height > innerHeight - margin) {
        top = y - height;
    }
    target.style.left = `${Math.round(Math.max(margin, Math.min(left, innerWidth - width - margin)))}px`;
    target.style.top = `${Math.round(Math.max(margin, Math.min(top, innerHeight - height - margin)))}px`;
}

let closeOpenMenu = null;

/**
 * Shows a menu at a point, `{ x, y }`, or next to an element, `{ anchor }`. Items are
 * `{ label, action, shortcut, checked, disabled }`, null for a separator, and false for an item to leave out. An item
 * with a boolean `checked` shows a check mark.
 */
export function showMenu(items, position) {
    closeOpenMenu?.();
    hideTooltip();

    const entries = items.filter(item => item !== false && item !== undefined);
    // Separators only go between items.
    const shown = entries.filter(
        (item, index) => item || (entries.slice(0, index).some(Boolean) && entries[index + 1])
    );
    if (!shown.some(Boolean)) return;
    const hasChecks = shown.some(item => typeof item?.checked === "boolean");

    const previousFocus = document.activeElement;
    const controller = new AbortController();
    const close = ({ restoreFocus = true } = {}) => {
        if (closeOpenMenu !== close) return;
        closeOpenMenu = null;
        controller.abort();
        menu.remove();
        position.anchor?.setAttribute("aria-expanded", "false");
        if (restoreFocus) previousFocus?.focus?.({ preventScroll: true });
    };

    const buttons = [];
    const menu = element(
        "div",
        { class: "menu-dropdown menu", role: "menu", tabindex: "-1" },
        shown.map(item => {
            if (!item) return element("hr", { role: "separator" });
            const button = element(
                "button",
                {
                    type: "button",
                    class: "menu-item",
                    role: typeof item.checked === "boolean" ? "menuitemcheckbox" : "menuitem",
                    "aria-checked": typeof item.checked === "boolean" ? String(item.checked) : null,
                    "aria-disabled": item.disabled ? "true" : null,
                    tabindex: "-1",
                    onclick: () => {
                        if (item.disabled) return;
                        close();
                        item.action?.();
                    },
                    onpointermove: () => document.activeElement !== button && button.focus({ preventScroll: true }),
                },
                hasChecks && element("span", { class: "menu-check" }, item.checked === true && icon("check")),
                element("span", { class: "menu-label" }, item.label),
                item.shortcut && element("span", { class: "menu-shortcut" }, item.shortcut)
            );
            buttons.push(button);
            return button;
        })
    );

    const options = { signal: controller.signal };
    menu.addEventListener("keydown", event => {
        event.stopPropagation();
        const index = buttons.indexOf(document.activeElement);
        let next = null;
        if (event.key === "ArrowDown") next = (index + 1) % buttons.length;
        else if (event.key === "ArrowUp") next = (Math.max(index, 0) - 1 + buttons.length) % buttons.length;
        else if (event.key === "Home") next = 0;
        else if (event.key === "End") next = buttons.length - 1;
        else if (event.key === "Escape" || event.key === "Tab") close();
        else if (event.key.length === 1 && event.key !== " " && !event.ctrlKey && !event.metaKey) {
            const order = buttons.slice(index + 1).concat(buttons.slice(0, index + 1));
            const match = order.find(button =>
                button.querySelector(".menu-label").textContent.toLowerCase().startsWith(event.key.toLowerCase())
            );
            next = match ? buttons.indexOf(match) : null;
        } else return;
        event.preventDefault();
        if (next !== null) buttons[next].focus({ preventScroll: true });
    });
    menu.addEventListener("contextmenu", event => event.preventDefault());
    addEventListener("pointerdown", event => !menu.contains(event.target) && close({ restoreFocus: false }), {
        ...options,
        capture: true,
    });
    addEventListener("blur", event => event.target === window && close(), options);
    addEventListener("resize", () => close(), options);

    closeOpenMenu = close;
    document.body.append(menu);
    position.anchor?.setAttribute("aria-expanded", "true");
    placeFloating(menu, position);
    if (position.anchor) buttons[0].focus({ preventScroll: true });
    else menu.focus({ preventScroll: true });
}

/** Shows a context menu for a contextmenu event, at the pointer or, from the keyboard, at the element. */
export function showContextMenu(event, items) {
    event.preventDefault();
    event.stopPropagation();
    if (event.clientX === 0 && event.clientY === 0 && event.target instanceof Element)
        showMenu(items, { anchor: event.target });
    else showMenu(items, { x: event.clientX, y: event.clientY });
}

const TOOLTIP_DELAY = 450;
let tooltip = null;
let tooltipTarget = null;
let tooltipTimer = 0;

export function hideTooltip() {
    clearTimeout(tooltipTimer);
    tooltipTarget = null;
    if (tooltip) tooltip.hidden = true;
}

/** Shows content next to an element until the pointer or the focus leaves it. */
export function showTooltip(target, ...content) {
    if (!tooltip) {
        tooltip = element("div", { class: "tooltip", role: "tooltip", id: "tooltip" });
        document.body.append(tooltip);
    }
    tooltipTarget = target;
    fill(tooltip, ...content);
    tooltip.hidden = false;
    placeFloating(tooltip, { anchor: target });
}

/** Gives every element with a `data-tooltip` attribute a tooltip, now and later. */
export function installTooltips(root = document) {
    const enter = (event, delay) => {
        const target = event.target instanceof Element ? event.target.closest("[data-tooltip]") : null;
        if (target === tooltipTarget) return;
        hideTooltip();
        if (!target) return;
        tooltipTarget = target;
        tooltipTimer = setTimeout(() => {
            if (target.isConnected && target.dataset.tooltip) showTooltip(target, target.dataset.tooltip);
        }, delay);
    };
    root.addEventListener("pointerover", event => enter(event, TOOLTIP_DELAY));
    root.addEventListener("focusin", event => event.target.matches?.(":focus-visible") && enter(event, 0));
    root.addEventListener("focusout", hideTooltip);
    root.addEventListener("pointerdown", hideTooltip, true);
    root.addEventListener("keydown", event => event.key !== "Shift" && hideTooltip(), true);
    root.addEventListener("scroll", hideTooltip, true);
    document.documentElement.addEventListener("pointerleave", hideTooltip);
}

const MAXIMUM_COMPLETIONS = 200;

/**
 * Offers completions for a text field. `complete(value, cursor)` gives, now or later, `{ matches, length }`: the
 * strings, and how many characters before the cursor they replace; or null. Tab takes the first match. Enter takes one
 * only after an arrow key chose it, unless `preselect` is set.
 */
export class Completions {
    #input;
    #complete;
    #preselect;
    #above;
    #popup = null;
    #matches = [];
    #replaceLength = 0;
    #index = -1;
    #serial = 0;
    #busy = false;
    #again = false;
    static #count = 0;

    constructor(input, { complete, preselect = false, above = false }) {
        this.#input = input;
        this.#complete = complete;
        this.#preselect = preselect;
        this.#above = above;
        this.id = `completions${++Completions.#count}`;
        input.setAttribute("role", "combobox");
        input.setAttribute("aria-autocomplete", "list");
        input.setAttribute("aria-expanded", "false");
        // The field's owner reads the keys as well, so this looks at them first.
        input.addEventListener("keydown", event => this.#onKeyDown(event), true);
        input.addEventListener("input", () => this.update());
        input.addEventListener("blur", () => this.close());
    }

    get isOpen() {
        return this.#popup !== null;
    }

    close() {
        ++this.#serial;
        this.#again = false;
        this.#popup?.remove();
        this.#popup = null;
        this.#index = -1;
        this.#input.setAttribute("aria-expanded", "false");
        this.#input.removeAttribute("aria-activedescendant");
    }

    // One question is open at a time, and the text at the time of its answer decides whether to ask again.
    async update() {
        if (this.#busy) {
            this.#again = true;
            return;
        }
        this.#busy = true;
        do {
            this.#again = false;
            const serial = ++this.#serial;
            const cursor = this.#input.selectionStart;
            let completion = null;
            try {
                if (cursor === this.#input.selectionEnd) completion = await this.#complete(this.#input.value, cursor);
            } catch {}
            if (serial !== this.#serial || this.#again) continue;
            if (completion?.matches?.length) this.#show(completion);
            else this.close();
        } while (this.#again);
        this.#busy = false;
    }

    #show({ matches, length }) {
        this.#matches = matches.slice(0, MAXIMUM_COMPLETIONS);
        this.#replaceLength = length;
        if (!this.#popup) {
            this.#popup = element("div", {
                class: "completions mono",
                role: "listbox",
                id: this.id,
                // The field keeps the focus.
                onpointerdown: event => event.preventDefault(),
                onclick: event => {
                    const index = [...this.#popup.children].indexOf(event.target.closest("[role=option]"));
                    if (index >= 0) this.#accept(index);
                },
            });
            document.body.append(this.#popup);
        }
        fill(
            this.#popup,
            this.#matches.map((match, index) =>
                element(
                    "div",
                    { role: "option", id: `${this.id}-${index}`, "aria-selected": "false" },
                    element("b", null, match.slice(0, length)),
                    match.slice(length)
                )
            )
        );
        this.#input.setAttribute("aria-expanded", "true");
        this.#input.setAttribute("aria-controls", this.id);
        this.#index = -1;
        placeFloating(this.#popup, { anchor: this.#input, above: this.#above });
        if (this.#preselect) this.#choose(0);
    }

    #choose(index) {
        const options = this.#popup.children;
        options[this.#index]?.setAttribute("aria-selected", "false");
        this.#index = index;
        options[index].setAttribute("aria-selected", "true");
        options[index].scrollIntoView({ block: "nearest" });
        this.#input.setAttribute("aria-activedescendant", options[index].id);
    }

    #accept(index) {
        const match = this.#matches[index];
        const end = this.#input.selectionStart;
        this.#input.setRangeText(match, end - this.#replaceLength, end, "end");
        this.close();
        this.#input.dispatchEvent(new CustomEvent("completed"));
    }

    #onKeyDown(event) {
        if (event.isComposing) return;
        if (!this.isOpen) {
            // An answer that is still on its way is about text that Enter or Escape is done with.
            if (event.key === "Enter" || event.key === "Escape") ++this.#serial;
            return;
        }
        const count = this.#matches.length;
        if (event.key === "ArrowDown") this.#choose((this.#index + 1) % count);
        else if (event.key === "ArrowUp") this.#choose((Math.max(this.#index, 0) - 1 + count) % count);
        else if (event.key === "Escape") this.close();
        else if (event.key === "Tab" && !event.shiftKey) this.#accept(Math.max(this.#index, 0));
        else if (event.key === "Enter" && this.#index >= 0) this.#accept(this.#index);
        else {
            if (event.key === "ArrowLeft" || event.key === "ArrowRight" || event.key === "Enter") this.close();
            return;
        }
        event.preventDefault();
        event.stopImmediatePropagation();
    }
}

/**
 * Edits a piece of text in place. The editor lies over `anchor`, in the scrolled content that holds it, so the row
 * below may be drawn again meanwhile. Enter, Tab and leaving the field commit, and Escape cancels.
 *
 * `commit(value, { move, changed })` gets "next" or "previous" in `move` after Tab and Shift+Tab, and "down" after
 * Enter. `changed` tells whether the user changed the value.
 */
export function editInline(
    anchor,
    { value, label, multiline = false, select = "all", complete = null, preselect = false, commit, cancel = null }
) {
    const host = anchor.closest(".scroll-content") ?? anchor.offsetParent ?? document.body;
    const hostRect = host.getBoundingClientRect();
    const rect = anchor.getBoundingClientRect();
    const previousFocus = document.activeElement;
    let done = false;

    const input = element(multiline ? "textarea" : "input", {
        type: multiline ? null : "text",
        class: "inline-editor mono",
        "aria-label": label,
        autocomplete: "off",
        spellcheck: "false",
        value,
    });
    input.style.left = `${rect.left - hostRect.left}px`;
    input.style.top = `${rect.top - hostRect.top}px`;
    input.style.minWidth = `${Math.max(rect.width, 24)}px`;
    input.style.minHeight = `${rect.height}px`;
    // It ends where the view does, and at least shows a few words.
    const viewRight = (host.parentElement ?? host).getBoundingClientRect().right;
    input.style.maxWidth = `${Math.max(viewRight - rect.left - 8, 120)}px`;
    // The old text would show next to a shorter new one.
    anchor.style.visibility = "hidden";

    // The field itself may change the value, as one line has no line breaks.
    const initialValue = input.value;
    const finish = (accepted, move = null, restoreFocus = true) => {
        if (done) return;
        done = true;
        completions?.close();
        const result = input.value;
        input.remove();
        anchor.style.visibility = "";
        if (restoreFocus) previousFocus?.focus?.({ preventScroll: true });
        if (accepted) commit(result, { move, changed: result !== initialValue });
        else cancel?.();
    };
    const completions = complete ? new Completions(input, { complete, preselect }) : null;

    input.addEventListener("keydown", event => {
        event.stopPropagation();
        if (event.isComposing) return;
        if (event.key === "Escape") finish(false);
        else if (event.key === "Enter" && (!multiline || hasCommandKey(event))) finish(true, multiline ? null : "down");
        else if (event.key === "Tab" && !multiline) finish(true, event.shiftKey ? "previous" : "next");
        else return;
        event.preventDefault();
    });
    input.addEventListener("blur", () => finish(true, null, false));

    host.append(input);
    // The box of the text is not as high as its line, and the new text has to be where the old was.
    if (!multiline)
        input.style.top = `${rect.top - hostRect.top - Math.max(0, input.offsetHeight - rect.height) / 2}px`;
    input.focus({ preventScroll: true });
    if (select === "all") input.select();
    else input.setSelectionRange(input.value.length, input.value.length);
    return { element: input, commit: () => finish(true), cancel: () => finish(false) };
}
