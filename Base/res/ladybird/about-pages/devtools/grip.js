/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// Shows the values that the server sends: plain JSON values, `{ type }` for those that JSON has no form of, and grips,
// which name an object by its actor and bring a preview of it.

import { fill, text } from "./dom.js";
import { Tree } from "./tree.js";

const MAXIMUM_TEXT_LENGTH = 2000;
const MAXIMUM_NESTED_TEXT_LENGTH = 100;
const PROPERTIES_PER_GROUP = 100;
const ELEMENT_NODE = 1;
const DOCUMENT_NODE = 9;

/** The kind of a value: "string", "number", "boolean", "null", "undefined", "bigint", "object", "function" or "node". */
export function kindOf(value) {
    if (value === null || value === undefined) return value === null ? "null" : "undefined";
    if (typeof value !== "object") return typeof value;
    switch (value.type) {
        case "object":
            if (value.preview?.kind === "DOMNode") return "node";
            return value.class === "Function" ? "function" : "object";
        case "BigInt":
            return "bigint";
        case "null":
        case "undefined":
            return value.type;
        case "NaN":
        case "Infinity":
        case "-Infinity":
        case "-0":
            return "number";
        default:
            return "object";
    }
}

export function isObjectGrip(value) {
    return typeof value === "object" && value !== null && value.type === "object" && typeof value.actor === "string";
}

/** The actors of all objects in values, to release them. */
export function gripActors(values) {
    const actors = new Set();
    const pending = [values];
    while (pending.length) {
        const value = pending.pop();
        if (typeof value !== "object" || value === null) continue;
        if (isObjectGrip(value)) actors.add(value.actor);
        for (const member of Object.values(value)) if (typeof member === "object") pending.push(member);
    }
    return [...actors];
}

function truncated(content, limit) {
    return content.length > limit ? `${content.slice(0, limit)}…` : content;
}

function quoted(content) {
    const escaped = JSON.stringify(content).slice(1, -1).replaceAll('\\"', '"');
    if (!escaped.includes('"')) return `"${escaped}"`;
    return escaped.includes("'") ? `"${escaped.replaceAll('"', '\\"')}"` : `'${escaped}'`;
}

const isIdentifier = name => /^[\p{ID_Start}$_][\p{ID_Continue}$]*$/u.test(name);

const className = grip => (typeof grip.class === "string" && grip.class ? grip.class : "Object");

// Writes values as a list of [style class, text] pieces, which become either spans or plain text.
class Writer {
    pieces = [];
    #limit;

    constructor({ limit = MAXIMUM_TEXT_LENGTH } = {}) {
        this.#limit = limit;
    }

    add(style, content) {
        this.pieces.push([style, String(content)]);
    }

    value(value, { depth = 0, quote = true } = {}) {
        const kind = kindOf(value);
        if (kind === "string") {
            const limit = depth > 0 ? MAXIMUM_NESTED_TEXT_LENGTH : this.#limit;
            this.add(quote ? "s" : null, quote ? quoted(truncated(value, limit)) : truncated(value, limit));
        } else if (kind === "number") this.add("n", typeof value === "object" ? value.type : value);
        else if (kind === "bigint") this.add("n", `${String(value.text).replace(/n$/, "")}n`);
        else if (kind === "boolean") this.add("t", value);
        else if (kind === "undefined" || kind === "null") this.add("d", value?.uninitialized ? "uninitialized" : kind);
        else if (kind === "function") this.#function(value);
        else if (kind === "node") this.#node(value, depth);
        else this.#object(value, depth);
    }

