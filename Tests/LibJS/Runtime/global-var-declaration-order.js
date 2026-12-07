test("classic scripts create global var properties in first declaration order", () => {
    globalThis.existingOrdinal = 0;
    evaluateSource("var zOrdinal, existingOrdinal, aOrdinal, zOrdinal, mOrdinal;");
    const names = Object.keys(globalThis).filter(key => key.endsWith("Ordinal"));
    expect(names).toEqual(["existingOrdinal", "zOrdinal", "aOrdinal", "mOrdinal"]);
});
