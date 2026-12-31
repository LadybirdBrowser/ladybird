test("trim", () => {
    expect(String.prototype.trim).toHaveLength(0);

    expect("   hello friends  ".trim()).toBe("hello friends");
    expect("hello friends   ".trim()).toBe("hello friends");
    expect("   hello friends".trim()).toBe("hello friends");

    expect("\thello friends\t".trim()).toBe("hello friends");
    expect("\thello friends".trim()).toBe("hello friends");
    expect("hello friends\t".trim()).toBe("hello friends");

    expect("\rhello friends\r".trim()).toBe("hello friends");
    expect("\rhello friends".trim()).toBe("hello friends");
    expect("hello friends\r".trim()).toBe("hello friends");

    expect("\rhello friends\n".trim()).toBe("hello friends");
    expect("\r\thello friends".trim()).toBe("hello friends");
    expect("hello friends\r\n".trim()).toBe("hello friends");
    expect("  \thello friends\r\n".trim()).toBe("hello friends");
    expect("\n\t\thello friends\r\n".trim()).toBe("hello friends");
    expect("\n\t\thello friends\t\t".trim()).toBe("hello friends");
});

test("trimStart", () => {
    expect(String.prototype.trimStart).toHaveLength(0);

    expect("   hello friends".trimStart()).toBe("hello friends");
    expect("hello friends   ".trimStart()).toBe("hello friends   ");
    expect("    hello friends   ".trimStart()).toBe("hello friends   ");

    expect("\thello friends".trimStart()).toBe("hello friends");
    expect("hello friends\t".trimStart()).toBe("hello friends\t");
    expect("\thello friends\t".trimStart()).toBe("hello friends\t");

    expect("\rhello friends".trimStart()).toBe("hello friends");
    expect("hello friends\r".trimStart()).toBe("hello friends\r");
    expect("\rhello friends\r".trimStart()).toBe("hello friends\r");
});

test("trimEnd", () => {
    expect(String.prototype.trimEnd).toHaveLength(0);

    expect("hello friends   ".trimEnd()).toBe("hello friends");
    expect("   hello friends".trimEnd()).toBe("   hello friends");
    expect("   hello friends   ".trimEnd()).toBe("   hello friends");

    expect("hello friends\t".trimEnd()).toBe("hello friends");
    expect("\thello friends".trimEnd()).toBe("\thello friends");
    expect("\thello friends\t".trimEnd()).toBe("\thello friends");

    expect("hello friends\r".trimEnd()).toBe("hello friends");
    expect("\rhello friends".trimEnd()).toBe("\rhello friends");
    expect("\rhello friends\r".trimEnd()).toBe("\rhello friends");

    expect("hello friends\n".trimEnd()).toBe("hello friends");
    expect("\r\nhello friends".trimEnd()).toBe("\r\nhello friends");
    expect("\rhello friends\r\n".trimEnd()).toBe("\rhello friends");
});

test("multi-byte code point", () => {
    expect("_\u180E".trim()).toBe("_\u180E");
    expect("\u180E".trim()).toBe("\u180E");
    expect("\u180E_".trim()).toBe("\u180E_");

    expect("_😀".trim()).toBe("_😀");
    expect("😀".trim()).toBe("😀");
    expect("😀_".trim()).toBe("😀_");
});

test("trim across repetitions and concatenated strings", () => {
    for (const [left, right] of [
        [" ", "　"],
        ["\u00a0", "é "],
        [" x\n", "　"],
        ["　a ", " b\u00a0"],
        ["😃", "\ud800\u2028"],
    ]) {
        const flatLeft = Array(1024).fill(left).join("");
        const flat = [flatLeft, right.repeat(1024)].join("");
        for (const trim of ["trim", "trimStart", "trimEnd"]) {
            const input = left.repeat(1024) + right.repeat(1024);
            expect(input[trim]()).toBe(flat[trim]());
            expect(left.repeat(1024)[trim]()).toBe(flatLeft[trim]());
        }
    }
});

test("finding the trimmed range does not materialize repetitions", () => {
    const spaces = "\ufeff ".repeat(2048);
    const word = "\t雪\n".repeat(4096);
    expect(spaces.trim()).toBe("");
    expect(word.trim().length).toBe(word.length - 2);
    expect(word.trimLeft().length).toBe(word.length - 1);
    expect(word.trimRight().length).toBe(word.length - 1);
    expect((spaces + word).trim().length).toBe(word.length - 2);
    expect((word + spaces).trim().length).toBe(word.length - 2);
    expect(getStringExternalMemorySize(spaces)).toBe(0);
    expect(getStringExternalMemorySize(word)).toBe(0);
});

test("trim both ends of a nested concatenation", () => {
    const spaces = " ".repeat(128);
    const left = spaces + "hello";
    const right = "world" + spaces;
    expect((left + spaces).trim()).toBe("hello");
    expect((spaces + right).trim()).toBe("world");
    expect((left + right).trim()).toBe("helloworld");
});