    #function(grip) {
        this.add("t", "ƒ ");
        this.add(null, `${grip.displayName || grip.name || ""}()`);
    }

    #node({ preview }, depth) {
        const name = String(preview.nodeName ?? "");
        if (preview.nodeType === ELEMENT_NODE) {
            this.add("t", `<${name}`);
            const attributes = Object.entries(preview.attributes ?? {});
            for (const [attribute, value] of depth > 0
                ? attributes.filter(([key]) => key === "id" || key === "class")
                : attributes) {
                this.add("a", ` ${attribute}`);
                this.add(null, "=");
                this.add("s", `"${truncated(String(value), MAXIMUM_NESTED_TEXT_LENGTH)}"`);
            }
            this.add("t", ">");
            return;
        }
        this.add("t", name);
        if (preview.nodeType === DOCUMENT_NODE) this.add("d", ` ${preview.location ?? ""}`);
        else if (typeof preview.textContent === "string") {
            this.add("s", ` ${quoted(truncated(preview.textContent, MAXIMUM_NESTED_TEXT_LENGTH))}`);
        }
    }

    #object(grip, depth) {
        const preview = grip.preview ?? {};
        const name = className(grip);
        if (typeof grip.displayString === "string") return this.add("s", truncated(grip.displayString, this.#limit));
        if (preview.kind === "Error") return this.#error(preview, name);
        if (typeof preview.timestamp === "number" || preview.timestamp === null) {
            const date = new Date(preview.timestamp ?? NaN);
            return this.add("n", Number.isNaN(date.getTime()) ? "Invalid Date" : date.toISOString());
        }
        if (preview.kind === "ArrayLike") return this.#array(preview, name, depth);
        if (preview.kind === "MapLike") {
            this.add("d", `${name}(${preview.size ?? 0}) `);
            return this.#list("{", "}", preview.entries, preview.size, depth, ([key, value]) => {
                this.value(key, { depth: depth + 1 });
                this.add("d", " → ");
                this.value(value, { depth: depth + 1 });
            });
        }
        const properties = Object.entries(preview.ownProperties ?? {});
        if (name !== "Object" || preview.kind !== "Object") this.add(null, name);
        if (preview.kind !== "Object" || (name !== "Object" && !preview.ownPropertiesLength)) return;
        if (name !== "Object") this.add(null, " ");
        this.#list("{", "}", properties, preview.ownPropertiesLength, depth, ([key, descriptor]) => {
            this.add("a", isIdentifier(key) ? key : quoted(truncated(key, MAXIMUM_NESTED_TEXT_LENGTH)));
            this.add(null, ": ");
            if ("value" in descriptor) this.value(descriptor.value, { depth: depth + 1 });
            else this.add("d", "getter");
        });
    }

    #array(preview, name, depth) {
        const length = preview.length ?? 0;
        const isSet = name === "Set" || name === "WeakSet";
        if (name !== "Array") this.add("d", `${name}(${length}) `);
        else if (depth > 0 || length > 1) this.add("d", `(${length}) `);
        this.#list(isSet ? "{" : "[", isSet ? "}" : "]", preview.items, length, depth, item =>
            this.value(item, { depth: depth + 1 })
        );
    }

    #error(preview, name) {
        const message = typeof preview.message === "string" ? preview.message : "";
        this.add(
            "e",
            `${typeof preview.name === "string" ? preview.name : name}${message && ": "}${truncated(message, this.#limit)}`
        );
    }

    #list(open, close, items, length = 0, depth, each) {
        this.add(null, open);
        if (!Array.isArray(items) || depth > 0) {
            if (length > 0) this.add("d", "…");
        } else {
            for (const [index, item] of items.entries()) {
                if (index > 0) this.add(null, ", ");
                each(item);
            }
            if (length > items.length) this.add("d", items.length ? ", …" : "…");
        }
        this.add(null, close);
    }
}

// The grip that a span shows, so that one listener can serve a whole list.
const gripsOfElements = new WeakMap();

/** The DOM node's grip that an event is on, or null. */
export function nodeGripOf(target) {
    return gripsOfElements.get(target instanceof Element ? target.closest(".value.node") : null) ?? null;
}

/**
 * The pieces of `valueElement`, as `[style class or null, text]`, for a view that lays them out itself. `limit` is how
 * much of a long text they have.
 */
export function valuePieces(value, { limit, ...options } = {}) {
    const writer = new Writer({ limit });
    writer.value(value, options);
    return writer.pieces;
}

/** A short form of a value, in one line. `quote: false` leaves a string bare, as the console does with a message. */
export function valueElement(value, { quote = true, depth = 0 } = {}) {
    const writer = new Writer();
    writer.value(value, { quote, depth });
    const kind = kindOf(value);
    const target = text(`value ${kind}`, "");
    if (kind === "node") gripsOfElements.set(target, value);
    for (const [style, content] of writer.pieces) target.append(style === null ? content : text(style, content));
    return target;
}

/** The same short form as plain text. */
export function valueText(value, options) {
    const writer = new Writer();
    writer.value(value, options);
    return writer.pieces.map(([, content]) => content).join("");
}

/** What copying a value gives: a string as it is, and the short form of everything else. */
export function copyableText(value) {
    return typeof value === "string" ? value : valueText(value);
}

/**
 * A property in an object view. `value` is missing for an accessor and for a group. Groups hold a part of a long
 * object, or the entries of a collection.
 */
