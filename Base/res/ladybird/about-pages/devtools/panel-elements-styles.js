/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// The rules that apply to an element, and edits of them. An edit shows at once, goes to the page while the user types,
// and is checked against what the page made of it once the user is done.

import {
    Rule,
    cascade,
    changeDeclaration,
    completeProperty,
    completeValue,
    insertDeclarations,
    isCustomProperty,
    isValidSelector,
    parseDeclarations,
    removeDeclaration,
    setPropertyDatabase,
    splitSelectors,
    stepNumber,
    toggleDeclaration,
    valueParts,
} from "./css-model.js";
import { FilterField, editInline, element, fill, icon, showContextMenu, text, toolButton } from "./dom.js";
import { isGone } from "./protocol.js";

// A root element may have a thousand custom properties, which all of the page inherits.
const DECLARATIONS_AT_ONCE = 40;
const SELECTORS_AT_ONCE = 6;
const MAXIMUM_VALUE_LENGTH = 300;
const REVEAL_DURATION = 1200;

export class StylesPane {
    #shell;
    #undo;
    #tree;
    #onWinners;
    #onEdit;
    #onHover;
    #target = null;
    #node = null;
    #rules = [];
    #winners = new Map();
    #propertyNames = [];
    #canAddRules = false;
    #opened = new Set();
    #content;
    #pressed = null;

    // The server replaces the actors of all rules with each answer, so nothing is asked for while an edit is under way.
    #loading = null;
    #loadAgain = false;
    #isStale = false;
    #isEditing = false;
    #editor = null;
    #editCount = 0;
    #pendingWrites = 0;
    #writes = Promise.resolve();
    #preview = { wanted: new Map(), isSending: false };

