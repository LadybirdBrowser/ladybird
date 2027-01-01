/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// Finds the parts of source text to color, a line at a time: JavaScript and JSON, CSS, and HTML with both in it. Each
// tokenizer has the form that `TextView` describes. The state between two lines is a string, as most lines of a long
// file share one of a few.

export const TokenKind = Object.freeze({
    End: 0,
    Punctuation: 1,
    Word: 2,
    Number: 3,
    String: 4,
    Template: 5,
    RegularExpression: 6,
    LineComment: 7,
    BlockComment: 8,
});

const KEYWORDS = new Set(
    `async await break case catch class const continue debugger default delete do else enum export extends false finally
    for function if implements import in instanceof interface let new null of package private protected public return
    static super switch this throw true try typeof undefined var void while with yield`.split(/\s+/)
);
// Words that stand for a value, so that a slash after them divides.
const VALUE_WORDS = new Set(["false", "null", "super", "this", "true", "undefined"]);

const WORD = /[\p{ID_Start}$_#\\][\p{ID_Continue}$\u200c\u200d\\]*/uy;
const NUMBER = /(?:0[xXbBoO][\da-fA-F_]+|(?:\d[\d_]*(?:\.[\d_]*)?|\.\d[\d_]*)(?:[eE][+-]?[\d_]+)?)n?/y;
const PUNCTUATION =
    />>>=|\.\.\.|===|!==|\*\*=|<<=|>>=|>>>|&&=|\|\|=|\?\?=|=>|==|!=|<=|>=|&&|\|\||\?\?|\?\.(?!\d)|\+\+|--|\+=|-=|\*=|\/=|%=|&=|\|=|\^=|<<|>>|\*\*|[^]/y;
const FLAGS = /[\p{ID_Continue}$]*/uy;

function matchAt(pattern, source, position) {
    pattern.lastIndex = position;
    return pattern.test(source) ? pattern.lastIndex : position;
}

const isKeyword = word => KEYWORDS.has(word);

/** Whether a slash after this word starts a regular expression. */
const comesBeforeValue = word => KEYWORDS.has(word) && !VALUE_WORDS.has(word);

export { comesBeforeValue, isKeyword };

/**
 * Splits JavaScript into tokens without parsing it. The state after the text it was given lets another one go on with
 * the next line. It has these parts:
 * - The mode: "r" where a value may start, so that a slash starts a regular expression, "k" where the name of a
 *   property may start as well, "d" after a value, "c" in a block comment, "`" in the text of a template, and a quote
 *   in a string that goes on in the next line.
 * - For each brace that is open in a template, "$" for the template's own and "{" for the others.
 */
export class JavaScriptLexer {
    #source;
    #mode;
    #braces;

    kind = TokenKind.End;
    start = 0;
    end = 0;

    constructor(source, state = "r") {
        this.#source = source;
        this.#mode = state[0];
        this.#braces = state.slice(1);
    }

    get state() {
        return this.#mode + this.#braces;
    }

    get text() {
        return this.#source.slice(this.start, this.end);
    }

    /** Whether the token after the current one may be the name of a property. */
    get isBeforeName() {
        return this.#mode === "k";
    }

    /** Goes to the next token. Gives false at the end. */
    next() {
        const source = this.#source;
        let position = this.end;
        if (this.#mode === "c") return this.#blockComment(position, position);
        if (this.#mode === "`") return this.#template(position, position);
        if (this.#mode === "'" || this.#mode === '"') return this.#string(position, position, this.#mode);

        for (; position < source.length; ++position) {
            const code = source.charCodeAt(position);
            if (code === 32 || (code >= 9 && code <= 13) || code === 0xa0 || code === 0xfeff) continue;
            if (code === 0x2028 || code === 0x2029) continue;
            break;
        }
        this.start = this.end = position;
        if (position >= source.length) {
            this.kind = TokenKind.End;
            return false;
        }

        const code = source.charCodeAt(position);
        const following = source.charCodeAt(position + 1);
        // '
        if (code === 39 || code === 34) return this.#string(position, position + 1, source[position]);
        // `
        if (code === 96) return this.#template(position, position + 1);
        // /
        if (code === 47) {
            if (following === 47) return this.#lineComment(position);
            if (following === 42) return this.#blockComment(position, position + 2);
            if (this.#mode !== "d") {
                const end = this.#endOfRegularExpression(position);
                if (end > position) return this.#set(TokenKind.RegularExpression, end, "d");
            }
        }
        // A digit, or a dot before one.
        if ((code >= 48 && code <= 57) || (code === 46 && following >= 48 && following <= 57))
            return this.#set(TokenKind.Number, matchAt(NUMBER, source, position), "d");

        // #!
        if (code === 35 && following === 33 && position === 0) return this.#lineComment(position);
        const endOfWord = matchAt(WORD, source, position);
        if (endOfWord > position) {
            const isProperty = source[this.#previousPosition(position)] === ".";
            const isBeforeValue = !isProperty && comesBeforeValue(source.slice(position, endOfWord));
            return this.#set(TokenKind.Word, endOfWord, isBeforeValue ? "r" : "d");
        }
        return this.#punctuation(position, matchAt(PUNCTUATION, source, position));
    }

    #set(kind, end, mode) {
        this.kind = kind;
        this.end = end;
        this.#mode = mode;
        return true;
    }

    #previousPosition(position) {
        do --position;
        while (position >= 0 && /\s/.test(this.#source[position]));
        return position;
    }

    #punctuation(position, end) {
        const mark = this.#source.slice(position, end);
        if (mark === "{") {
            if (this.#braces) this.#braces += "{";
            return this.#set(TokenKind.Punctuation, end, "k");
        }
        if (mark === "}") {
            const brace = this.#braces.at(-1);
            this.#braces = this.#braces.slice(0, -1);
            if (brace === "$") return this.#template(position, end);
            return this.#set(TokenKind.Punctuation, end, "r");
        }
        if (mark === ",") return this.#set(TokenKind.Punctuation, end, "k");
        // After these there is a value to divide. That is wrong for the parenthesis of an `if`, and for what decrements
        // the value after it, before which no regular expression can be.
        const isAfterValue = mark === ")" || mark === "]" || mark === "++" || mark === "--";
        return this.#set(TokenKind.Punctuation, end, isAfterValue ? "d" : "r");
    }

    #lineComment(position) {
        let end = position;
        while (end < this.#source.length && !isLineEnd(this.#source.charCodeAt(end))) ++end;
        return this.#set(TokenKind.LineComment, end, this.#mode);
    }

    #blockComment(start, from) {
        if (from >= this.#source.length && start === from) return this.#stop();
        const end = this.#source.indexOf("*/", from);
        this.start = start;
        // What came before the comment matters less than that a slash after it mostly starts another one.
        return end < 0
            ? this.#set(TokenKind.BlockComment, this.#source.length, "c")
            : this.#set(TokenKind.BlockComment, end + 2, this.#mode === "c" ? "r" : this.#mode);
    }

    #template(start, from) {
        const source = this.#source;
        if (from >= source.length && start === from) return this.#stop();
        this.start = start;
        for (let position = from; position < source.length; ++position) {
            const code = source.charCodeAt(position);
            if (code === 92) ++position;
            else if (code === 96) return this.#set(TokenKind.Template, position + 1, "d");
            else if (code === 36 && source.charCodeAt(position + 1) === 123) {
                this.#braces += "$";
                return this.#set(TokenKind.Template, position + 2, "r");
            }
        }
        return this.#set(TokenKind.Template, source.length, "`");
    }

    #string(start, from, quote) {
        const source = this.#source;
        if (from >= source.length && start === from) return this.#stop();
        this.start = start;
        const quoteCode = quote.charCodeAt(0);
        for (let position = from; position < source.length; ++position) {
            const code = source.charCodeAt(position);
            if (code === 92) {
                if (position === source.length - 1) return this.#set(TokenKind.String, source.length, quote);
                ++position;
            } else if (code === quoteCode) return this.#set(TokenKind.String, position + 1, "d");
            // The string has no end, which is an error in the script.
            else if (code === 10 || code === 13) return this.#set(TokenKind.String, position, "d");
        }
        return this.#set(TokenKind.String, source.length, "d");
    }

    #stop() {
        this.start = this.end = this.#source.length;
        this.kind = TokenKind.End;
        return false;
    }

    #endOfRegularExpression(start) {
        const source = this.#source;
        let isInClass = false;
        for (let position = start + 1; position < source.length; ++position) {
            const code = source.charCodeAt(position);
            if (isLineEnd(code)) return start;
            if (code === 92) ++position;
            else if (code === 91) isInClass = true;
            else if (code === 93) isInClass = false;
            else if (code === 47 && !isInClass) return matchAt(FLAGS, source, position + 1);
        }
        return start;
    }
}

const isLineEnd = code => code === 10 || code === 13 || code === 0x2028 || code === 0x2029;

const isBeforeColon = (line, position) => {
    while (position < line.length && (line[position] === " " || line[position] === "\t")) ++position;
    return line[position] === ":";
};

const CLASSES = {
    [TokenKind.Number]: "n",
    [TokenKind.Template]: "s",
    [TokenKind.RegularExpression]: "s",
    [TokenKind.LineComment]: "d",
    [TokenKind.BlockComment]: "d",
};

/** Colors JavaScript, and JSON with it. */
export const tokenizer = {
    initialState: "r",
    tokenize(line, state) {
        const lexer = new JavaScriptLexer(line, state);
        const tokens = [];
        let mayBeName = lexer.isBeforeName;
        let isAfterDot = false;
        while (lexer.next()) {
            const { kind, start, end } = lexer;
            if (kind === TokenKind.Word) {
                if (isAfterDot || (mayBeName && isBeforeColon(line, end))) tokens.push([start, end, "a"]);
                else if (isKeyword(line.slice(start, end))) tokens.push([start, end, "t"]);
            } else if (kind === TokenKind.String) {
                tokens.push([start, end, mayBeName && isBeforeColon(line, end) ? "a" : "s"]);
            } else if (CLASSES[kind]) {
                tokens.push([start, end, CLASSES[kind]]);
            }
            if (kind === TokenKind.LineComment || kind === TokenKind.BlockComment) continue;
            mayBeName = lexer.isBeforeName;
            isAfterDot = kind === TokenKind.Punctuation && (lexer.text === "." || lexer.text === "?.");
        }
        return { tokens, state: lexer.state };
    },
};

const CSS_TOKEN =
    /(\/\*)|("(?:[^"\\]|\\.)*"?|'(?:[^'\\]|\\.)*'?)|(@[-\w]+)|(--[-\w]+)|(![ \t]*important)|(#[\da-fA-F]{3,8}(?![-\w]))|([+-]?(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?(?:%|[a-zA-Z]+)?)|([{};:])|([-\w\u0080-\uffff]+)|\s+|[^]/y;

