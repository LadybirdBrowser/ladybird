test("basic functionality", () => {
    expect(/foo/.flags).toBe("");
    expect(/foo/d.flags).toBe("d");
    expect(/foo/g.flags).toBe("g");
    expect(/foo/i.flags).toBe("i");
    expect(/foo/m.flags).toBe("m");
    expect(/foo/s.flags).toBe("s");
    expect(/foo/v.flags).toBe("v");
    expect(/foo/u.flags).toBe("u");
    expect(/foo/y.flags).toBe("y");
    // prettier-ignore
    expect(/foo/dsgimyu.flags).toBe("dgimsuy");
    // prettier-ignore
    expect(/foo/dgimsvy.flags).toBe("dgimsvy");

    const proxy = new Proxy(
        {},
        {
            get() {
                return true;
            },
        }
    );

    expect(Object.getOwnPropertyDescriptor(RegExp.prototype, "flags").get.call(proxy)).toBe("dgimsuvy");
});

test("literals and their copies have the flags of the literal", () => {
    // prettier-ignore
    const literals = [/a/, /a/d, /a/g, /a/i, /a/m, /a/s, /a/u, /a/v, /a/y, /a/ysmigdu, /a/vgy];
    const flags = ["", "d", "g", "i", "m", "s", "u", "v", "y", "dgimsuy", "gvy"];
    for (let i = 0; i < literals.length; ++i) {
        expect(literals[i].flags).toBe(flags[i]);
        expect(new RegExp(literals[i]).flags).toBe(flags[i]);
        expect(new RegExp(literals[i], "g").flags).toBe("g");
        expect(/b/.compile(literals[i]).flags).toBe(flags[i]);
    }
});