    /**
     * `onWinners(winners)` gets the winning declarations whenever they may have changed. `onEdit()` runs when an edit of
     * a rule is in the page, which tells of no change then.
     */
    constructor({ shell, undo, tree, onWinners, onEdit, onHover }) {
        this.#shell = shell;
        this.#undo = undo;
        this.#tree = tree;
        this.#onWinners = onWinners;
        this.#onEdit = onEdit;
        this.#onHover = onHover;
        this.filter = new FilterField({ label: "Filter styles", onChange: () => this.#render() });
        this.addButton = toolButton({ label: "New rule", icon: "add", onClick: () => this.#addRule() });
        this.addButton.hidden = true;
        this.#content = element("div", { class: "rules mono" });
        this.element = element(
            "div",
            { class: "styles-pane" },
            element("div", { class: "scroll-content" }, this.#content)
        );
        this.#content.addEventListener("pointerdown", event => (this.#pressed = this.#placeOf(event)), true);
        this.#content.addEventListener("click", event => this.#onClick(event));
        this.#content.addEventListener("keydown", event => this.#onKeyDown(event));
        this.#content.addEventListener("contextmenu", event => this.#showMenu(event));
        this.#content.addEventListener("pointerover", event => this.#onPointerOver(event));
        this.#content.addEventListener("pointerleave", () => this.#onHover(null));
    }

    setTarget(target) {
        this.#editor?.cancel();
        this.#target = target;
        this.#node = null;
        this.#rules = [];
        this.#isStale = false;
        this.#preview.wanted.clear();
        this.#canAddRules = false;
        target.request("inspector", "getPageStyle").then(
            ({ pageStyle }) => {
                if (pageStyle?.traits?.addNewRule === true) this.#canAddRules = true;
                this.#updateAddButton();
            },
            () => {}
        );
        if (this.#propertyNames.length) return;
        target.request("cssProperties", "getCSSDatabase").then(
            ({ properties }) => {
                if (!properties) return;
                this.#propertyNames = Object.keys(properties);
                setPropertyDatabase(properties);
            },
            () => {}
        );
    }

    /** Shows the rules of an element or a pseudo-element, or nothing for null. */
    show(node) {
        if (node !== this.#node) {
            // What the user types is about the element before.
            this.#editor?.cancel();
            this.#node = node;
            this.#opened.clear();
            this.element.scrollTop = 0;
        }
        return this.#load();
    }

    /** Asks the page again, after something in it changed. */
    refresh() {
        this.#isStale = true;
        this.#settle();
    }

    /** Shows the declaration that gives a property its value. */
    async reveal(name) {
        const winner = this.#winners.get(name);
        if (!winner) return;
        if (this.filter.value) this.filter.value = "";
        this.#opened.add(winner.rule.place);
        this.#render();
        const row = this.#rowOf(this.#rules.indexOf(winner.rule), winner.rule.declarations.indexOf(winner.declaration));
        if (!row) return;
        row.scrollIntoView({ block: "nearest" });
        row.classList.add("revealed");
        setTimeout(() => row.classList.remove("revealed"), REVEAL_DURATION);
    }

    // --- What the page says

    #settle() {
        if (this.#isStale && !this.#isEditing && this.#pendingWrites === 0) this.#load();
    }

    #load() {
        if (this.#loading) {
            this.#loadAgain = true;
            return this.#loading;
        }
        this.#loading = (async () => {
            try {
                do {
                    this.#loadAgain = false;
                    await this.#loadOnce();
                } while (this.#loadAgain);
            } finally {
                this.#loading = null;
            }
        })();
        return this.#loading;
    }

    async #loadOnce() {
        const node = this.#node;
        const target = this.#target;
        const editCount = this.#editCount;
        this.#isStale = false;
        if (!node || !target) {
            this.#show([]);
            return;
        }
        let rules;
        try {
            const { entries } = await target.request("pageStyle", "getApplied", {
                node: node.actor,
                inherited: true,
                matchedSelectors: true,
                filter: "ua",
            });
            rules = (entries ?? []).filter(entry => entry?.rule).map(entry => new Rule(entry));
        } catch (error) {
            if (target === this.#target && node === this.#node && !isGone(error)) this.#show([]);
            return;
        }
        if (node !== this.#node || target !== this.#target) return;
        // What only inherits from others has nothing to say where nothing of it inherits.
        rules = rules.filter(
            rule => rule.inheritedFrom === null || rule.declarations.some(declaration => declaration.inherits)
        );
        if (!rules.some(rule => rule.isInline && rule.inheritedFrom === null) && node.isElement)
            rules.unshift(new Rule({ rule: { type: 100 } }));
        for (const rule of rules) {
            const owner = rule.inheritedFrom === null ? node : this.#tree.nodeOf(rule.inheritedFrom);
            rule.element = this.#tree.referenceTo(node);
            rule.owner = owner && this.#tree.referenceTo(owner);
            if (rule.isInline && !owner) rule.canEdit = false;
        }
        if (this.#isEditing || this.#pendingWrites) {
            this.#isStale = true;
            this.#takeActors(rules);
        } else if (editCount !== this.#editCount) {
            // This may be from before the edit.
            this.#loadAgain = true;
            this.#takeActors(rules);
        } else if (this.#isSame(rules)) {
            this.#takeActors(rules);
        } else {
            this.#show(rules);
        }
    }

    #isSame(rules) {
        return (
            rules.length === this.#rules.length &&
            rules.every((rule, index) => {
                const current = this.#rules[index];
                return (
                    rule.place === current.place &&
                    rule.text === current.text &&
                    rule.selectorText === current.selectorText &&
                    rule.canEdit === current.canEdit &&
                    rule.matchedSelectors.size === current.matchedSelectors.size &&
                    [...rule.matchedSelectors].every(index => current.matchedSelectors.has(index)) &&
                    rule.declarations.every(
                        ({ isValid, inherits }, index) =>
                            isValid === current.declarations[index]?.isValid &&
                            inherits === current.declarations[index]?.inherits
                    )
                );
            })
        );
    }

    #takeActors(rules) {
        const unused = new Set(rules);
        for (const rule of this.#rules) {
            for (const fresh of unused) {
                if (fresh.place !== rule.place) continue;
                rule.actor = fresh.actor;
                unused.delete(fresh);
                break;
            }
        }
    }

    #show(rules) {
        this.#rules = rules;
        if (rules.some(rule => rule.canEdit && !rule.isInline)) this.#canAddRules = true;
        this.#updateAddButton();
        this.#resolve();
        this.#render();
    }

    #updateAddButton() {
        this.addButton.hidden = !this.#canAddRules || !this.#node?.isElement;
    }

    #resolve() {
        this.#winners = cascade(this.#rules);
        this.#onWinners(this.#winners);
    }

