describe("Intl objects count the memory of their ICU objects", () => {
    test("Collator", () => {
        expect(getExternalMemorySize(new Intl.Collator())).toBeGreaterThan(0);
    });

    test("DateTimeFormat", () => {
        const dateTimeFormat = new Intl.DateTimeFormat();
        const size = getExternalMemorySize(dateTimeFormat);
        expect(size).toBeGreaterThan(0);

        dateTimeFormat.format(new Temporal.PlainDate(2020, 1, 1));
        const sizeWithPlainDateFormatter = getExternalMemorySize(dateTimeFormat);
        expect(sizeWithPlainDateFormatter).toBeGreaterThan(size);

        dateTimeFormat.formatRange(0, 1);
        expect(getExternalMemorySize(dateTimeFormat)).toBeGreaterThan(sizeWithPlainDateFormatter);
    });

    test("NumberFormat", () => {
        const numberFormat = new Intl.NumberFormat();
        const size = getExternalMemorySize(numberFormat);
        expect(size).toBeGreaterThan(0);

        numberFormat.formatRange(1, 2);
        expect(getExternalMemorySize(numberFormat)).toBeGreaterThan(size);
    });

    test("PluralRules", () => {
        const pluralRules = new Intl.PluralRules();
        const size = getExternalMemorySize(pluralRules);
        expect(size).toBeGreaterThan(0);

        pluralRules.selectRange(1, 2);
        expect(getExternalMemorySize(pluralRules)).toBeGreaterThan(size);
    });

    test("RelativeTimeFormat", () => {
        expect(getExternalMemorySize(new Intl.RelativeTimeFormat())).toBeGreaterThan(0);
    });

    test("Segmenter, Segments and segment iterators", () => {
        const segments = new Intl.Segmenter().segment("text");
        expect(getExternalMemorySize(new Intl.Segmenter())).toBeGreaterThan(0);
        expect(getExternalMemorySize(segments)).toBeGreaterThan(0);
        expect(getExternalMemorySize(segments[Symbol.iterator]())).toBeGreaterThan(0);
    });
});
