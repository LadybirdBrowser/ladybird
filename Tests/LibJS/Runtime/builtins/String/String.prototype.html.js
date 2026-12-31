test("HTML methods escape only double quotes in attribute values", () => {
    for (const prefix of ["", "a".repeat(63), "Ä".repeat(64), "雪".repeat(33), "\ud800"]) {
        const input = prefix + '"<&""\udc00';
        const escaped = prefix + "&quot;<&&quot;&quot;\udc00";
        expect(input.anchor(input)).toBe('<a name="' + escaped + '">' + input + "</a>");
        expect(input.link(prefix)).toBe('<a href="' + prefix + '">' + input + "</a>");
        expect(input.fontcolor(input)).toBe('<font color="' + escaped + '">' + input + "</font>");
        expect(input.fontsize(input)).toBe('<font size="' + escaped + '">' + input + "</font>");
        expect(input.bold()).toBe("<b>" + input + "</b>");
    }
});

test("convert the receiver before the attribute", () => {
    const calls = [];
    const receiver = {
        toString() {
            calls.push("receiver");
            return "text";
        },
    };
    const attribute = {
        toString() {
            calls.push("attribute");
            return 'x"';
        },
    };
    expect(String.prototype.link.call(receiver, attribute)).toBe('<a href="x&quot;">text</a>');
    expect(calls).toEqual(["receiver", "attribute"]);
});