    // --- Drawing

    #render() {
        const focused = this.#placeOf({ target: document.activeElement });
        if (!this.#node) {
            fill(this.#content, element("p", { class: "nothing" }, "Select an element to see its styles"));
            return;
        }
        const words = this.filter.value.toLowerCase().split(/\s+/).filter(Boolean);
        const matches = content => words.length > 0 && words.every(word => content.toLowerCase().includes(word));
        const sections = [];
        let heading = null;
        for (const [ruleIndex, rule] of this.#rules.entries()) {
            const isMatch = declaration => matches(`${declaration.name}: ${declaration.valueText}`);
            if (words.length && !matches(rule.selectorText) && !rule.declarations.some(isMatch)) continue;
            if (rule.inheritedFrom !== heading) {
                heading = rule.inheritedFrom;
                sections.push(this.#heading(heading));
            }
            sections.push(this.#section(rule, ruleIndex, isMatch));
        }
        if (sections.length === 0) sections.push(element("p", { class: "nothing" }, "No matching styles"));
        fill(this.#content, sections);
        if (focused?.part && !this.#isEditing) this.#focus(focused.ruleIndex, focused.index, focused.part);
    }

    #heading(actor) {
        const node = this.#tree.nodeOf(actor);
        return element(
            "div",
            { class: "inherited" },
            "Inherited from ",
            node
                ? element(
                      "button",
                      { type: "button", class: "node-link", "data-node": actor },
                      node.label.map(([className, content]) => text(className, content))
                  )
                : "a parent"
        );
    }

    #section(rule, ruleIndex, isMatch) {
        const part = (name, className, label, ...children) =>
            element(
                "span",
                {
                    class: className,
                    "data-part": name,
                    ...(rule.canEdit ? { tabindex: "0", role: "button", "aria-label": label } : {}),
                },
                children
            );

        const canEditSelector = rule.canEdit && !rule.isInline && !rule.isNested;
        const written = splitSelectors(rule.selectorText);
        const isPartial = !rule.isInline && written.length === rule.selectors.length;
        // The browser's own rules name most of the elements that there are.
        const isShort = rule.isSystem && isPartial && written.length > SELECTORS_AT_ONCE;
        const listed = [...written.entries()].filter(([index]) => !isShort || rule.matchedSelectors.has(index));
        const selector = listed.map(([index, content], place) => [
            place > 0 && ", ",
            element("span", { class: isPartial && !rule.matchedSelectors.has(index) ? "unmatched" : null }, content),
        ]);
        if (isShort) selector.push(text("unmatched", ", …"));

        // A declaration that does not inherit has no effect on the element.
        const shown = [...rule.declarations.entries()].filter(
            ([, declaration]) => rule.inheritedFrom === null || declaration.inherits
        );
        const limit = this.#opened.has(rule.place) || this.filter.value ? Infinity : DECLARATIONS_AT_ONCE;
        const isCut = shown.length > limit + DECLARATIONS_AT_ONCE / 2;
        const rows = (isCut ? shown.slice(0, limit) : shown).map(([index, declaration]) => {
            const isIgnored = declaration.isOverridden && !declaration.isOff;
            const problem = declaration.isOff || declaration.isValid ? null : this.#problemOf(declaration);
            return element(
                "div",
                {
                    class: [
                        "decl",
                        (isIgnored || problem) && "off",
                        declaration.isOff && "disabled",
                        isMatch(declaration) && "match",
                    ]
                        .filter(Boolean)
                        .join(" "),
                    "data-index": index,
                },
                rule.canEdit &&
                    element("input", {
                        type: "checkbox",
                        checked: !declaration.isOff,
                        "aria-label": `Use ${declaration.name}`,
                        tabindex: "-1",
                    }),
                part("name", "name a", `${declaration.name}, property`, declaration.name),
                ": ",
                part("value", "value", `${declaration.valueText}, value`, this.#value(declaration)),
                ";",
                problem && element("span", { class: "problem", "data-tooltip": problem }, icon("warning"))
            );
        });
        return element(
            "section",
            {
                class: `rule ${rule.canEdit ? "editable" : ""}`,
                "data-rule": ruleIndex,
                "aria-label": rule.selectorText,
            },
            element(
                "div",
                { class: "rule-head" },
                element(
                    "span",
                    { class: "selector" },
                    canEditSelector ? part("selector", null, `${rule.selectorText}, selector`, selector) : selector,
                    " {"
                ),
                this.#source(rule)
            ),
            rows,
            isCut &&
                element(
                    "button",
                    { type: "button", class: "show-more", "data-more": true },
                    `Show ${shown.length - limit} more`
                ),
            element("div", { class: "rule-end" }, "}")
        );
    }

    #problemOf(declaration) {
        return declaration.isNameValid ? "Invalid value" : "Unknown property";
    }

    #value(declaration) {
        const { value } = declaration;
        const shown = value.length > MAXIMUM_VALUE_LENGTH ? `${value.slice(0, MAXIMUM_VALUE_LENGTH)}…` : value;
        const pieces = valueParts(shown).map(({ kind, text: content }) => {
            if (kind === "number") return text("n", content);
            if (kind === "string") return text("s", content);
            if (kind === "color")
                return [element("span", { class: "swatch", style: { background: content } }), content];
            if (kind === "variable") {
                const winner = this.#winners.get(content)?.declaration;
                return element(
                    "span",
                    { class: winner ? "a" : "a unset", "data-tooltip": winner ? winner.value : "Not set" },
                    content
                );
            }
            return content;
        });
        if (declaration.isImportant) pieces.push(text("d", " !important"));
        return pieces;
    }

    #source(rule) {
        if (rule.isInline) return null;
        if (rule.isSystem) return element("span", { class: "source" }, "Browser");
        const sheet = rule.styleSheet && this.#shell.session?.resource("stylesheet", rule.styleSheet);
        if (!sheet) return null;
        const place = rule.line === null ? "" : `:${rule.line}`;
        return element(
            "button",
            { type: "button", class: "source", "data-source": true, "data-tooltip": sheet.href || sheet.nodeHref },
            `${nameOfSheet(sheet)}${place}`
        );
    }

