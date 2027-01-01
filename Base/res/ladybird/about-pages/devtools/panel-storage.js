/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// What the page keeps in the browser: cookies, local and session storage, and indexed databases.

import {
    ChoiceBar,
    FilterField,
    FrameTask,
    SplitView,
    editInline,
    element,
    emptyState,
    fill,
    icon,
    loadStyleSheet,
    shortcutText,
    showContextMenu,
    showMenu,
    text,
    toolButton,
} from "./dom.js";
import { tokenizer } from "./highlight-js.js";
import { MAXIMUM_LENGTH_TO_LAY_OUT, prettyPrint } from "./pretty-print.js";
import { isGone } from "./protocol.js";
import { TextView } from "./text-view.js";
import { Tree } from "./tree.js";
import { VirtualTable } from "./virtual-list.js";

// The server gives no more at once.
const PAGE_SIZE = 50;
const MAXIMUM_LOADED_AT_ONCE = 1000;
const MAXIMUM_CELL_LENGTH = 1000;
// More than this goes in a field of several lines.
const LONG_VALUE = 300;

const KINDS = [
    { type: "cookies", label: "Cookies", empty: "No cookies" },
    { type: "local-storage", label: "Local storage", empty: "Nothing stored" },
    { type: "session-storage", label: "Session storage", empty: "Nothing stored" },
    { type: "indexed-db", label: "Indexed databases", empty: "No databases" },
];

const compareTexts = (a, b) => (a < b ? -1 : a > b ? 1 : 0);
const byText = id => (a, b) => compareTexts(String(a.data[id] ?? ""), String(b.data[id] ?? ""));
const byNumber = id => (a, b) => (Number(a.data[id]) || 0) - (Number(b.data[id]) || 0);

/** Numbers go by their value, and before texts. */
function compareKeys(a, b) {
    const first = Number(a.data.name);
    const second = Number(b.data.name);
    if (Number.isNaN(first) !== Number.isNaN(second)) return Number.isNaN(first) ? 1 : -1;
    return first - second || compareTexts(a.data.name, b.data.name);
}

const textColumn = (id, label, options = {}) => ({
    id,
    label,
    compare: byText(id),
    render: (cell, { data }) => {
        cell.dataset.column = id;
        cell.dataset.label = label;
        cell.textContent = String(data[id] ?? "").slice(0, MAXIMUM_CELL_LENGTH);
    },
    ...options,
});

const DATE = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });
const LONG_DATE = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "medium" });

function formatDate(milliseconds, format = DATE) {
    try {
        return format.format(milliseconds);
    } catch {
        return "";
    }
}

/** A time as text that `Date.parse` reads, in the time zone of the user. */
function editableDate(milliseconds) {
    const date = new Date(milliseconds);
    if (Number.isNaN(date.getTime())) return "";
    const two = number => String(number).padStart(2, "0");
    const day = `${date.getFullYear()}-${two(date.getMonth() + 1)}-${two(date.getDate())}`;
    return `${day} ${two(date.getHours())}:${two(date.getMinutes())}:${two(date.getSeconds())}`;
}

/** A row of a table. `key` is the name that the server knows the item by. */
class Item {
    constructor(key, data) {
        this.key = key;
        this.data = data;
    }
}

/** A row in the tree of places. */
class Place {
    children = null;

    constructor(kind, resource, host, label, names = []) {
        this.kind = kind;
        this.resource = resource;
        this.host = host;
        this.label = label;
        // The database and the object store.
        this.names = names;
        this.path = [kind.type, host ?? "", ...names].join("\n");
    }

    get isDatabaseKind() {
        return this.kind.type === "indexed-db";
    }

    get isStore() {
        return this.names.length === 2;
    }

    get canExpand() {
        if (this.children) return this.children.length > 0;
        return this.isDatabaseKind && !this.isStore && this.resource !== null;
    }

    get traits() {
        return this.resource?.traits ?? {};
    }
}

/** What a place holds, kept up to date. Runs `onChange` at most once per frame. */
class Store {
    items = new Map();
    total = 0;
    isLoading = true;
    error = null;
    #session;
    #place;
    #onChange;
    #controller = new AbortController();
    #offset = 0;
    // One thing happens after the other, as each counts on the offset that the one before it left.
    #running = null;
    #wantsAll = false;
    #wantsMore = false;
    #changedNames = new Set();
    // An item that got a new name keeps its row.
    #renamed = null;
    #task = new FrameTask(() => this.#onChange());
    #updateTask = new FrameTask(() => this.#run());

    constructor(session, place, onChange) {
        this.#session = session;
        this.#place = place;
        this.#onChange = onChange;
    }

    get hasMore() {
        return !this.isLoading && this.#offset < this.total;
    }

    dispose() {
        this.#controller.abort();
        this.#task.cancel();
        this.#updateTask.cancel();
    }

    /** Asks for the next items. */
    load() {
        this.#wantsMore = true;
        return this.#run();
    }

    /** Asks for everything that is loaded again, and keeps the rows of what is still there. */
    reload() {
        this.#wantsAll = true;
        return this.#run();
    }

