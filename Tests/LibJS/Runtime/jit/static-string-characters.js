// Names that are known when the engine is built, such as "constructor", are static strings: their characters are in a
// table of their own. These tests read them by index, both in the interpreter and in JIT code.

const names = ["constructor", "hasOwnProperty", "blockquote", "propertyIsEnumerable"];

const readerSource = `return (string, index) => [
    string[index],
    string.charAt(index),
    string.charCodeAt(index),
    string.codePointAt(index),
    string.at(index),
];`;

// A reader that runs in the interpreter, and one that JIT code runs (if the JIT is on).
function makeReaders() {
    const interpreted = new Function(readerSource)();
    jit.neverCompile(interpreted);
    const compiled = new Function(readerSource)();
    jit.prepare(compiled);
    for (let i = 0; i < 10; ++i) compiled(names[i % names.length], i % 8);
    expect(jit.compile(compiled)).toBe(jit.enabled);
    return [interpreted, compiled];
}

function expectedRead(string, index) {
    // NB: Spreading iterates the string, and the characters it gives are short strings.
    const characters = [...string];
    const character = characters[index];
    if (character === undefined) {
        const last = characters[characters.length + index];
        return [undefined, "", NaN, undefined, index < 0 ? last : undefined];
    }
    const code = character.charCodeAt(0);
    return [character, character, code, code, character];
}

describe("characters of static strings", () => {
    test("string literals", () => {
        for (const read of makeReaders()) {
            for (const name of names) {
                for (let index = -2; index <= name.length + 1; ++index)
                    expect(read(name, index)).toEqual(expectedRead(name, index));
                expect(read(name, 1000)).toEqual(expectedRead(name, 1000));
            }
        }
    });

    test("property keys", () => {
        const object = { constructor: 1, hasOwnProperty: 2, blockquote: 3, propertyIsEnumerable: 4 };
        for (const read of makeReaders()) {
            const keys = [];
            for (const key in object) keys.push(key);
            for (const keyList of [keys, Object.keys(object)]) {
                expect(keyList).toEqual(names);
                for (const key of keyList) {
                    for (let index = -1; index <= key.length; ++index)
                        expect(read(key, index)).toEqual(expectedRead(key, index));
                }
            }
        }
    });

    test("in a hot loop", () => {
        const loop = new Function(`return object => {
            let result = "";
            for (const key in object) {
                for (let i = 0; i < key.length; ++i) result += key[i] + key.charCodeAt(i) + ",";
            }
            return result;
        }`)();
        const object = { constructor: 1, blockquote: 2 };
        const expected = [..."constructorblockquote"]
            .map(character => character + character.charCodeAt(0) + ",")
            .join("");
        jit.prepare(loop);
        for (let i = 0; i < 10; ++i) expect(loop(object)).toBe(expected);
        expect(jit.compile(loop)).toBe(jit.enabled);
        for (let i = 0; i < 10; ++i) expect(loop(object)).toBe(expected);
    });
});
