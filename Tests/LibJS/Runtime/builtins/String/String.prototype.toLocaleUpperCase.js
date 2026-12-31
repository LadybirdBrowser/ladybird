test("basic functionality", () => {
    expect(String.prototype.toLocaleUpperCase).toHaveLength(0);

    expect("ω".toLocaleUpperCase()).toBe("Ω");
    expect("Ω".toLocaleUpperCase()).toBe("Ω");
    expect("😀".toLocaleUpperCase()).toBe("😀");

    expect("foo".toLocaleUpperCase()).toBe("FOO");
    expect("Foo".toLocaleUpperCase()).toBe("FOO");
    expect("FOO".toLocaleUpperCase()).toBe("FOO");

    expect(("b" + "a" + +"n" + "a").toLocaleUpperCase()).toBe("BANANA");
});

test("special case folding", () => {
    expect("\u00DF".toLocaleUpperCase()).toBe("\u0053\u0053");
    expect("\u0130".toLocaleUpperCase()).toBe("\u0130");
    expect("\uFB00".toLocaleUpperCase()).toBe("\u0046\u0046");
    expect("\uFB01".toLocaleUpperCase()).toBe("\u0046\u0049");
    expect("\uFB02".toLocaleUpperCase()).toBe("\u0046\u004C");
    expect("\uFB03".toLocaleUpperCase()).toBe("\u0046\u0046\u0049");
    expect("\uFB04".toLocaleUpperCase()).toBe("\u0046\u0046\u004C");
    expect("\uFB05".toLocaleUpperCase()).toBe("\u0053\u0054");
    expect("\uFB06".toLocaleUpperCase()).toBe("\u0053\u0054");
    expect("\u0390".toLocaleUpperCase()).toBe("\u0399\u0308\u0301");
    expect("\u03B0".toLocaleUpperCase()).toBe("\u03A5\u0308\u0301");
    expect("\u1FB7".toLocaleUpperCase()).toBe("\u0391\u0342\u0399");
    expect("\u1FC7".toLocaleUpperCase()).toBe("\u0397\u0342\u0399");
    expect("\u1FF7".toLocaleUpperCase()).toBe("\u03A9\u0342\u0399");

    expect("i\u0307".toLocaleUpperCase("und")).toBe("I\u0307");

    expect("i".toLocaleUpperCase()).toBe("I");
    expect("i".toLocaleUpperCase("lt")).toBe("I");

    expect("i\u0307".toLocaleUpperCase()).toBe("I\u0307");
    expect("i\u0307".toLocaleUpperCase("lt")).toBe("I");

    expect("j".toLocaleUpperCase()).toBe("J");
    expect("j".toLocaleUpperCase("lt")).toBe("J");

    expect("j\u0307".toLocaleUpperCase()).toBe("J\u0307");
    expect("j\u0307".toLocaleUpperCase("lt")).toBe("J");

    expect("j\u0307".toLocaleUpperCase(["en", "lt"])).toBe("J\u0307");
    expect("j\u0307".toLocaleUpperCase(["lt", "en"])).toBe("J");
});

test("locale-specific mappings include language aliases and regional variants", () => {
    expect("և".toLocaleUpperCase("hy-AM")).toBe("ԵՎ");
    expect("և".toLocaleUpperCase("en")).toBe("ԵՒ");
    expect("Αθήνα".toLocaleUpperCase("el-GR")).toBe("ΑΘΗΝΑ");
    expect("i".toLocaleUpperCase("aze")).toBe("İ");
    expect("i".toLocaleUpperCase("TR-latn-tr")).toBe("İ");
    expect("i\u0307".toLocaleUpperCase("lt-LT")).toBe("I");
});

test("validate all requested locales even if the first uses default casing", () => {
    const locales = ["en", "not_a_locale"];
    expect(() => "".toLocaleUpperCase(locales)).toThrow(RangeError);
    expect(() => "a".toLocaleUpperCase(locales)).toThrow(RangeError);
    expect(() => "A".toLocaleLowerCase(locales)).toThrow(RangeError);

    const events = [];
    const receiver = {
        toString() {
            events.push("string");
            return "AΣ";
        },
    };
    const second = {
        toString() {
            events.push("locale");
            return "tr";
        },
    };
    expect(String.prototype.toLocaleLowerCase.call(receiver, ["en", second])).toBe("aς");
    expect(events).toEqual(["string", "locale"]);
});

test("ASCII with and without a Turkic I", () => {
    const prefix = "A".repeat(129);
    for (const locale of ["tr", "tr-TR", "az", "az-Latn"]) {
        expect(prefix.toLocaleLowerCase(locale)).toBe(prefix.toLowerCase());
        expect((prefix + "I").toLocaleLowerCase(locale)).toBe(prefix.toLowerCase() + "ı");
        expect((prefix + "i").toLocaleUpperCase(locale)).toBe(prefix + "İ");
    }

    expect("i".toLocaleUpperCase("en-US")).toBe("I");
    expect("i".toLocaleUpperCase("EN-us")).toBe("I");
    expect(() => "i".toLocaleUpperCase("en_US")).toThrow(RangeError);
    expect(() => "i".toLocaleUpperCase("1a")).toThrow(RangeError);
    expect(() => "i".toLocaleUpperCase("en-99")).toThrow(RangeError);
});

test("Turkic ASCII casing at different positions and lengths", () => {
    for (const locale of ["tr-TR", "az-Latn", "TR"]) {
        for (const length of [0, 1, 2, 7, 8, 15, 16, 17, 31, 32, 63, 64, 128]) {
            const prefix = "-".repeat(length);
            expect((prefix + "aizI i").toLocaleUpperCase(locale)).toBe(prefix + "AİZI İ");
        }
    }
});

test("locale-specific casing with mixed scripts", () => {
    for (const prefix of ["", "é".repeat(31), "雪".repeat(127), "a".repeat(128)]) {
        const lower = prefix.toLowerCase();
        const upper = prefix.toUpperCase();
        expect((prefix + "İ").toLocaleLowerCase("az")).toBe(lower + "i");
        expect((prefix + "I\u0323\u0307").toLocaleLowerCase("tr")).toBe(lower + "i\u0323");
        expect((prefix + "ÍĮ\u0300").toLocaleLowerCase("lt")).toBe(lower + "i\u0307\u0301į\u0307\u0300");
        expect((prefix + "j\u0307").toLocaleUpperCase("lt")).toBe(upper + "J");
        expect((prefix + "և").toLocaleUpperCase("hy-AM")).toBe(upper + "ԵՎ");
        expect((prefix + "Αθήνα").toLocaleUpperCase("el")).toBe(upper + "ΑΘΗΝΑ");
        expect((prefix + "ΟΣ").toLocaleLowerCase("el")).toBe(lower + "ος");
        for (const tag of ["az", "tr", "hy", "lt", "el"]) {
            expect((prefix + "ÑÅËß").toLocaleUpperCase(tag)).toBe(upper + "ÑÅËSS");
            expect((prefix + "ÑÅËß").toLocaleLowerCase(tag)).toBe(lower + "ñåëß");
        }
    }
});