class Property {
    constructor(name, members) {
        this.name = name;
        this.kind = "property";
        Object.assign(this, members);
    }
}

/** An item for `ObjectTree`, or for a tree that uses `loadProperties` and `renderProperty`. */
export function property(name, value) {
    return new Property(name, { value });
}

export function canExpandProperty(item) {
    return item.kind === "group" || isObjectGrip(item.value);
}

/** Loads what an object, or a group in it, holds. */
export async function loadProperties(target, item) {
    if (item.children) return item.children;
    if (item.kind === "group") return loadGroup(target, item.iterator, item.start, item.count, item.depth);

    const { actor, preview, class: className } = item.value;
    const isCollection = preview?.kind === "MapLike" || className === "Set";
    const [{ iterator }, { prototype }, { iterator: entries } = {}] = await Promise.all([
        target.requestActor(actor, "enumProperties", { options: {} }),
        target.requestActor(actor, "prototype"),
        isCollection ? target.requestActor(actor, "enumEntries") : undefined,
    ]);
    const count = countOf(iterator);
    const properties = [];
    if (countOf(entries) > 0) {
        const members = { kind: "group", iterator: entries.actor, start: 0, count: entries.count };
        properties.push(new Property("Entries", members));
    } else if (entries) target.release([entries.actor]);
    if (count > 0) properties.push(...(await loadGroup(target, iterator.actor, 0, count)));
    // The groups of a long object still need the iterator.
    if (iterator && count <= PROPERTIES_PER_GROUP) target.release([iterator.actor]);
    if (isObjectGrip(prototype)) properties.push(new Property("Prototype", { kind: "prototype", value: prototype }));
    return properties;
}

const countOf = iterator => (Number.isSafeInteger(iterator?.count) ? iterator.count : 0);

/** The actors that properties from `loadProperties` need, which whoever shows them releases. */
export function actorsOfProperties(properties) {
    const iterators = properties.map(({ iterator }) => iterator).filter(Boolean);
    return [...new Set([...gripActors(properties), ...iterators])];
}

// An entry of a Map shows its key in place of a name. One that is an object itself has to open too.
function entryOfMap({ key, value }) {
    const name = valueText(key, { depth: 1 });
    if (!isObjectGrip(key)) return new Property(name, { kind: "entry", value });
    const children = [property("key", key), property("value", value)];
    return new Property(`${name} → ${valueText(value, { depth: 1 })}`, { kind: "group", children });
}

async function loadGroup(target, iterator, start, count) {
    if (count <= PROPERTIES_PER_GROUP) {
        const { ownProperties } = await target.requestActor(iterator, "slice", { start, count });
        return Object.entries(ownProperties ?? {}).map(([name, descriptor]) =>
            descriptor.value?.type === "mapEntry"
                ? entryOfMap(descriptor.value.preview)
                : new Property(name, descriptor)
        );
    }
    // Groups nest, so that no level has many more than a hundred rows.
    let size = PROPERTIES_PER_GROUP;
    while (count / size > PROPERTIES_PER_GROUP) size *= PROPERTIES_PER_GROUP;
    const groups = [];
    for (let offset = 0; offset < count; offset += size) {
        const length = Math.min(size, count - offset);
        const first = start + offset;
        groups.push(
            new Property(`${first} … ${first + length - 1}`, { kind: "group", iterator, start: first, count: length })
        );
    }
    return groups;
}

/** Draws a property as "name: value". */
export function renderProperty(content, item) {
    const name = text(item.kind === "property" ? "a" : "d", item.name);
    if (item.kind === "group") fill(content, name);
    else if (item.name === "") fill(content, valueElement(item.value));
    else if ("value" in item)
        fill(
            content,
            name,
            item.kind === "entry" ? text("d", " → ") : ": ",
            valueElement(item.value, { depth: item.kind === "prototype" ? 1 : 0 })
        );
    else fill(content, name, ": ", text("d", "getter"));
}

/**
 * A tree of values that open to show their properties, as the scopes of a paused script. `target()` gives the target
 * whose objects it shows. Other options are those of `Tree`.
 */
export class ObjectTree extends Tree {
    constructor({ target, renderRow = null, ...options }) {
        super({
            canExpand: canExpandProperty,
            loadChildren: item => loadProperties(target(), item),
            renderRow: (content, item, state) => (renderRow ?? renderProperty)(content, item, state),
            ...options,
        });
    }
}