/**
 * Colors CSS. The state is how many blocks are open, after one character for the place: "s" at the start of a
 * statement, "p" in a selector or the prelude of an at-rule, "v" in the value of a declaration. In a comment a "/" comes first.
 */
export const cssTokenizer = {
    initialState: "s0",
    tokenize(line, state) {
        const tokens = [];
        let position = 0;
        let isInComment = state[0] === "/";
        let place = state[isInComment ? 1 : 0];
        let depth = Number(state.slice(isInComment ? 2 : 1)) || 0;
        const comment = start => {
            const end = line.indexOf("*/", position);
            isInComment = end < 0;
            position = end < 0 ? line.length : end + 2;
            if (position > start) tokens.push([start, position, "d"]);
        };
        if (isInComment) comment(0);
        while (position < line.length) {
            CSS_TOKEN.lastIndex = position;
            const match = CSS_TOKEN.exec(line);
            const start = position;
            position = CSS_TOKEN.lastIndex;
            const [, commentStart, string, atKeyword, customName, important, color, number, mark, word] = match;
            if (commentStart) {
                comment(start);
                continue;
            }
            if (mark === "{") {
                ++depth;
                place = "s";
            } else if (mark === "}") {
                depth = Math.max(0, depth - 1);
                place = "s";
            } else if (mark === ";") {
                place = "s";
            } else if (string) {
                tokens.push([start, position, "s"]);
            } else if (place === "v") {
                if (number || color) tokens.push([start, position, "n"]);
                else if (customName) tokens.push([start, position, "a"]);
                else if (important) tokens.push([start, position, "t"]);
            } else if (atKeyword) {
                tokens.push([start, position, "t"]);
                place = "p";
            } else if (place === "s" && match[0].trim()) {
                // A nested rule looks like a declaration up to its brace.
                const rest = line.slice(start);
                const isDeclaration = depth > 0 && /^[-\w]+[ \t]*:(?![^;{}]*\{)/.test(rest);
                if (isDeclaration && (word || customName)) {
                    tokens.push([start, position, "a"]);
                    position = line.indexOf(":", position) + 1;
                    place = "v";
                } else {
                    place = "p";
                    const end = start + /^[^{};]*?(?=\s*(?:\/\*|[{};]|$))/.exec(rest)[0].length;
                    if (end > start) {
                        tokens.push([start, end, "t"]);
                        position = end;
                    }
                }
            } else if (place === "p" && number) {
                tokens.push([start, position, "n"]);
            }
        }
        return { tokens, state: `${isInComment ? "/" : ""}${place}${depth}` };
    },
};

const TAG_NAME = /<\/?[a-zA-Z][^\s/>]*/y;
const ATTRIBUTE_NAME = /[^\s/>=]+/y;
const UNQUOTED_VALUE = /[^\s>]+/y;

/**
 * Colors HTML. The state is one character for the place and what belongs to it: "x" in text, "!" in a comment, "<" in a
 * tag and "=" before an attribute's value, both with the tag's name, a quote in a value, with the name as well, and "j"
 * and "c" with the state of the script or the style sheet.
 */
export const htmlTokenizer = {
    initialState: "x",
    tokenize(line, state) {
        const tokens = [];
        let position = 0;
        const push = (start, end, className) => end > start && tokens.push([start, end, className]);
        // At the end of the line there may still be a state to change.
        for (;;) {
            const place = state[0];
            const rest = state.slice(1);
            if (place === "j" || place === "c") {
                const inner = place === "j" ? tokenizer : cssTokenizer;
                const close = (place === "j" ? /<\/script/i : /<\/style/i).exec(line.slice(position));
                const end = close ? position + close.index : line.length;
                const result = inner.tokenize(line.slice(position, end), rest);
                for (const [start, stop, className] of result.tokens)
                    tokens.push([start + position, stop + position, className]);
                position = end;
                state = close ? "x" : place + result.state;
                if (!close) break;
                continue;
            }
            if (position >= line.length) break;
            if (place === "!") {
                const end = line.indexOf("-->", position);
                push(position, end < 0 ? line.length : end + 3, "d");
                position = end < 0 ? line.length : end + 3;
                if (end >= 0) state = "x";
            } else if (place === "x") {
                const start = line.indexOf("<", position);
                if (start < 0) break;
                position = start + 1;
                if (line.startsWith("<!--", start)) {
                    const end = line.indexOf("-->", start + 4);
                    position = end < 0 ? line.length : end + 3;
                    push(start, position, "d");
                    if (end < 0) state = "!";
                } else if (line[start + 1] === "!" || line[start + 1] === "?") {
                    const end = line.indexOf(">", start);
                    position = end < 0 ? line.length : end + 1;
                    push(start, position, "d");
                } else {
                    const end = matchAt(TAG_NAME, line, start);
                    if (end > start) {
                        push(start, end, "t");
                        position = end;
                        state = `<${line.slice(start + 1, end).toLowerCase()}`;
                    }
                }
            } else if (place === '"' || place === "'") {
                const end = line.indexOf(place, position);
                push(position, end < 0 ? line.length : end + 1, "s");
                position = end < 0 ? line.length : end + 1;
                if (end >= 0) state = `<${rest}`;
            } else if (/\s/.test(line[position])) {
                ++position;
            } else if (line[position] === ">") {
                push(position, position + 1, "t");
                ++position;
                state = rest === "script" ? `j${tokenizer.initialState}` : "x";
                if (rest === "style") state = `c${cssTokenizer.initialState}`;
            } else if (place === "=") {
                if (line[position] === '"' || line[position] === "'") {
                    const quote = line[position];
                    const end = line.indexOf(quote, position + 1);
                    push(position, end < 0 ? line.length : end + 1, "s");
                    position = end < 0 ? line.length : end + 1;
                    state = end < 0 ? quote + rest : `<${rest}`;
                } else {
                    const end = matchAt(UNQUOTED_VALUE, line, position);
                    push(position, end, "s");
                    position = end;
                    state = `<${rest}`;
                }
            } else if (line[position] === "=") {
                ++position;
                state = `=${rest}`;
            } else if (line[position] === "/") {
                push(position, position + 1, "t");
                ++position;
            } else {
                const end = matchAt(ATTRIBUTE_NAME, line, position);
                push(position, end, "a");
                position = Math.max(end, position + 1);
            }
        }
        return { tokens, state };
    },
};

/** The tokenizer for a resource of this type, or null for one to show without colors. */
export function tokenizerFor(contentType, url = "") {
    const type = String(contentType ?? "")
        .split(";")[0]
        .trim()
        .toLowerCase();
    if (/(?:java|ecma)script$|[/+]json$|importmap/.test(type)) return tokenizer;
    if (type === "text/css") return cssTokenizer;
    if (/html|[/+]xml$/.test(type)) return htmlTokenizer;
    const extension = /\.(\w+)(?:[?#]|$)/.exec(url.slice(url.lastIndexOf("/") + 1))?.[1].toLowerCase();
    if (["js", "mjs", "cjs", "json", "map"].includes(extension)) return tokenizer;
    if (extension === "css") return cssTokenizer;
    if (["html", "htm", "xhtml", "svg", "xml"].includes(extension)) return htmlTokenizer;
    return null;
}
