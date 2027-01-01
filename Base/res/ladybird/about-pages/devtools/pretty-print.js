/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// Lays minified JavaScript, or JSON, out in lines. It works on tokens without parsing them, and only changes the space
// between two, so the worst that code it misreads can get is an odd layout.

import { JavaScriptLexer, TokenKind, comesBeforeValue, isKeyword } from "./highlight-js.js";

const INDENT = "  ";
// What is deeper lines up with its parent, as the spaces of each line would outgrow the text.
const MAXIMUM_INDENT = 100;
const WIDE_LINE = 100;
const TOKENS_AT_ONCE = 20000;

const Bracket = Object.freeze({
    // The braces of statements and of class bodies.
    Block: 0,
    Switch: 1,
    // The braces of an object, or of names to import or to take apart.
    Object: 2,
    Array: 3,
    Parenthesis: 4,
    // The head of a statement, which another one follows.
    Head: 5,
    SwitchHead: 6,
    // The condition of a `do`, which ends its statement.
    DoCondition: 7,
});

const isBlock = type => type === Bracket.Block || type === Bracket.Switch;

// What a word makes of the parenthesis after it.
const HEADS = {
    for: Bracket.Head,
    if: Bracket.Head,
    while: Bracket.Head,
    with: Bracket.Head,
    switch: Bracket.SwitchHead,
};
// After these words a brace opens an object.
const BEFORE_OBJECT = new Set(
    "await case const default delete export import in instanceof let new of return throw typeof var void yield".split(
        " "
    )
);
const BINARY_OPERATOR = /^(?:[-+*/%&|^<>]=?|[=!]==?|=|=>|\*\*=?|<<=?|>>>?=?|&&=?|\|\|=?|\?\?=?)$/;
// After these in a statement, a function or a class is a value, and its end is not that of the statement.
const BEFORE_VALUE = /^(?:await|new|return|throw|typeof|void|yield|[!~?]|\.\.\.)$/;

const Gap = Object.freeze({ None: 0, Space: 1, Line: 2, ContinuedLine: 3 });

/** Where the tokens of a text are in the laid out one, and the other way around. Lines and columns count from zero. */
class PositionMap {
    // Four numbers for each token: its line and column before, and after.
    #positions;

    constructor(positions) {
        this.#positions = positions;
    }

    toPretty(line, column) {
        return this.#map(0, 2, line, column);
    }

    toOriginal(line, column) {
        return this.#map(2, 0, line, column);
    }

    #map(from, to, line, column) {
        const positions = this.#positions;
        if (positions.length === 0) return { line: 0, column: 0 };
        // Find the last token that does not start after the place.
        let low = 0;
        let high = positions.length / 4;
        while (low < high) {
            const middle = (low + high) >> 1;
            const tokenLine = positions[middle * 4 + from];
            const isBefore = tokenLine < line || (tokenLine === line && positions[middle * 4 + from + 1] <= column);
            if (isBefore) low = middle + 1;
            else high = middle;
        }
        const index = Math.max(0, low - 1) * 4;
        const lineOffset = line - positions[index + from];
        // A token of several lines, as a template, keeps them.
        if (lineOffset > 0) return { line: positions[index + to] + lineOffset, column };
        const columnOffset = Math.max(0, column - positions[index + from + 1]);
        return { line: positions[index + to], column: positions[index + to + 1] + columnOffset };
    }
}

class Printer {
    #source;
    #lexer;
    #output = [];
    #positions = [];
    #sourceLine = 0;
    #sourceLineStart = 0;
    #sourceEnd = 0;
    #line = 0;
    #column = 0;
    #brackets = [{ type: Bracket.Block, indent: 0 }];
    // The last token that is no comment:
    // - `word`: itself, if it is a keyword
    // - `isOperand`: whether a value ends with it, so that an operator can follow
    // - `isUnary`: whether it belongs to the value after it
    // - `closed`: the bracket that it closed
    #previous = { kind: TokenKind.End, text: "", word: "", isOperand: false, isUnary: false, closed: null };
    // What the last token says about the space after it, apart from what the next one says.
    #wanted = Gap.None;
    #isAfterLineComment = false;
    // The line ends in the source since the last token, without and with comments in between.
    #linesBefore = 0;
    #hasLineSincePrevious = false;