    #rowOf(ruleIndex, index) {
        return this.#content.querySelector(`[data-rule="${ruleIndex}"] > [data-index="${index}"]`);
    }

    #partOf(ruleIndex, index, part) {
        const row =
            part === "selector"
                ? this.#content.querySelector(`[data-rule="${ruleIndex}"]`)
                : this.#rowOf(ruleIndex, index);
        return row?.querySelector(`[data-part="${part}"]`) ?? null;
    }

    #focus(ruleIndex, index, part) {
        this.#partOf(ruleIndex, index, part)?.focus({ preventScroll: true });
    }

    /** What is at an event, by index, as the rows may be drawn again between a press and its click. */
    #placeOf({ target }) {
        const section = target?.closest?.("[data-rule]");
        if (!section || !this.#content.contains(section)) return null;
        const row = target.closest("[data-index]");
        return {
            ruleIndex: Number(section.dataset.rule),
            index: row ? Number(row.dataset.index) : null,
            part: target.closest("[data-part]")?.dataset.part ?? null,
            isButton: target.closest("button, input, .problem") !== null,
            wasEditing: this.#isEditing,
        };
    }

    #onPointerOver(event) {
        const actor = event.target.closest?.("[data-node]")?.dataset.node;
        this.#onHover(actor ? this.#tree.nodeOf(actor) : null);
    }

    #onClick(event) {
        const { target } = event;
        const link = target.closest("[data-node]");
        if (link) {
            const node = this.#tree.nodeOf(link.dataset.node);
            if (node) this.#tree.select(node);
            return;
        }
        // A click of the keyboard has no press before it.
        const place = (event.detail > 0 && this.#pressed) || this.#placeOf(event);
        this.#pressed = null;
        const rule = place && this.#rules[place.ruleIndex];
        if (!rule) return;
        if (target.closest("[data-source]")) return this.#openSource(rule);
        if (target.closest("[data-more]")) {
            this.#opened.add(rule.place);
            return this.#render();
        }
        if (!rule.canEdit) return;
        if (target.matches("input[type=checkbox]")) return this.#toggle(rule, place.index);
        if (place.part) return this.#edit(rule, place.index, place.part);
        // Free space in a rule starts a new declaration. Right after an edit it only ends that one.
        if (!place.isButton && !place.wasEditing && !target.closest("button, input"))
            this.#editNew(rule, place.index ?? rule.declarations.length - 1);
    }

    #onKeyDown(event) {
        const place = this.#placeOf(event);
        const rule = place && this.#rules[place.ruleIndex];
        if (!rule?.canEdit || !place.part || event.metaKey || event.ctrlKey || event.altKey) return;
        if (event.key === "Enter") this.#edit(rule, place.index, place.part);
        else if (event.key === " " && place.index !== null) this.#toggle(rule, place.index);
        else if ((event.key === "Delete" || event.key === "Backspace") && place.index !== null)
            this.#change(rule, removeDeclaration(rule.text, rule.declarations[place.index]));
        else return;
        event.preventDefault();
        event.stopPropagation();
    }

    #showMenu(event) {
        const place = this.#placeOf(event);
        const rule = place && this.#rules[place.ruleIndex];
        if (!rule || event.target.closest("input, textarea")) return;
        const declaration = place.index === null ? null : rule.declarations[place.index];
        const copy = content => this.#shell.copy(content);
        const body = () =>
            rule.declarations.map(({ isOff, text }) => `    ${isOff ? `/* ${text} */` : text}\n`).join("");
        showContextMenu(event, [
            declaration && { label: "Copy value", action: () => copy(declaration.valueText) },
            declaration && { label: "Copy declaration", action: () => copy(declaration.text) },
            { label: "Copy rule", action: () => copy(`${rule.selectorText} {\n${body()}}`) },
            null,
            declaration &&
                rule.canEdit && {
                    label: "Delete declaration",
                    action: () => this.#change(rule, removeDeclaration(rule.text, declaration)),
                },
        ]);
    }

    #openSource(rule) {
        const sheet = this.#shell.session?.resource("stylesheet", rule.styleSheet);
        if (!sheet) return;
        this.#shell.showSource({
            url: sheet.href || sheet.nodeHref,
            sourceId: rule.styleSheet,
            line: rule.line ?? 1,
            column: Math.max(0, (rule.column ?? 1) - 1),
        });
    }

    // --- Edits

    #toggle(rule, index) {
        const declaration = rule.declarations[index];
        if (declaration) this.#change(rule, toggleDeclaration(rule.text, declaration));
    }

    #edit(rule, index, part) {
        if (part === "selector") this.#editSelector(rule);
        else if (!rule.declarations[index]) return;
        else if (part === "name") this.#editName(rule, index);
        else this.#editValue(rule, index);
    }

    #startEditor(anchor, { commit, cancel = null, ...options }) {
        this.#isEditing = true;
        const finish = callback => {
            this.#isEditing = false;
            this.#editor = null;
            callback?.();
            this.#settle();
        };
        const handle = editInline(anchor, {
            ...options,
            commit: (value, details) => finish(() => commit(value, details)),
            cancel: () => finish(cancel),
        });
        this.#editor = handle;
        handle.element.scrollIntoView({ block: "nearest" });
        return handle;
    }

    #nameEditor(anchor, { value, commit, cancel }) {
        let isNamed = false;
        const handle = this.#startEditor(anchor, {
            value,
            label: "Property",
            complete: (value, cursor) => completeProperty(this.#propertyNames, value, cursor),
            preselect: true,
            commit: (value, details) => commit(value.trim(), isNamed ? { ...details, move: "next" } : details),
            cancel,
        });
        // A colon ends the name, as in a style sheet, and so does a name from the list.
        const goOn = () => {
            isNamed = true;
            handle.commit();
        };
        handle.element.addEventListener("completed", goOn);
        handle.element.addEventListener("keydown", event => {
            if (event.key !== ":" || handle.element.value.trim() === "") return;
            event.preventDefault();
            goOn();
        });
        return handle;
    }

    #valueEditor(anchor, { name, value, preview, commit, cancel }) {
        const variables = [...this.#winners.keys()].filter(isCustomProperty);
        const handle = this.#startEditor(anchor, {
            value,
            label: `Value of ${name}`,
            complete: (value, cursor) => completeValue(name, variables, value, cursor),
            commit: (value, details) => commit(value.trim().replace(/;$/, "").trim(), details),
            cancel,
        });
        const { element: input } = handle;
        const change = () => preview(input.value.trim());
        input.addEventListener("input", change);
        input.addEventListener("completed", change);
        input.addEventListener("keydown", event => {
            const direction = { ArrowUp: 1, ArrowDown: -1 }[event.key];
            if (event.defaultPrevented || !direction || event.metaKey || event.ctrlKey) return;
            const size = event.shiftKey ? 10 : event.altKey ? 0.1 : 1;
            const stepped = stepNumber(input.value, input.selectionStart, direction * size);
            if (!stepped) return;
            event.preventDefault();
            input.value = stepped.value;
            input.setSelectionRange(stepped.start, stepped.end);
            change();
        });
        return handle;
    }

    #editName(rule, index) {
        const ruleIndex = this.#rules.indexOf(rule);
        const anchor = this.#partOf(ruleIndex, index, "name");
        const declaration = rule.declarations[index];
        if (!anchor || !declaration) return;
        this.#nameEditor(anchor, {
            value: declaration.authoredName,
            commit: (name, { move, changed }) => {
                if (name === "") {
                    this.#change(rule, removeDeclaration(rule.text, declaration));
                    if (move === "next" || move === "down") this.#editFrom(rule, index);
                    return;
                }
                if (changed) this.#change(rule, changeDeclaration(rule.text, declaration, { name }));
                if (move === "next" || move === "down") this.#editValue(rule, index);
                else if (move === "previous" && index > 0) this.#editValue(rule, index - 1);
                else if (move === "previous") this.#editSelector(rule);
            },
            cancel: () => this.#focus(ruleIndex, index, "name"),
        });
    }

    #editValue(rule, index) {
        const ruleIndex = this.#rules.indexOf(rule);
        const anchor = this.#partOf(ruleIndex, index, "value");
        const declaration = rule.declarations[index];
        if (!anchor || !declaration) return;
        const before = rule.text;
        let isPreviewed = false;
        const restore = () => isPreviewed && this.#previewText(rule, before);
        this.#valueEditor(anchor, {
            name: declaration.name,
            value: inOneLine(declaration.valueText),
            preview: value => {
                if (declaration.isOff || value === "") return;
                isPreviewed = true;
                this.#previewText(rule, changeDeclaration(before, declaration, { value }));
            },
            commit: (value, { move, changed }) => {
                const isRemoved = changed && value === "";
                if (isRemoved) this.#change(rule, removeDeclaration(before, declaration));
                else if (changed && value !== declaration.valueText)
                    this.#change(rule, changeDeclaration(before, declaration, { value }));
                else restore();
                if (move === "next") this.#editFrom(rule, isRemoved ? index : index + 1);
                else if (move === "previous") this.#editName(rule, index);
                else if (move === "down") this.#focus(ruleIndex, index, "value");
            },
            cancel: () => {
                restore();
                this.#focus(ruleIndex, index, "value");
            },
        });
    }

    // Goes on with the declaration at an index, or with a new one after the last.
    #editFrom(rule, index) {
        if (index < rule.declarations.length) this.#editName(rule, index);
        else this.#editNew(rule, rule.declarations.length - 1);
    }

    /** Adds a declaration after the one at an index, or as the first for -1. */
    #editNew(rule, index) {
        const ruleIndex = this.#rules.indexOf(rule);
        const section = this.#content.querySelector(`[data-rule="${ruleIndex}"]`);
        if (!section) return;
        const previous = rule.declarations[index] ?? null;
        const before = rule.text;
        const nameAnchor = element("span", { class: "draft" }, "\u200b");
        const row = element("div", { class: "decl" }, nameAnchor);
        const place = this.#rowOf(ruleIndex, index)?.nextSibling ?? section.querySelector(".rule-end");
        section.insertBefore(row, previous ? place : (this.#rowOf(ruleIndex, 0) ?? place));

        const insert = (added, { move }) => {
            const count = parseDeclarations(added).length;
            this.#change(rule, insertDeclarations(before, previous, added));
            if (count && (move === "next" || move === "down")) this.#editNew(rule, index + count);
        };
        this.#nameEditor(nameAnchor, {
            value: "",
            commit: (name, { move }) => {
                // Whole declarations can be pasted in place of a name.
                if (parseDeclarations(name).length > 0) {
                    row.remove();
                    return insert(/;\s*$/.test(name) ? name : `${name};`, { move: null });
                }
                if (name === "" || move === null || move === "previous") {
                    row.remove();
                    if (move === "previous" && index >= 0) this.#editValue(rule, index);
                    else if (move !== null) this.#focus(ruleIndex, index, "value");
                    return;
                }
                const anchor = element("span", { class: "draft" }, "\u200b");
                fill(row, text("name a", name), ": ", anchor);
                let isPreviewed = false;
                const addedText = value =>
                    insertDeclarations(
                        before,
                        previous,
                        changeDeclaration("x: y;", parseDeclarations("x: y;")[0], { name, value })
                    );
                this.#valueEditor(anchor, {
                    name,
                    value: "",
                    preview: value => {
                        isPreviewed = true;
                        this.#previewText(rule, value === "" ? before : addedText(value));
                    },
                    commit: (value, details) => {
                        row.remove();
                        if (value !== "") {
                            const [added] = parseDeclarations(`${name}: ;`);
                            return insert(
                                added ? changeDeclaration(`${name}: ;`, added, { value }) : `${name}: ${value};`,
                                details
                            );
                        }
                        if (isPreviewed) this.#previewText(rule, before);
                    },
                    cancel: () => {
                        row.remove();
                        if (isPreviewed) this.#previewText(rule, before);
                    },
                });
            },
            cancel: () => row.remove(),
        });
    }

    #editSelector(rule) {
        const ruleIndex = this.#rules.indexOf(rule);
        const anchor = this.#partOf(ruleIndex, null, "selector");
        if (!anchor) return;
        const before = rule.selectorText;
        this.#startEditor(anchor, {
            value: before,
            label: "Selector",
            commit: (value, { move, changed }) => {
                const selector = value.trim();
                if (changed && selector !== before) this.#changeSelector(rule, before, selector);
                else if (move === "next" || move === "down") this.#editFrom(rule, 0);
            },
            cancel: () => this.#focus(ruleIndex, null, "selector"),
        });
    }

    async #changeSelector(rule, before, after) {
        if (!isValidSelector(after)) return this.#shell.notify("Not a valid selector");
        const reference = rule.element;
        const set = (from, to) => async () => {
            const current = await this.#findRule(reference, rule, rule => rule.selectorText === from);
            await this.#setSelector(current, reference.node, to);
        };
        try {
            await set(before, after)();
        } catch (error) {
            if (!isGone(error)) this.#shell.notify("The selector could not be changed");
            return this.refresh();
        }
        const isListed = this.#rules.some(({ place, selectorText }) => place === rule.place && selectorText === after);
        if (isListed || rule.isLasting) this.#undo.add({ apply: set(before, after), revert: set(after, before) });
        if (!isListed && reference.node === this.#node) this.#shell.notify("This element no longer matches the rule");
    }

    async #setSelector(rule, node, value) {
        await this.#target.requestActor(rule.actor, "modifySelector", { node: node.actor, value, editAuthored: true });
        this.#shell.session?.resourceChanged("stylesheet", rule.styleSheet);
        this.#onEdit();
        await this.#load();
    }

    async #addRule() {
        const node = this.#node;
        if (!node) return;
        const places = new Set(this.#rules.map(rule => rule.place));
        try {
            await this.#target.request("pageStyle", "addNewRule", { node: node.actor, pseudoClasses: [] });
        } catch (error) {
            if (!isGone(error)) this.#shell.notify("A rule could not be added");
            return;
        }
        await this.#load();
        if (node !== this.#node) return;
        const empty = this.#rules.filter(rule => rule.isEmpty && rule.canEdit && !rule.isInline);
        const rule = empty.find(rule => !places.has(rule.place)) ?? empty[0];
        if (!rule) return;
        // Nothing removes a rule, so that one without an element stands for none.
        const reference = this.#tree.referenceTo(node);
        const setSelector = value => async () => {
            const current = await this.#findRule(reference, rule, () => true);
            await this.#setSelector(current, reference.node, value);
        };
        this.#undo.add({ apply: setSelector(rule.selectorText), revert: setSelector(":not(*)") });
        if (this.filter.value) this.filter.value = "";
        this.#editSelector(rule);
    }

    // Shows a change of a rule at once, and makes it in the page.
    #change(rule, after) {
        const before = rule.text;
        if (after === before) return;
        ++this.#editCount;
        this.#preview.wanted.clear();
        rule.text = after;
        this.#resolve();
        this.#render();

        const { element: reference, owner, isInline } = rule;
        const set = (from, to) => async () => {
            if (isInline) await this.#writeAttribute(owner.node, to);
            else {
                const isIt = rule => rule.text === from || rule.text === to;
                const current = await this.#findRule(reference, rule, isIt);
                await this.#write(current, to);
            }
            this.refresh();
        };
        this.#undo.perform({ apply: set(before, after), revert: set(after, before) }).catch(error => {
            if (!isGone(error) || error.code === "unknownActor") this.#shell.notify("This could not be changed");
            this.refresh();
        });
    }

    // Finds a rule again. It may be one of another element than the selected one, which is selected then.
    async #findRule(reference, sought, isIt) {
        if (reference.node !== this.#node) {
            await this.#tree.select(reference.node);
            await this.show(reference.node);
        }
        const candidates = this.#rules.filter(rule => rule.place === sought.place);
        // One with another selector may be there without being of this element.
        const rule = candidates.find(isIt) ?? candidates[0] ?? (sought.isLasting ? sought : null);
        if (!rule) throw new Error("The element does not have this rule any more");
        return rule;
    }

    // One write goes out after the other, and the rules are asked for again only after the last one.
    #write(rule, content) {
        ++this.#pendingWrites;
        const write = this.#writes.then(async () => {
            if (rule.isInline) return this.#writeAttribute(rule.owner.node, content);
            await this.#target.requestActor(rule.actor, "setRuleText", { newText: content, modifications: [] });
            this.#shell.session?.resourceChanged("stylesheet", rule.styleSheet);
        });
        this.#writes = write
            .catch(() => {})
            .then(() => {
                --this.#pendingWrites;
                this.#onEdit();
                this.#settle();
            });
        return write;
    }

    async #writeAttribute(node, content) {
        const style = content.trim() === "" ? {} : { newValue: content };
        await this.#target.requestActor(node.actor, "modifyAttributes", {
            modifications: [{ attributeName: "style", ...style }],
        });
    }

    // Lets the page show what the user types. Only the latest text of a rule goes out while an earlier one is on its
    // way.
    async #previewText(rule, content) {
        const preview = this.#preview;
        preview.wanted.set(rule, content);
        if (preview.isSending) return;
        preview.isSending = true;
        while (preview.wanted.size) {
            const [[rule, content]] = preview.wanted;
            preview.wanted.delete(rule);
            // An edit that fails says so when it is done.
            await this.#write(rule, content).catch(() => {});
        }
        preview.isSending = false;
    }
}

// A line break in a value is a space, but for one that is escaped in a string, which is nothing.
function inOneLine(value) {
    return value.replace(/\\\r?\n/g, "").replace(/\s*[\r\n]\s*/g, " ");
}

function nameOfSheet({ href, title }) {
    if (!href) return title || "<style>";
    const url = URL.parse(href);
    if (!url) return href;
    if (url.protocol === "data:") return "data:";
    return decodedName(url.pathname.split("/").filter(Boolean).at(-1)) || url.host;
}

function decodedName(name) {
    try {
        return name && decodeURIComponent(name);
    } catch {
        return name;
    }
}
