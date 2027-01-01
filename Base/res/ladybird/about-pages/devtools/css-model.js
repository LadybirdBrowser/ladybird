/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// What the styles of an element mean: the declarations in the text of a rule, with their places in it, and which of
// them win. What the engine knows of properties and values comes from the engine that runs this, which is that of the
// page.

const IDENTIFIER =
    /^(?:[a-z_\u0080-\uffff-]|\\[0-9a-f]{1,6}\s?|\\[^\n])(?:[\w\u0080-\uffff-]|\\[0-9a-f]{1,6}\s?|\\[^\n])*/i;
// Space and comments, which may stand between any two parts of a declaration.
const GAP = String.raw`(?:\s|/\*(?:[^*]|\*(?!/))*\*/)*`;
const PRIORITY = new RegExp(String.raw`\s*!${GAP}important${GAP}$`, "i");
const COLON = new RegExp(`^${GAP}:`);
const CLOSING = { "(": ")", "[": "]", "{": "}" };

/** Where the comment, string, escape or other character at a position ends. */
function endOfToken(content, position) {
    const character = content[position];
    if (character === "/" && content[position + 1] === "*") {
        const end = content.indexOf("*/", position + 2);
        return end < 0 ? content.length : end + 2;
    }
    if (character === '"' || character === "'") {
        for (let end = position + 1; end < content.length; ++end) {
            if (content[end] === character) return end + 1;
            if (content[end] === "\n") return end;
            if (content[end] === "\\") ++end;
        }
        return content.length;
    }
    if (character === "\\") return Math.min(position + 2, content.length);
    // The address in an unquoted url() may have any characters, as those that start a comment.
    if (character === "u" || character === "U") {
        const address = /^url\(\s*(?!["'\s])(?:\\[^]|[^\\)])*\)?/i.exec(content.slice(position));
        if (address) return position + address[0].length;
    }
    return position + 1;
}

/** Where the first of the characters comes that is in no bracket, string or comment, or the end of the text. */
function find(content, position, characters) {
    const open = [];
    while (position < content.length) {
        const character = content[position];
        if (open.length === 0 && characters.includes(character)) return position;
        if (CLOSING[character]) open.push(CLOSING[character]);
        else if (character === open.at(-1)) open.pop();
        position = endOfToken(content, position);
    }
    return content.length;
}

const unescaped = name =>
    name.replace(/\\(?:([0-9a-f]{1,6})\s?|(.))/gi, (match, code, character) => {
        if (!code) return character;
        const point = parseInt(code, 16);
        return point === 0 || point > 0x10ffff ? "\ufffd" : String.fromCodePoint(point);
    });

export const isCustomProperty = name => name.startsWith("--");

/** Whether the engine has a property of this name. */
export function isKnownProperty(name) {
    return isCustomProperty(name) || longhandsOf(name).length > 0;
}

/** Whether the value, which has no priority in it, is one of the property. */
export function isValidValue(name, value) {
    return value !== "" && CSS.supports(name, value);
}

/**
 * A declaration in the text of a rule. `start` and `end` are its place, with the semicolon. One that was turned off
 * lies in a comment.
 */
class Declaration {
    constructor(name, value, { start, end, isOff = false, isTerminated = true }) {
        const priority = PRIORITY.exec(value);
        /** The name as its author wrote it, which may have escapes that the text of the rule needs. */
        this.authoredName = name;
        this.name = isCustomProperty(name) ? unescaped(name) : unescaped(name).toLowerCase();
        this.value = priority ? value.slice(0, priority.index) : value;
        this.isImportant = Boolean(priority);
        Object.assign(this, { start, end, isOff, isTerminated });
        this.isNameValid = isKnownProperty(this.name);
        this.isValid = this.isNameValid && isValidValue(this.name, this.value);
        this.inherits = isCustomProperty(this.name);
        this.isOverridden = false;
    }

    /** The value as the user edits it. */
    get valueText() {
        return this.isImportant ? `${this.value} !important` : this.value;
    }

    get text() {
        return `${this.authoredName}: ${this.valueText};`;
    }
}

/** The declarations in the text of a rule or a style attribute. Rules in it, and what makes no sense, are left out. */
export function parseDeclarations(content, { inComment = false } = {}) {
    const declarations = [];
    let position = 0;
    while (position < content.length) {
        const character = content[position];
        if (/[\s;]/.test(character)) {
            ++position;
            continue;
        }
        if (character === "/" && content[position + 1] === "*") {
            const end = endOfToken(content, position);
            if (!inComment) {
                const inner = content.slice(position + 2, end - 2).replaceAll("*\\/", "*/");
                const [declaration, ...others] = parseDeclarations(inner, { inComment: true });
                // Most comments are only words, and some of those have a colon.
                if (declaration?.isNameValid && others.length === 0 && inner.slice(0, declaration.start).trim() === "")
                    declarations.push(
                        new Declaration(declaration.authoredName, declaration.valueText, {
                            start: position,
                            end,
                            isOff: true,
                        })
                    );
            }
            position = end;
            continue;
        }
        const name = IDENTIFIER.exec(content.slice(position))?.[0];
        const colon = name ? COLON.exec(content.slice(position + name.length)) : null;
        const end = find(content, position, ";");
        const block = find(content, position, "{;");
        if (!colon || (block < end && !isCustomProperty(name))) {
            // A rule in the rule ends with its block.
            position = block < end ? find(content, block + 1, "}") + 1 : end + 1;
            continue;
        }
        const valueStart = position + name.length + colon[0].length;
        declarations.push(
            new Declaration(name, content.slice(valueStart, end).trim(), {
                start: position,
                end: end < content.length ? end + 1 : content.trimEnd().length,
                isTerminated: end < content.length,
            })
        );
        position = end + 1;
    }
    return declarations;
}

/** Closes a token that the end of the text may have cut off. */
function closed(token, closing) {
    const isEscape = /\\*$/.exec(token)[0].length % 2 === 1;
    if (isEscape) return token.slice(0, -1) + closing;
    const isClosed = token.length > 1 && token.endsWith(closing) && /\\*$/.exec(token.slice(0, -1))[0].length % 2 === 0;
    return isClosed ? token : token + closing;
}

/** Closes what a value leaves open and drops what closes too much, so that it cannot change what follows it. */
export function balanced(value) {
    const open = [];
    let result = "";
    let position = 0;
    while (position < value.length) {
        const character = value[position];
        const end = endOfToken(value, position);
        let token = value.slice(position, end);
        if (CLOSING[character]) open.push(CLOSING[character]);
        else if (")]}".includes(character)) {
            if (character === open.at(-1)) open.pop();
            else token = "";
        } else if (/^["']/.test(token)) token = closed(token, character);
        else if (token.startsWith("/*") && (token.length < 4 || !token.endsWith("*/"))) token += "*/";
        else if (/^url\(/i.test(token)) token = closed(token, ")");
        else if (token === "\\") token = "";
        result += token;
        position = end;
    }
    return result + open.reverse().join("");
}

// --- Edits of the text. Each gives the new text, and leaves the rest of it as its author wrote it.

const replaced = (content, { start, end }, replacement) => content.slice(0, start) + replacement + content.slice(end);

export function changeDeclaration(
    content,
    declaration,
    { name = declaration.authoredName, value = declaration.valueText }
) {
    const body = `${name}: ${balanced(value.trim())}`;
    if (declaration.isOff) return replaced(content, declaration, comment(`${body};`));
    return replaced(content, declaration, declaration.isTerminated ? `${body};` : body);
}

const comment = body => `/* ${body.replaceAll("*/", "*\\/")} */`;

export function toggleDeclaration(content, declaration) {
    return replaced(content, declaration, declaration.isOff ? declaration.text : comment(declaration.text));
}

export function removeDeclaration(content, declaration) {
    // The space before it goes with it, so that no empty line is left.
    const before = content.slice(0, declaration.start).replace(/\s+$/, "");
    const after = content.slice(declaration.end);
    return before + (before === "" ? after.trimStart() : after);
}

/** Adds text with one or more declarations after one of those that are there, or as the first for null. */
export function insertDeclarations(content, previous, added) {
    const first = parseDeclarations(content)[0];
    // New lines follow the ones that are there, with their indentation.
    const indentation = first ? /\s*$/.exec(content.slice(0, first.start))[0] : "";
    const separator = indentation.includes("\n") ? indentation : " ";
    if (!previous) {
        if (!first) return content.trim() === "" ? added : `${balanced(content.trimEnd())} ${added}`;
        return `${content.slice(0, first.start)}${added}${separator}${content.slice(first.start)}`;
    }
    const before = content.slice(0, previous.end);
    return `${before}${previous.isTerminated ? "" : ";"}${separator}${added}${content.slice(previous.end)}`;
}

// --- The cascade

const probe = document.createElement("div").style;
const longhands = new Map();

/** The longhands that a property sets, which for most is the property itself. None for a name that is no property's. */
export function longhandsOf(name) {
    if (isCustomProperty(name)) return [name];
    let names = longhands.get(name);
    if (!names) {
        probe.cssText = "";
        probe.setProperty(name, "initial");
        names = Array.from(probe);
        longhands.set(name, names);
    }
    return names;
}

let initialStyle = null;

/** Whether a computed value is the one that the property has where nothing sets it. */
export function isInitialValue(name, value) {
    if (!initialStyle) {
        const bare = document.createElement("div");
        bare.style.all = "initial";
        bare.hidden = true;
        document.body.append(bare);
        const style = getComputedStyle(bare);
        initialStyle = new Map(Array.from(style, name => [name, style.getPropertyValue(name)]));
        bare.remove();
    }
    return initialStyle.get(name) === value;
}

/** A rule as the server tells of it, with the declarations in its text. */
export class Rule {
    constructor({ rule, isSystem, matchedSelectorIndexes, inherited }) {
        this.actor = rule.actor ?? null;
        this.#identity = rule.identity ?? null;
        this.isInline = rule.type === 100;
        this.isNested = rule.type === 102;
        this.isSystem = Boolean(isSystem);
        /** The node that the rule is of, where the selected one only inherits from it. */
        this.inheritedFrom = inherited ?? null;
        this.selectors = (rule.selectors ?? []).map(String);
        this.matchedSelectors = new Set(matchedSelectorIndexes ?? []);
        /** References to the element that the rules were asked for, and to the one that has this as its style attribute. */
        this.element = null;
        this.owner = null;
        this.specificity = rule.selectorsSpecificity ?? [];
        this.selectorText = this.isInline ? "element.style" : (rule.selectorText ?? this.selectors.join(", "));
        this.styleSheet = rule.parentStyleSheet ?? null;
        this.line = rule.line ?? null;
        this.column = rule.column ?? null;
        this.canEdit = this.isInline || (Boolean(rule.traits?.canSetRuleText) && !this.isSystem);
        this.#served = rule.declarations ?? [];
        this.text = rule.authoredText ?? "";
        if (this.text.trim() === "") this.text = this.#served.map(textOfServed).join(" ");
    }

    #identity;
    #served;
    #text = "";
    declarations = [];

    get text() {
        return this.#text;
    }

    set text(text) {
        this.#text = text;
        this.declarations = parseDeclarations(text);
        this.#takeServed();
    }

    /** What tells this rule from the others, also after its text changed. */
    get place() {
        const place = this.#identity
            ? [this.#identity.sheet, this.#identity.rule]
            : [this.styleSheet, this.line, this.column];
        return [this.isInline, this.isNested, this.inheritedFrom, ...place].join("|");
    }

    /** Whether the server knows the rule by the same actor for as long as the page is there. */
    get isLasting() {
        return this.#identity !== null;
    }

    get isEmpty() {
        return this.declarations.length === 0;
    }

    // The page may know better than this, as of a custom property that is registered.
    #takeServed() {
        let next = 0;
        for (const declaration of this.declarations) {
            if (declaration.isOff) continue;
            const index = this.#served.findIndex(
                ({ name, value }, index) => index >= next && name === declaration.name && value === declaration.value
            );
            if (index < 0) {
                const known = this.#served.find(({ name }) => name === declaration.name);
                declaration.inherits = known?.inherits ?? inheritedProperties?.has(declaration.name) ?? true;
                continue;
            }
            next = index + 1;
            const { inherits, isNameValid, isValid } = this.#served[index];
            Object.assign(declaration, { inherits, isNameValid, isValid });
        }
    }
}

const textOfServed = ({ name, value, priority }) => `${CSS.escape(name)}: ${value}${priority ? ` !${priority}` : ""};`;

let inheritedProperties = null;

/** Tells which properties inherit, from the reply to "getCSSDatabase", for declarations that the page has not seen. */
export function setPropertyDatabase(properties) {
    inheritedProperties = new Set(Object.keys(properties).filter(name => properties[name]?.isInherited));
}

const BLOCK_SIDES = [
    ["block-start", "top"],
    ["block-end", "bottom"],
];
const INLINE_SIDES = [
    ["inline-start", "left"],
    ["inline-end", "right"],
];

// The names that flow-relative properties stand for in horizontal text. Only the rules tell how the text runs, so where
// one of them turns it, the two kinds of names are left apart.
function physicalNames(entries) {
    const valueOf = name => entries.find(({ declaration }) => declaration.name === name)?.declaration.value;
    const names = new Map();
    if ((valueOf("writing-mode") ?? "horizontal-tb") !== "horizontal-tb") return names;
    names.set("block-size", "height").set("inline-size", "width");
    names.set("min-block-size", "min-height").set("min-inline-size", "min-width");
    names.set("max-block-size", "max-height").set("max-inline-size", "max-width");
    const sides = (valueOf("direction") ?? "ltr") === "ltr" ? [...BLOCK_SIDES, ...INLINE_SIDES] : BLOCK_SIDES;
    for (const [relative, side] of sides) {
        for (const property of ["margin", "padding"]) names.set(`${property}-${relative}`, `${property}-${side}`);
        for (const part of ["width", "style", "color"])
            names.set(`border-${relative}-${part}`, `border-${side}-${part}`);
        names.set(`inset-${relative}`, side);
    }
    return names;
}

/**
 * Marks the declarations that others override. The rules come with the winning one first, and those that are inherited
 * after the others, from the nearest element on. Returns the winning declarations by longhand, with their rules.
 */
export function cascade(rules) {
    const winners = new Map();
    const groups = new Map();
    for (const rule of rules) {
        if (!groups.has(rule.inheritedFrom)) groups.set(rule.inheritedFrom, []);
        groups.get(rule.inheritedFrom).push(rule);
    }
    for (const [inheritedFrom, group] of groups) {
        const levels = [[], [], [], []];
        for (const rule of group) {
            for (const declaration of rule.declarations.toReversed()) {
                declaration.isOverridden = false;
                if (declaration.isOff || !declaration.isValid) continue;
                if (inheritedFrom !== null && !declaration.inherits) continue;
                // Importance turns the order of the origins around.
                const level = declaration.isImportant ? (rule.isSystem ? 0 : 1) : rule.isSystem ? 3 : 2;
                levels[level].push({ rule, declaration });
            }
        }
        const entries = levels.flat();
        const physical = physicalNames(entries);
        for (const entry of entries) {
            const open = longhandsOf(entry.declaration.name)
                .map(name => physical.get(name) ?? name)
                .filter(name => !winners.has(name));
            entry.declaration.isOverridden = open.length === 0;
            for (const name of open) winners.set(name, entry);
        }
    }
    return winners;
}

/** The selectors of a list, as they are written. */
export function splitSelectors(content) {
    const selectors = [];
    let position = 0;
    while (position <= content.length) {
        const end = find(content, position, ",");
        selectors.push(content.slice(position, end).trim());
        position = end + 1;
    }
    return selectors;
}

export function isValidSelector(content) {
    try {
        document.createDocumentFragment().querySelector(content);
        return true;
    } catch {
        return false;
    }
}

// --- Values

const COLOR_FUNCTION = /^(?:rgba?|hsla?|hwb|lab|lch|oklab|oklch|color|color-mix|light-dark)$/i;
const NUMBER = /^[+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?(?:%|[a-z]+)?/i;

/**
 * The parts of a value, in order, as `{ kind, text }` with the kind "string", "number", "color", "variable" or "plain".
 */
export function valueParts(value) {
    const parts = [];
    const add = (kind, text) => {
        if (kind === "plain" && parts.at(-1)?.kind === "plain") parts.at(-1).text += text;
        else parts.push({ kind, text });
    };
    let position = 0;
    while (position < value.length) {
        const rest = value.slice(position);
        const number = NUMBER.exec(rest)?.[0];
        const word = /^(?:#[0-9a-f]+|-{0,2}[a-z_\u0080-\uffff][\w\u0080-\uffff-]*)/i.exec(rest)?.[0];
        let text;
        let kind = "plain";
        if (number) {
            text = number;
            kind = "number";
        } else if (word) {
            text = word;
            const isFunction = rest[word.length] === "(";
            if (/^url$/i.test(word) && isFunction) {
                text = value.slice(position, endOfToken(value, position));
                // With a quoted address, the address is a part of its own.
                if (text.length === 1) text = word;
                else kind = "string";
            } else if (isFunction && COLOR_FUNCTION.test(word)) {
                const end = find(value, position + word.length + 1, ")") + 1;
                const color = value.slice(position, end);
                if (!/\bvar\(/i.test(color) && CSS.supports("color", color)) {
                    text = color;
                    kind = "color";
                }
            } else if (word.startsWith("--")) {
                kind = "variable";
            } else if (!isFunction && !/^(?:inherit|initial|unset|revert|revert-layer|auto|none)$/i.test(word)) {
                if (CSS.supports("color", word)) kind = "color";
            }
        } else {
            text = value.slice(position, endOfToken(value, position));
            if (/^["']/.test(text)) kind = "string";
        }
        add(kind, text);
        position += text.length;
    }
    return parts;
}

/** Steps the number at a place in a value. Returns the new value and where the number is in it, or null for none. */
export function stepNumber(value, cursor, step) {
    for (const match of value.matchAll(/(?<![\w#.-])[+-]?(?:\d+\.?\d*|\.\d+)/g)) {
        const start = match.index;
        const end = start + match[0].length;
        if (cursor < start || cursor > end + (/^(?:%|[a-z]+)/i.exec(value.slice(end))?.[0].length ?? 0)) continue;
        const digits = Math.max(match[0].split(".")[1]?.length ?? 0, step % 1 === 0 ? 0 : 1);
        const stepped = String(Number((Number(match[0]) + step).toFixed(Math.min(digits, 10))));
        return {
            value: value.slice(0, start) + stepped + value.slice(end),
            start,
            end: start + stepped.length,
        };
    }
    return null;
}

// --- Completions

// What people write the most comes before the rest of the alphabet.
const COMMON_PROPERTIES = `display position color background background-color border border-radius margin margin-top
    margin-left padding width height max-width min-width font-size font-weight font-family line-height flex grid gap
    align-items justify-content opacity overflow transform transition text-align top left right bottom z-index cursor
    box-shadow content visibility`.split(/\s+/);

// The engine tells which of these a property takes.
const KEYWORDS = `none auto normal inherit initial unset revert block inline inline-block flex inline-flex grid
    inline-grid contents flow-root list-item table table-row table-cell static relative absolute fixed sticky visible
    hidden scroll clip collapse solid dashed dotted double groove ridge inset outset center left right top bottom start
    end flex-start flex-end self-start self-end baseline stretch space-between space-around space-evenly row row-reverse
    column column-reverse dense nowrap wrap wrap-reverse break-spaces pre pre-wrap pre-line break-word anywhere
    break-all keep-all ellipsis balance pretty bold bolder lighter italic oblique underline overline
    line-through wavy uppercase lowercase capitalize justify match-parent serif sans-serif monospace cursive
    fantasy system-ui ui-monospace smaller larger small medium large x-small x-large xx-large border-box
    content-box padding-box fit-content min-content max-content cover contain fill scale-down repeat no-repeat
    repeat-x repeat-y round space local both horizontal vertical smooth ease ease-in ease-out ease-in-out linear
    infinite alternate reverse forwards backwards running paused all pointer default text move grab grabbing
    not-allowed wait progress help crosshair zoom-in zoom-out col-resize row-resize disc circle square decimal
    inside outside isolate multiply screen overlay darken lighten strict layout paint style size inline-size
    light dark only from-image pixelated crisp-edges currentcolor transparent black white gray silver red maroon
    orange gold yellow olive lime green teal cyan aqua blue navy purple fuchsia magenta violet indigo pink brown
    tomato coral salmon crimson rebeccapurple`.split(/\s+/);

const keywords = new Map();

function keywordsOf(name) {
    let words = keywords.get(name);
    if (!words) {
        words = KEYWORDS.filter(word => CSS.supports(name, word)).sort();
        keywords.set(name, words);
    }
    return words;
}

const startsWithPrefix = (words, prefix) => words.filter(word => word.startsWith(prefix));

// A whole match comes first, as the one that Enter takes.
function completion(matches, prefix) {
    const others = matches.filter(match => match !== prefix);
    if (others.length === 0) return null;
    return { matches: others.length === matches.length ? others : [prefix, ...others], length: prefix.length };
}

/** Completions for the name of a property, in the form that `Completions` takes. */
export function completeProperty(names, value, cursor) {
    const prefix = value.slice(0, cursor).trimStart().toLowerCase();
    if (prefix === "" || cursor !== value.length) return null;
    const common = startsWithPrefix(COMMON_PROPERTIES, prefix).filter(name => names.includes(name));
    const others = startsWithPrefix(names, prefix).filter(name => !common.includes(name));
    return completion([...common, ...others.sort()], prefix);
}

/** Completions for the value of a property: what it takes, and the custom properties that the element has. */
export function completeValue(name, variables, value, cursor) {
    const before = value.slice(0, cursor);
    const variable = /\bvar\(\s*([\w-]*)$/.exec(before)?.[1];
    if (variable !== undefined) return completion(startsWithPrefix(variables.toSorted(), variable), variable);
    const prefix = /(?:^|[\s,(/])([a-z][\w-]*)$/i.exec(before)?.[1].toLowerCase();
    if (!prefix || /[\w-]/.test(value[cursor] ?? "") || isCustomProperty(name)) return null;
    return completion(startsWithPrefix(keywordsOf(name), prefix), prefix);
}