    constructor(source) {
        this.#source = source;
        this.#lexer = new JavaScriptLexer(source);
        this.#isJSON = /^\s*[[{]\s*["{}\]]/.test(source);
    }

    #isJSON;

    /** Prints a number of tokens. Gives false after the last one. */
    run(count) {
        for (; count > 0; --count) {
            if (!this.#lexer.next()) return false;
            this.#print(this.#lexer.kind, this.#lexer.start, this.#lexer.text);
        }
        return true;
    }

    get result() {
        return { text: this.#output.join(""), map: new PositionMap(this.#positions) };
    }

    get #bracket() {
        return this.#brackets.at(-1);
    }

    get #indent() {
        const { indent, caseIndent = 0, headCount = 0, isContinued = false } = this.#bracket;
        return indent + caseIndent + headCount + (isContinued ? 1 : 0);
    }

    #print(kind, start, text) {
        this.#linesBefore = this.#countLines(this.#source.slice(this.#sourceEnd, start), this.#sourceEnd);
        if (this.#linesBefore) this.#hasLineSincePrevious = true;
        if (kind === TokenKind.LineComment || kind === TokenKind.BlockComment) {
            const isFirst = this.#output.length === 0;
            this.#write(start, text, this.#linesBefore ? Gap.Line : isFirst ? Gap.None : Gap.Space);
            this.#isAfterLineComment = kind === TokenKind.LineComment;
            return;
        }

        const token = this.#describe(kind, text);
        if (this.#bracket.type === Bracket.Switch && (token.word === "case" || token.word === "default")) {
            this.#endStatement();
            Object.assign(this.#bracket, { caseIndent: 0, isInCase: true });
        }
        const isClosing = kind === TokenKind.Template ? text[0] === "}" : token.isMark && /^[)\]}]$/.test(text);
        if (isClosing && this.#brackets.length > 1) token.closed = this.#brackets.pop();
        this.#write(start, text, this.#isAfterLineComment ? Gap.Line : this.#gapBefore(token));
        this.#isAfterLineComment = false;
        this.#hasLineSincePrevious = false;
        this.#wanted = Gap.None;
        this.#follow(token);
        this.#previous = token;
    }

    #describe(kind, text) {
        const previous = this.#previous;
        const isMark = kind === TokenKind.Punctuation;
        const token = { kind, text, word: "", isMark, isOperand: !isMark, isUnary: false, closed: null };
        if (kind === TokenKind.Word) {
            const isProperty = previous.text === "." || previous.text === "?.";
            const isOf = text === "of" && previous.isOperand && this.#bracket.type === Bracket.Head;
            if (!isProperty && (isOf || isKeyword(text))) {
                token.word = text;
                token.isOperand = !isOf && !comesBeforeValue(text);
                token.isDoWhile = text === "while" && previous.text === "}" && previous.closed?.word === "do";
            }
        } else if (kind === TokenKind.Template) {
            token.isOperand = !text.endsWith("${");
        } else if (text === "+" || text === "-") {
            token.isUnary = !previous.isOperand;
        } else if (text === "++" || text === "--") {
            // Between a value and a sign of its own there is no line end.
            token.isUnary = !previous.isOperand || this.#hasLineSincePrevious;
            token.isOperand = !token.isUnary;
        } else if (text === "*") {
            // The star of a generator method.
            token.isUnary = !previous.isOperand && previous.word !== "function" && previous.word !== "yield";
        } else if (isMark) {
            token.isUnary = ["!", "~", "...", "@"].includes(text);
        }
        return token;
    }

    #gapBefore(token) {
        const { kind, text, word, closed, isMark, isUnary } = token;
        const previous = this.#previous;
        if (previous.kind === TokenKind.End) return Gap.None;
        if (kind === TokenKind.Template && closed) return Gap.None;
        if (isMark) {
            if ([")", "]", ";", ","].includes(text)) return Gap.None;
            if (text === "}") return previous.text === "{" ? Gap.None : Gap.Line;
            // A chain that has lines in the source keeps them.
            if (text === "." || text === "?.") {
                if (this.#hasLineSincePrevious) return Gap.ContinuedLine;
                // Right after the digits it would be a decimal point.
                return text === "." && /^\d[\d_]*$/.test(previous.text) ? Gap.Space : Gap.None;
            }
            if (text === ":") return this.#bracket.conditionalCount > 0 ? Gap.Space : Gap.None;
        }
        if (previous.closed?.type === Bracket.Head && previous.text === ")") {
            if (text === "{") return Gap.Space;
            this.#bracket.headCount = (this.#bracket.headCount ?? 0) + 1;
            return Gap.Line;
        }
        if (this.#wanted !== Gap.None) {
            const closedWord = previous.text === "}" ? previous.closed?.word : null;
            const isSecondPart =
                (closedWord === "do" && word === "while") ||
                (["else", "catch", "finally"].includes(word) && isBlock(previous.closed?.type));
            return isSecondPart ? Gap.Space : this.#wanted;
        }
        // The source may leave its semicolons out, so the end of a line can be that of a statement.
        if (this.#hasLineSincePrevious && this.#mayStartStatement(token)) {
            if (previous.isOperand) this.#endStatement();
            return Gap.Line;
        }
        return this.#hasSpaceBefore(text, kind, isUnary) ? Gap.Space : Gap.None;
    }

    #mayStartStatement({ text, isMark, isUnary }) {
        const { type } = this.#bracket;
        if (!isBlock(type) && type !== Bracket.Object) return false;
        if (!this.#previous.isOperand && this.#previous.kind !== TokenKind.Word) return false;
        // A member of a class can start with a bracket or a star.
        return !isMark || isUnary || ["{", "[", "*"].includes(text);
    }

    #hasSpaceBefore(text, kind, isUnary) {
        const previous = this.#previous;
        // Two signs must not become another operator.
        if (previous.isUnary) return isUnary && /^[+-]/.test(text) && /^[+-]/.test(previous.text);
        if (["(", "[", ".", "?."].includes(previous.text)) return false;
        if (previous.kind === TokenKind.Template && !previous.isOperand) return false;
        if (kind === TokenKind.Template || text === "[") return !previous.isOperand;
        if (text === "(") return !previous.isOperand && !["function", "import"].includes(previous.word);
        if (text === "++" || text === "--") return isUnary;
        if (text === "*") return !["function", "yield"].includes(previous.word);
        return true;
    }

    // Opens and ends what the token opens and ends.
    #follow(token) {
        const { kind, text, isMark, closed } = token;
        const bracket = this.#bracket;
        if (kind === TokenKind.Template) {
            if (!token.isOperand) this.#open(Bracket.Parenthesis);
            return;
        }
        const isOperator = isMark && !token.isUnary && BINARY_OPERATOR.test(text) && this.#previous.word !== "function";
        if (isOperator || BEFORE_VALUE.test(isMark ? text : token.word)) bracket.hasValue = true;
        if (!isMark) return;
        switch (text) {
            case "{":
                this.#open(this.#typeOfBrace());
                this.#wanted = Gap.Line;
                break;
            case "[":
                this.#open(Bracket.Array);
                break;
            case "(":
                this.#open(
                    this.#previous.isDoWhile ? Bracket.DoCondition : (HEADS[this.#previous.word] ?? Bracket.Parenthesis)
                );
                break;
            case "}":
                token.isOperand = !isBlock(closed?.type) || closed.isValue;
                if (token.isOperand) break;
                this.#endStatement();
                this.#wanted = Gap.Line;
                break;
            case "]":
            case ")":
                token.isOperand = closed?.type !== Bracket.Head && closed?.type !== Bracket.DoCondition;
                if (closed?.type === Bracket.DoCondition) this.#wanted = Gap.Line;
                break;
            case ";":
                if (!isBlock(bracket.type) && bracket.type !== Bracket.Object) break;
                this.#endStatement();
                this.#wanted = Gap.Line;
                break;
            case ",":
                if (isBlock(bracket.type)) bracket.isContinued = true;
                if (isBlock(bracket.type) || bracket.type === Bracket.Object) this.#wanted = Gap.Line;
                else if (this.#column > WIDE_LINE) this.#wanted = Gap.ContinuedLine;
                break;
            case "?":
                bracket.conditionalCount = (bracket.conditionalCount ?? 0) + 1;
                break;
            case ":":
                if (bracket.conditionalCount > 0) {
                    --bracket.conditionalCount;
                    token.isConditional = true;
                } else if (bracket.isInCase) {
                    Object.assign(bracket, { isInCase: false, caseIndent: 1, hasValue: false });
                    this.#wanted = Gap.Line;
                }
                break;
        }
    }

    #open(type) {
        const { word, kind } = this.#previous;
        const hasLines = isBlock(type) || type === Bracket.Object;
        this.#brackets.push({
            type,
            word: kind === TokenKind.Word ? word : "",
            indent: this.#indent + (hasLines ? 1 : 0),
            isValue: !isBlock(this.#bracket.type) || Boolean(this.#bracket.hasValue),
        });
    }

    #typeOfBrace() {
        const { kind, text, word, closed, isConditional } = this.#previous;
        if (kind === TokenKind.End) return this.#isJSON ? Bracket.Object : Bracket.Block;
        if (closed?.type === Bracket.SwitchHead) return Bracket.Switch;
        if (closed) return Bracket.Block;
        if (kind === TokenKind.Word) return BEFORE_OBJECT.has(word) ? Bracket.Object : Bracket.Block;
        if (kind !== TokenKind.Punctuation || ["=>", ";", "{"].includes(text)) return Bracket.Block;
        return text === ":" && !isConditional && isBlock(this.#bracket.type) ? Bracket.Block : Bracket.Object;
    }

    #endStatement() {
        Object.assign(this.#bracket, { headCount: 0, isContinued: false, hasValue: false, conditionalCount: 0 });
    }

    #write(start, text, gap) {
        if (gap === Gap.Space) {
            this.#output.push(" ");
            ++this.#column;
        } else if (gap !== Gap.None && this.#output.length) {
            const indent = Math.min(this.#indent + (gap === Gap.ContinuedLine ? 1 : 0), MAXIMUM_INDENT);
            // One empty line stays, except at the start of a block.
            const count = this.#linesBefore > 1 && this.#previous.text !== "{" ? 2 : 1;
            this.#output.push("\n".repeat(count), INDENT.repeat(indent));
            this.#line += count;
            this.#column = indent * INDENT.length;
        }
        this.#positions.push(this.#sourceLine, start - this.#sourceLineStart, this.#line, this.#column);
        this.#output.push(text);
        this.#sourceEnd = start + text.length;
        const lines = this.#countLines(text, start);
        this.#line += lines;
        this.#column = lines ? this.#sourceEnd - this.#sourceLineStart : this.#column + text.length;
    }

    // Keeps track of the lines of the source.
    #countLines(text, offset) {
        let count = 0;
        for (let position = 0; position < text.length; ++position) {
            const code = text.charCodeAt(position);
            if (code !== 10 && code !== 13) continue;
            if (code === 13 && text.charCodeAt(position + 1) === 10) ++position;
            ++count;
            this.#sourceLineStart = offset + position + 1;
        }
        this.#sourceLine += count;
        return count;
    }
}

/** A longer text stays as it is where nobody asked for more. */
export const MAXIMUM_LENGTH_TO_LAY_OUT = 3_000_000;

/**
 * Lays source text out. Gives `{ text, map }`, where the map turns a place in one text into that in the other. It takes
 * pauses, so that a large file does not stop the page.
 */
export async function prettyPrint(source, { signal = null } = {}) {
    const printer = new Printer(source);
    while (printer.run(TOKENS_AT_ONCE)) {
        await new Promise(resolve => setTimeout(resolve, 0));
        signal?.throwIfAborted();
    }
    return printer.result;
}
