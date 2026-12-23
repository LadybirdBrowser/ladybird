test("basic functionality", () => {
    expect(String.raw).toHaveLength(1);

    let str = String.raw`foo\nbar`;
    expect(str).toHaveLength(8);
    expect(str).toBe("foo\\nbar");

    str = String.raw`foo ${1 + 9}\nbar${"hf!"}`;
    expect(str).toBe("foo 10\\nbarhf!");

    str = String.raw`${10}${20}${30}`;
    expect(str).toBe("102030");

    str = String.raw({ raw: ["foo ", "\\nbar"] }, 10, "hf!");
    expect(str).toBe("foo 10\\nbar");

    str = String.raw({ raw: ["foo ", "\\nbar"] });
    expect(str).toBe("foo \\nbar");

    str = String.raw({ raw: [] }, 10, "hf!");
    expect(str).toBe("");

    str = String.raw({ raw: 1 });
    expect(str).toBe("");
});

test("passing object with no 'raw' property", () => {
    expect(() => {
        String.raw({});
    }).toThrowWithMessage(TypeError, "ToObject on null or undefined");
});

test("overflow stops after converting the offending literal or substitution", () => {
    let string = "";
    for (let i = 0; i < 29; ++i) string = string + string + "xx";
    expect(string.length).toBe(2 ** 30 - 2);

    const log = [];
    const template = {
        raw: {
            length: 2 ** 40,
            get 0() {
                log.push("get 0");
                return "a";
            },
            get 1() {
                log.push("get 1");
                return string;
            },
            get 2() {
                throw new TypeError();
            },
        },
    };
    const substitution = {
        toString() {
            log.push("substitution");
            return string;
        },
    };
    expect(() => String.raw(template, substitution)).toThrowWithMessage(RangeError, "string size must not overflow");
    expect(log).toEqual(["get 0", "substitution"]);

    log.length = 0;
    expect(() => String.raw(template, "", substitution)).toThrowWithMessage(
        RangeError,
        "string size must not overflow"
    );
    expect(log).toEqual(["get 0", "get 1"]);
});

test("missing literals contribute undefined in order", () => {
    expect(String.raw({ raw: { length: 4, 2: "x" } }, "y")).toBe("undefinedyundefinedxundefined");
});