    #run() {
        this.#running ??= this.#doWhatIsWanted().finally(() => (this.#running = null));
        return this.#running;
    }

    async #doWhatIsWanted() {
        const { signal } = this.#controller;
        // What changes while it is read can hide an item between two pages.
        let wasReadAgain = false;
        while (!signal.aborted && (this.#wantsAll || this.#wantsMore || this.#changedNames.size)) {
            this.isLoading = this.#wantsAll || this.#wantsMore;
            try {
                if (!this.isLoading) await this.#updateChanged();
                else {
                    this.error = null;
                    const isSteady = await (this.#wantsAll ? this.#loadAgain() : this.#loadMore());
                    if (!isSteady && !wasReadAgain) wasReadAgain = this.#wantsAll = true;
                }
            } catch (error) {
                if (signal.aborted || isGone(error)) return;
                if (!this.isLoading) reportError(error);
                else {
                    this.error = error;
                    this.#wantsAll = this.#wantsMore = false;
                }
            }
            this.isLoading = false;
            this.#task.schedule();
        }
    }

    async #loadMore() {
        this.#wantsMore = false;
        return this.#read(this.#offset, this.#offset + MAXIMUM_LOADED_AT_ONCE, (data, offset) => {
            for (const entry of data) this.#take(entry);
            this.#offset = offset;
            this.#task.schedule();
        });
    }

    async #loadAgain() {
        this.#wantsAll = this.#wantsMore = false;
        const entries = [];
        let end = 0;
        const isSteady = await this.#read(0, Math.max(this.#offset, MAXIMUM_LOADED_AT_ONCE), (data, offset) => {
            for (const entry of data) entries.push(entry);
            end = offset;
        });
        const previous = this.items;
        this.items = new Map();
        for (const entry of entries) this.#take(entry, previous);
        this.#offset = end;
        return isSteady;
    }

    // Reads the items in a range, and gives `onPage` those of each page with the offset of the next. Resolves with
    // whether there were as many items at the end as at the start.
    async #read(offset, end, onPage) {
        let firstTotal = null;
        while (offset < end) {
            const { data, total } = await this.#request({ offset, size: Math.min(PAGE_SIZE, end - offset) });
            this.#controller.signal.throwIfAborted();
            firstTotal ??= total;
            offset = data.length === 0 ? total : offset + data.length;
            this.total = total;
            onPage(data, offset);
            if (offset >= total) break;
        }
        return firstTotal === null || firstTotal === this.total;
    }

    /** Says that the server told of changes to items. */
    changed(names) {
        for (const name of names) this.#changedNames.add(name);
        this.#updateTask.schedule();
    }

    cleared() {
        this.items.clear();
        this.total = 0;
        this.#offset = 0;
        // What is on its way may be from before.
        if (this.isLoading) this.#wantsAll = true;
        this.#task.schedule();
    }

    rename(item) {
        this.#renamed = item;
    }

    #request(options, names = null) {
        const { host, names: path } = this.#place;
        const args = { host, options };
        if (this.#place.isDatabaseKind) args.names = path.length ? [JSON.stringify(path)] : null;
        else if (names) args.names = names;
        return this.#session.requestActor(this.#place.resource.actor, "getStoreObjects", args);
    }

    #keyOf(data) {
        if (this.#place.isDatabaseKind) return [data.uniqueKey, data.objectStore, data.name][this.#place.names.length];
        return data.uniqueKey ?? data.name;
    }

    #take(data, previousItems = null) {
        const key = this.#keyOf(data);
        let item = this.items.get(key) ?? previousItems?.get(key);
        if (!item && this.#renamed && !this.items.has(key)) {
            item = this.#renamed;
            this.items.delete(item.key);
            this.#renamed = null;
        }
        item ??= new Item(key, data);
        item.key = key;
        item.data = data;
        this.items.set(key, item);
    }

    async #updateChanged() {
        const names = [...this.#changedNames].slice(0, PAGE_SIZE);
        for (const name of names) this.#changedNames.delete(name);
        const { data } = await this.#request({ offset: 0, size: PAGE_SIZE }, names);
        if (this.#controller.signal.aborted) return;
        const found = new Set(data.map(entry => this.#keyOf(entry)));
        const wasComplete = this.#offset >= this.total;
        const count = this.items.size;
        for (const entry of data) this.#take(entry);
        const countWithAdded = this.items.size;
        for (const name of names) if (!found.has(name)) this.items.delete(name);
        this.total += this.items.size - count;
        // An item that is new here may lie behind those that were loaded in order. Loading some again does no harm,
        // but skipping some would.
        if (wasComplete) this.#offset = this.total;
        else this.#offset = Math.max(0, this.#offset - (countWithAdded - this.items.size));
    }
}

/** The value of an item, as it is stored or in a form that is easier to read. */
class ValueView {
    #choice = "formatted";
    #item = null;
    #value = null;
    #serial = 0;

    constructor({ copy, onClose }) {
        this.name = element("span", { class: "storage-name" });
        this.choices = new ChoiceBar({
            label: "Show value",
            options: [
                { value: "formatted", label: "Formatted" },
                { value: "stored", label: "Stored" },
            ],
            value: this.#choice,
            onChange: value => {
                this.#choice = value;
                this.#showValue();
            },
        });
        this.textView = new TextView({
            label: "Value",
            onContextMenu: event =>
                showContextMenu(event, [
                    {
                        label: "Copy",
                        shortcut: shortcutText("C"),
                        disabled: !this.textView.selectedText,
                        action: () => copy(this.textView.selectedText),
                    },
                    { label: "Copy value", action: () => copy(this.#value ?? "") },
                ]),
        });
        this.facts = element("dl", { class: "facts" });
        this.element = element(
            "div",
            { class: "storage-value" },
            element(
                "div",
                { class: "subbar" },
                this.name,
                this.choices.element,
                toolButton({ label: "Copy value", icon: "copy", onClick: () => copy(this.#value ?? "") }),
                toolButton({ label: "Close", icon: "close", onClick: onClose })
            ),
            this.textView.element,
            this.facts
        );
    }

    show(item, facts) {
        this.#item = item;
        this.name.textContent = item.data.name ?? "";
        this.name.dataset.tooltip = item.data.name ?? "";
        fill(
            this.facts,
            facts.flatMap(([label, value]) => [element("dt", null, label), element("dd", null, value)])
        );
        this.facts.hidden = facts.length === 0;
        const value = String(item.data.value ?? "");
        if (value === this.#value) return;
        this.#value = value;
        this.#showValue();
    }

    dispose() {
        ++this.#serial;
        this.textView.dispose();
    }

    async #showValue() {
        const serial = ++this.#serial;
        const value = this.#value;
        const formatted = await readableForm(value);
        if (serial !== this.#serial) return;
        this.choices.element.hidden = formatted === null;
        const shown = formatted !== null && this.#choice === "formatted" ? formatted : { text: value, isJSON: false };
        this.textView.setText(shown.text, { tokenizer: shown.isJSON ? tokenizer : null });
    }
}

/** A value laid out, if it is JSON or an encoded address, or null. */
async function readableForm(value) {
    let content = value;
    if (/%[\da-f]{2}/i.test(value)) {
        try {
            content = decodeURIComponent(value);
        } catch {
            // It only looks as if it was encoded.
        }
    }
    if (/^\s*[[{]/.test(content) && content.length <= MAXIMUM_LENGTH_TO_LAY_OUT) {
        try {
            JSON.parse(content);
            // The text is laid out and not the parsed value, so that long numbers stay as they are.
            return { text: (await prettyPrint(content)).text, isJSON: true };
        } catch {
            // It is another kind of text.
        }
    }
    return content === value ? null : { text: content, isJSON: false };
}

class StoragePanel {
    #shell;
    #session;
    #resources = new Map();
    #place = null;
    #wantedPath = null;
    #store = null;
    #table = null;
    #stops = [];
    #toggled = new Map();
    #isRestoring = false;
    #buildSerial = 0;
    #placesTask = new FrameTask(() => this.#buildPlaces());
    #databaseTask = new FrameTask(() => this.#reloadDatabases());
    #query = "";
    // The name of an item that was just added, to edit when it comes.
    #added = null;

    constructor(shell) {
        this.#shell = shell;
        this.#session = shell.session;
        this.#wantedPath = shell.settings.get("storage.kind") ?? KINDS[0].type;

        this.tree = new Tree({
            label: "Storage",
            className: "storage-places",
            rowHeight: 24,
            canExpand: place => place.canExpand,
            loadChildren: place => this.#loadChildren(place),
            onLoadError: (place, error) => isGone(error) || shell.notify("The databases could not be read"),
            renderRow: (content, place) => {
                content.textContent = place.label;
                content.dataset.tooltip = place.label;
                return place.resource || place.children ? "" : "none";
            },
            onSelect: place => place && !this.#isRestoring && this.#show(place),
            onToggle: (place, isExpanded) => !this.#isRestoring && this.#toggled.set(place.path, isExpanded),
            onContextMenu: (event, place) => place && showContextMenu(event, this.#placeItems(place)),
        });

        this.placeButton = element(
            "button",
            {
                type: "button",
                class: "tool storage-place",
                "aria-haspopup": "menu",
                onclick: () => this.#showPlaceMenu(),
                oncontextmenu: event => this.#place && showContextMenu(event, this.#placeItems(this.#place)),
            },
            element("span"),
            icon("chevron")
        );
        this.filter = new FilterField({
            label: "Filter",
            onChange: query => {
                this.#query = query.toLowerCase();
                this.#applyFilter();
                this.#update();
            },
        });
        this.addButton = toolButton({ label: "Add", icon: "add", onClick: () => this.#add() });
        this.reloadButton = toolButton({ label: "Reload", icon: "reload", onClick: () => this.#reload() });
        this.deleteButton = toolButton({
            label: "Delete",
            icon: "remove",
            onClick: () => this.#delete([this.#table?.selectedRow]),
        });
        this.deleteAllButton = toolButton({ label: "Delete all", icon: "clear", onClick: () => this.#onDeleteAll() });
        this.content = element("div", { class: "storage-content" });
        this.message = element("div", { class: "storage-message", hidden: true });
        this.moreBar = element("div", { class: "storage-more", hidden: true });
        this.value = new ValueView({
            copy: content => shell.copy(content),
            onClose: () => this.#table?.select(null),
        });
        this.split = new SplitView({
            id: "storage",
            settings: shell.settings,
            className: "storage",
            panes: [
                { element: this.tree.element, label: "places", size: 180, hideWhenStacked: true },
                {
                    element: element(
                        "div",
                        { class: "storage-middle" },
                        element(
                            "div",
                            { class: "subbar" },
                            this.placeButton,
                            this.filter.element,
                            element("span", { class: "space" }),
                            this.reloadButton,
                            this.addButton,
                            this.deleteButton,
                            this.deleteAllButton
                        ),
                        this.content,
                        this.message,
                        this.moreBar
                    ),
                    flexible: true,
                    minimum: 180,
                },
                { element: this.value.element, label: "value", size: 300, hidden: true },
            ],
        });
        this.element = this.split.element;

        for (const { type } of KINDS) {
            this.#stops.push(
                this.#session.onResource(type, {
                    available: resources => this.#onAvailable(type, resources.at(-1)),
                    removed: () => {
                        this.#resources.delete(type);
                        this.#placesTask.schedule();
                    },
                })
            );
        }
        this.#buildPlaces();
    }

    find() {
        this.filter.focus();
    }

    dispose() {
        for (const stop of this.#stops) stop();
        this.#placesTask.cancel();
        this.#databaseTask.cancel();
        this.#store?.dispose();
        this.#table?.dispose();
        this.value.dispose();
        this.tree.dispose();
        this.split.dispose();
    }

    // --- Places

    #onAvailable(type, resource) {
        if (!resource?.actor) return;
        this.#resources.set(type, resource);
        this.#placesTask.schedule();
        // The actors stay over a navigation, and so do the listeners.
        if (this.#listening.has(resource.actor)) return;
        this.#listening.add(resource.actor);
        this.#stops.push(
            this.#session.on(resource.actor, "storesUpdate", ({ data }) => this.#onUpdate(type, data ?? {})),
            this.#session.on(resource.actor, "storesCleared", ({ data }) => this.#onCleared(type, data ?? {}))
        );
    }

    #listening = new Set();

    async #buildPlaces() {
        const serial = ++this.#buildSerial;
        const roots = KINDS.map(kind => {
            const resource = this.#resources.get(kind.type) ?? null;
            const hosts = Object.keys(resource?.hosts ?? {});
            if (hosts.length < 2) return new Place(kind, hosts.length ? resource : null, hosts[0] ?? null, kind.label);
            const place = new Place(kind, null, null, kind.label);
            place.children = hosts.map(host => new Place(kind, resource, host, URL.parse(host)?.host ?? host));
            return place;
        });
        this.#isRestoring = true;
        this.tree.setRoots(roots);
        this.#isRestoring = false;
        const wanted = this.#wantedPath;
        let found = null;
        const visit = async place => {
            if (place.path === wanted) found = place;
            const isOpen =
                this.#toggled.get(place.path) ?? (place.children !== null || wanted.startsWith(`${place.path}\n`));
            if (!place.canExpand || !isOpen) return;
            this.#isRestoring = true;
            await this.tree.expand(place);
            this.#isRestoring = false;
            if (serial !== this.#buildSerial) return;
            for (const child of this.tree.childrenOf(place) ?? []) await visit(child);
        };
        for (const place of roots) {
            await visit(place);
            if (serial !== this.#buildSerial) return;
        }
        // The same place in another page, if it is not there in this one.
        const kind = wanted.split("\n")[0];
        found ??= roots.find(place => place.kind.type === kind) ?? roots[0];
        if (!found.resource && found.children) [found] = found.children;
        this.#isRestoring = true;
        this.tree.select(found, { reveal: false });
        this.#isRestoring = false;
        this.#show(found);
    }

    async #loadChildren(place) {
        if (place.children) return place.children;
        const { kind, resource, host, names } = place;
        const args = { host, names: names.length ? [JSON.stringify(names)] : null };
        const children = [];
        for (;;) {
            const options = { offset: children.length, size: PAGE_SIZE };
            const { data, total } = await this.#session.requestActor(resource.actor, "getStoreObjects", {
                ...args,
                options,
            });
            for (const entry of data) {
                const name = names.length ? entry.objectStore : entry.uniqueKey;
                const child = new Place(kind, resource, host, names.length ? name : (entry.db ?? name), [
                    ...names,
                    name,
                ]);
                children.push(child);
            }
            if (data.length === 0 || children.length >= total) break;
        }
        place.children = children;
        return children;
    }

    #showPlaceMenu() {
        const items = [];
        const add = (place, depth) => {
            const shown = this.tree.isExpanded(place);
            items.push({
                label: `${"\u2003".repeat(depth)}${place.label}`,
                checked: place === this.#place,
                disabled: !place.resource && !place.children,
                action: async () => {
                    if (place.canExpand) await this.tree.expand(place);
                    this.tree.select(place.resource ? place : place.children[0]);
                },
            });
            if (shown) for (const child of this.tree.childrenOf(place) ?? []) add(child, depth + 1);
        };
        for (let index = 0; index < this.tree.rowCount; ++index) {
            const place = this.tree.itemAt(index);
            if (!this.tree.parentOf(place)) add(place, 0);
        }
        showMenu(items, { anchor: this.placeButton });
    }

    #placeItems(place) {
        const { supportsRemoveAll, supportsRemoveAllSessionCookies, supportsRemoveItem } = place.traits;
        if (place.isDatabaseKind) {
            return [
                place.names.length === 1 &&
                    supportsRemoveItem !== false && {
                        label: "Delete database",
                        action: () => this.#deleteDatabase(place),
                    },
                place.isStore && { label: "Delete all records", action: () => this.#clear(place) },
                { label: "Reload", action: () => this.#reloadDatabases() },
            ];
        }
        return [
            supportsRemoveAll && { label: "Delete all", action: () => this.#clear(place) },
            supportsRemoveAllSessionCookies && {
                label: "Delete session cookies",
                action: () => this.#clear(place, "removeAllSessionCookies"),
            },
        ];
    }

    #show(place) {
        const isSame =
            place.path === this.#place?.path && place.resource === this.#place.resource && this.#store !== null;
        this.#place = place;
        this.#wantedPath = place.path;
        this.#shell.settings.set("storage.kind", place.kind.type);
        this.placeButton.firstChild.textContent = place.label;
        if (isSame) return;
        this.#store?.dispose();
        this.#store = null;
        this.#added = null;
        this.#createTable();
        if (place.resource) {
            this.#store = new Store(this.#session, place, () => this.#onStoreChanged());
            this.#store.load();
        }
        this.#update();
    }

    // --- The table

    #columns() {
        const { kind, names } = this.#place;
        const itemOf = new WeakMap();
        const yesNo = (id, label) => ({
            id,
            label,
            width: 76,
            priority: 2,
            compare: byNumber(id),
            render: (cell, item) => {
                // The box stays while the row is drawn again, as a click may be half done, and may be for another item.
                let box = cell.firstElementChild;
                if (!box) {
                    box = element("input", {
                        type: "checkbox",
                        tabindex: "-1",
                        "aria-label": label,
                        onchange: () => this.#edit(itemOf.get(box), id, box.checked),
                    });
                    fill(cell, box);
                }
                itemOf.set(box, item);
                box.checked = Boolean(item.data[id]);
            },
        });
        if (kind.type === "cookies") {
            return [
                textColumn("name", "Name", { width: 150, minimum: 60 }),
                textColumn("value", "Value", { flexible: true, minimum: 80 }),
                textColumn("host", "Domain", { width: 130, priority: 3 }),
                textColumn("path", "Path", { width: 70, priority: 5 }),
                {
                    id: "expires",
                    label: "Expires",
                    width: 172,
                    priority: 4,
                    compare: byNumber("expires"),
                    render: (cell, { data }) => {
                        cell.dataset.column = "expires";
                        cell.dataset.label = "Expires";
                        fill(cell, data.expires ? formatDate(data.expires) : text("d", "Session"));
                    },
                },
                {
                    ...textColumn("size", "Size", { width: 60, align: "end", priority: 6 }),
                    compare: byNumber("size"),
                },
                yesNo("isHttpOnly", "HttpOnly"),
                yesNo("isSecure", "Secure"),
                textColumn("sameSite", "SameSite", { width: 80, priority: 6 }),
            ];
        }
        if (kind.type !== "indexed-db" || names.length === 2) {
            const keyOptions = kind.type === "indexed-db" ? ["Key", { compare: compareKeys }] : ["Name", {}];
            return [
                textColumn("name", keyOptions[0], { width: 200, minimum: 60, ...keyOptions[1] }),
                textColumn("value", "Value", { flexible: true, minimum: 80 }),
            ];
        }
        if (names.length === 1) {
            return [
                textColumn("objectStore", "Object store", { flexible: true, minimum: 80 }),
                textColumn("keyPath", "Key path", { width: 120 }),
                {
                    id: "autoIncrement",
                    label: "Counts up",
                    width: 90,
                    priority: 1,
                    compare: byNumber("autoIncrement"),
                    render: (cell, { data }) => (cell.textContent = data.autoIncrement ? "Yes" : "No"),
                },
                textColumn("indexes", "Indexes", {
                    width: 160,
                    priority: 2,
                    render: (cell, { data }) => (cell.textContent = indexNames(data.indexes)),
                }),
            ];
        }
        return [
            textColumn("db", "Database", { flexible: true, minimum: 80 }),
            textColumn("version", "Version", { width: 80, align: "end", compare: byNumber("version") }),
            textColumn("objectStores", "Object stores", {
                width: 110,
                align: "end",
                compare: byNumber("objectStores"),
            }),
        ];
    }

    #createTable() {
        this.#table?.dispose();
        this.split.setPaneHidden(2, true);
        const { kind, names } = this.#place;
        const columns = this.#columns();
        this.#table = new VirtualTable({
            id: `storage.${kind.type}.${names.length}`,
            label: this.#place.label,
            columns,
            settings: this.#shell.settings,
            onSelect: item => this.#onSelect(item),
            onActivate: (item, event) => this.#onActivate(item, event),
            onContextMenu: (event, item) => showContextMenu(event, this.#rowItems(item, event)),
            onKeyDown: (event, item) => {
                if (event.key !== "Delete" && event.key !== "Backspace") return false;
                if (!item || this.deleteButton.hidden) return false;
                this.#delete([item]);
                return true;
            },
        });
        this.#table.setSort(columns[0].id);
        this.#applyFilter();
        fill(this.content, this.#table.element);
    }

    #applyFilter() {
        const query = this.#query;
        this.#table?.setFilter(
            query === ""
                ? null
                : ({ data }) =>
                      [data.name, data.value, data.host, data.db, data.objectStore].some(
                          value => value !== undefined && String(value).toLowerCase().includes(query)
                      )
        );
    }

    #onStoreChanged() {
        this.#table.setRows(this.#store.items.values());
        this.#update();
        const { selectedRow } = this.#table;
        if (selectedRow && this.#hasValues) this.value.show(selectedRow, this.#factsOf(selectedRow));
        const added = this.#added && [...this.#store.items.values()].find(({ data }) => data.name === this.#added);
        if (!added) return;
        this.#added = null;
        this.#table.select(added);
        this.#editCell(added, "name");
    }

    get #hasValues() {
        return !this.#place.isDatabaseKind || this.#place.isStore;
    }

    // Shows what fits what there is: buttons, and messages in place of an empty table.
    #update() {
        const { traits, kind, isDatabaseKind, isStore, resource, names } = this.#place;
        const store = this.#store;
        const count = store?.items.size ?? 0;
        const canDelete =
            traits.supportsRemoveItem !== false && resource !== null && !(isDatabaseKind && names.length === 1);
        this.addButton.hidden = !traits.supportsAddItem;
        this.reloadButton.hidden = !isDatabaseKind || !resource;
        this.deleteButton.hidden = !canDelete;
        this.deleteButton.disabled = !this.#table?.selectedRow;
        this.deleteAllButton.hidden = !resource || (isDatabaseKind ? !isStore : !traits.supportsRemoveAll);
        this.deleteAllButton.disabled = count === 0;
        const label = this.#query ? "Delete matches" : "Delete all";
        this.deleteAllButton.dataset.tooltip = label;
        this.deleteAllButton.setAttribute("aria-label", label);

        let message = null;
        if (!resource) message = emptyState("Nothing to show for this page");
        else if (store.error) {
            message = emptyState("This could not be read", { label: "Try again", onClick: () => this.#reload() });
        } else if (count === 0 && !store.isLoading) {
            message = emptyState(
                isStore ? "No records" : names.length ? "No object stores" : kind.empty,
                traits.supportsAddItem ? { label: "Add", onClick: () => this.#add() } : null
            );
        } else if (count && this.#query && ![...store.items.values()].some(item => this.#matches(item))) {
            message = emptyState("No matches");
        }
        this.message.hidden = message === null;
        this.content.hidden = message !== null;
        fill(this.message, message);
        if (message) this.split.setPaneHidden(2, true);

        this.filter.status.textContent =
            this.#query && count
                ? `${[...store.items.values()].filter(item => this.#matches(item)).length} of ${count.toLocaleString()}`
                : "";
        this.moreBar.hidden = !store?.hasMore;
        if (store?.hasMore) {
            fill(
                this.moreBar,
                element("span", null, `${count.toLocaleString()} of ${store.total.toLocaleString()}`),
                toolButton({ label: "Load more", text: "Load more", onClick: () => store.load() })
            );
        }
    }

    #matches({ data }) {
        return [data.name, data.value, data.host, data.db, data.objectStore].some(
            value => value !== undefined && String(value).toLowerCase().includes(this.#query)
        );
    }

    #onSelect(item) {
        this.deleteButton.disabled = !item;
        const isShown = item !== null && this.#hasValues;
        this.split.setPaneHidden(2, !isShown);
        if (isShown) this.value.show(item, this.#factsOf(item));
    }

    #factsOf({ data }) {
        if (this.#place.kind.type !== "cookies") return [];
        return [
            ["Domain", data.hostOnly ? data.host : `${data.host} and below`],
            ["Path", data.path],
            ["Expires", data.expires ? formatDate(data.expires, LONG_DATE) : "With the session"],
            ["Sent", [data.isSecure && "Secure", data.isHttpOnly && "HttpOnly"].filter(Boolean).join(", ")],
            ["SameSite", data.sameSite],
            ["Partition", data.partitionKey],
            ["Created", data.creationTime ? formatDate(data.creationTime, LONG_DATE) : ""],
            ["Last used", data.lastAccessed ? formatDate(data.lastAccessed, LONG_DATE) : ""],
            ["Size", `${data.size} bytes`],
        ].filter(([, value]) => value);
    }

    #rowItems(item, event) {
        const column = event.target.closest?.(".cell")?.dataset.column;
        const { traits } = this.#place;
        return [
            ...(item && this.#place.kind.type === "cookies"
                ? [
                      ["isSecure", "Secure"],
                      ["isHttpOnly", "HttpOnly"],
                  ].map(([id, label]) => ({
                      label,
                      checked: Boolean(item.data[id]),
                      action: () => this.#edit(item, id, !item.data[id]),
                  }))
                : []),
            null,
            item && column && this.#canEdit(column) && { label: "Edit", action: () => this.#editCell(item, column) },
            item &&
                this.#hasValues && {
                    label: "Copy value",
                    action: () => this.#shell.copy(String(item.data.value ?? "")),
                },
            item &&
                this.#hasValues && { label: "Copy name", action: () => this.#shell.copy(String(item.data.name ?? "")) },
            null,
            !this.addButton.hidden && { label: "Add", action: () => this.#add() },
            null,
            item && !this.deleteButton.hidden && { label: "Delete", action: () => this.#delete([item]) },
            !this.deleteAllButton.hidden && {
                label: this.#query ? "Delete matches" : "Delete all",
                action: () => this.#onDeleteAll(),
            },
            traits.supportsRemoveAllSessionCookies && {
                label: "Delete session cookies",
                action: () => this.#clear(this.#place, "removeAllSessionCookies"),
            },
        ].filter(entry => entry !== false && entry !== undefined && entry !== "");
    }

    // --- Changes

    #canEdit(column) {
        if (this.#place.isDatabaseKind) return false;
        return ["name", "value", "host", "path", "expires"].includes(column);
    }

    #onActivate(item, event) {
        if (this.#place.isDatabaseKind) {
            if (this.#place.isStore) return;
            const children = this.tree.childrenOf(this.#place) ?? this.#place.children ?? [];
            const open = place => place && this.tree.reveal(place);
            const find = places => places.find(({ names }) => names.at(-1) === item.key);
            if (children.length) open(find(children));
            else this.tree.expand(this.#place).then(() => open(find(this.tree.childrenOf(this.#place) ?? [])));
            return;
        }
        if (event.target instanceof HTMLInputElement) return;
        const column = event.target.closest?.(".cell")?.dataset.column ?? "value";
        if (this.#canEdit(column)) this.#editCell(item, column);
    }

    async #editCell(item, column) {
        const table = this.#table;
        let cell = null;
        // The row may be drawn in the next frame only.
        for (let attempt = 0; attempt < 5 && !cell; ++attempt) {
            const index = table.shownRows.indexOf(item);
            if (index >= 0) table.list.scrollToIndex(index);
            cell = table.list.rowElement(index)?.querySelector(`[data-column="${column}"]`) ?? null;
            if (!cell) await new Promise(requestAnimationFrame);
        }
        if (!cell || table !== this.#table) return;
        const isDate = column === "expires";
        const value = isDate
            ? item.data.expires
                ? editableDate(item.data.expires)
                : "Session"
            : String(item.data[column] ?? "");
        const editor = editInline(cell, {
            value,
            label: cell.dataset.label,
            multiline: /[\r\n]/.test(value) || value.length > LONG_VALUE,
            commit: async (entered, { move, changed }) => {
                if (changed) await this.#edit(item, column, isDate ? dateToSend(entered) : entered);
                if (move !== "next" && move !== "previous") return;
                const columns = [...cell.parentElement.children]
                    .map(({ dataset }) => dataset.column)
                    .filter(id => this.#canEdit(id));
                const next = columns[columns.indexOf(column) + (move === "next" ? 1 : -1)];
                if (next) this.#editCell(item, next);
            },
        });
        // The text stays where the cell has it.
        const padding = parseFloat(getComputedStyle(cell).paddingLeft) || 0;
        editor.element.style.left = `${parseFloat(editor.element.style.left) + padding}px`;
        editor.element.style.minWidth = `${Math.max(24, cell.clientWidth - 2 * padding)}px`;
        table.list.attachEditor(table.shownRows.indexOf(item), editor);
    }

    async #edit(item, field, newValue) {
        const { resource, host, kind } = this.#place;
        if (newValue === null) return this.#shell.notify("This is not a date");
        const store = this.#store;
        const oldValue = item.data[field];
        const data = { host, field, oldValue, newValue, items: { ...item.data } };
        if (kind.type !== "cookies") data.items[field] = newValue;
        if (["name", "host", "path"].includes(field)) store.rename(item);
        try {
            const { errorString } = await this.#session.requestActor(resource.actor, "editItem", { data });
            if (errorString) throw new Error(errorString);
            // The server tells of it too, but not of a value that stayed the same.
            if (kind.type === "cookies") return;
            store.changed(field === "name" ? [oldValue, newValue] : [item.key]);
        } catch (error) {
            store.rename(null);
            if (isGone(error)) return;
            this.#shell.notify(error.message || "This could not be changed");
            this.#table.update();
        }
    }

    async #add() {
        const { resource, host } = this.#place;
        const names = new Set([...this.#store.items.values()].map(({ data }) => data.name));
        // Only the first items of a large store are loaded.
        const isTaken = async name => {
            if (names.has(name)) return true;
            if (!this.#store.hasMore) return false;
            const options = { offset: 0, size: 1 };
            const args = { host, names: [name], options };
            return (await this.#session.requestActor(resource.actor, "getStoreObjects", args)).data.length > 0;
        };
        try {
            let name = "new";
            for (let number = 2; await isTaken(name); ++number) name = `new-${number}`;
            if (this.#query) this.filter.value = "";
            this.#added = name;
            const { errorString } = await this.#session.requestActor(resource.actor, "addItem", { guid: name, host });
            if (errorString) throw new Error(errorString);
        } catch (error) {
            this.#added = null;
            if (!isGone(error)) this.#shell.notify(error.message || "This could not be added");
        }
    }

    async #delete(items) {
        const { resource, host, names, isDatabaseKind } = this.#place;
        const { shownRows } = this.#table;
        const index = shownRows.indexOf(items[0]);
        const next = items.length === 1 ? (shownRows[index + 1] ?? shownRows[index - 1] ?? null) : null;
        try {
            for (const item of items) {
                if (!item) continue;
                if (isDatabaseKind && !names.length) {
                    const { blocked } = await this.#session.requestActor(resource.actor, "removeDatabase", {
                        host,
                        name: item.key,
                    });
                    if (blocked) this.#shell.notify("The page still uses this database");
                    else this.#databaseTask.schedule();
                    continue;
                }
                const name = isDatabaseKind ? JSON.stringify([...names, item.key]) : item.key;
                const { errorString } = await this.#session.requestActor(resource.actor, "removeItem", { host, name });
                if (errorString) throw new Error(errorString);
            }
            // The next one is there to delete as well.
            if (next && this.#table.selectedRow === items[0]) this.#table.select(next);
        } catch (error) {
            if (!isGone(error)) this.#shell.notify("This could not be deleted");
        }
    }

    #onDeleteAll() {
        if (!this.#query) return this.#clear(this.#place);
        this.#delete([...this.#table.shownRows]);
    }

    async #clear(place, type = "removeAll") {
        const args = { host: place.host };
        if (place.isStore) args.name = JSON.stringify(place.names);
        try {
            const { errorString } = await this.#session.requestActor(place.resource.actor, type, args);
            if (errorString) throw new Error(errorString);
        } catch (error) {
            if (!isGone(error)) this.#shell.notify("This could not be deleted");
        }
    }

    async #deleteDatabase(place) {
        try {
            const { blocked } = await this.#session.requestActor(place.resource.actor, "removeDatabase", {
                host: place.host,
                name: place.names[0],
            });
            if (blocked) this.#shell.notify("The page still uses this database");
            else this.#databaseTask.schedule();
        } catch (error) {
            if (!isGone(error)) this.#shell.notify("This could not be deleted");
        }
    }

    #reload() {
        if (this.#place.isDatabaseKind) this.#reloadDatabases();
        else this.#store?.reload();
    }

    // Reads the databases again, in the tree and in the table.
    #reloadDatabases() {
        this.#buildPlaces();
        if (this.#place.isDatabaseKind) this.#store?.reload();
    }

    #onUpdate(type, data) {
        const key = this.#resources.get(type)?.resourceKey;
        if (type === "indexed-db") return this.#databaseTask.schedule();
        if (this.#place?.kind.type !== type) return;
        for (const change of ["added", "changed", "deleted"]) {
            const names = data[change]?.[key]?.[this.#place.host];
            if (Array.isArray(names)) this.#store?.changed(names);
        }
    }

    #onCleared(type, { clearedHostsOrPaths: cleared }) {
        if (type === "indexed-db") return this.#databaseTask.schedule();
        const hosts = Array.isArray(cleared) ? cleared : Object.keys(cleared ?? {});
        if (this.#place?.kind.type === type && hosts.includes(this.#place.host)) this.#store?.cleared();
    }
}

/** What the user wrote for a time as the server takes it, or null if it is none. */
function dateToSend(entered) {
    const value = entered.trim();
    if (value === "" || value.toLowerCase() === "session") return "Session";
    const time = Date.parse(value);
    return Number.isNaN(time) ? null : time;
}

function indexNames(indexes) {
    try {
        return JSON.parse(indexes)
            .map(({ name }) => name)
            .join(", ");
    } catch {
        return "";
    }
}

export async function create(shell) {
    await loadStyleSheet(new URL("./panel-storage.css", import.meta.url));
    return new StoragePanel(shell);
}
