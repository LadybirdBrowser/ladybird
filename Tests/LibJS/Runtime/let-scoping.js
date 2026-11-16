test("let scoping", () => {
    let i = 1;
    {
        let i = 3;
        expect(i).toBe(3);
    }
    expect(i).toBe(1);

    {
        const i = 2;
        expect(i).toBe(2);
    }
    expect(i).toBe(1);
});

test("a read in the dead zone names the binding", () => {
    expect(() => {
        value;
        let value;
    }).toThrowWithMessage(ReferenceError, "Binding value is not initialized");

    function f(a = b, b) {}
    expect(() => f()).toThrowWithMessage(ReferenceError, "Binding b is not initialized");
});
