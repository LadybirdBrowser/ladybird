test("complete descriptors keep their values and functions alive", () => {
    function makeDescriptors() {
        return Object.getOwnPropertyDescriptors({
            data: { answer: 42 },
            get accessor() {
                return this.answer;
            },
            set accessor(value) {
                this.answer = value;
            },
        });
    }

    const { data, accessor } = makeDescriptors();
    runAfterMovingCollection(() => {
        expect(Object.keys(data)).toEqual(["value", "writable", "enumerable", "configurable"]);
        expect(Object.keys(accessor)).toEqual(["get", "set", "enumerable", "configurable"]);
        expect(accessor.get.call(data.value)).toBe(42);
        accessor.set.call(data.value, 123);
        expect(data.value.answer).toBe(123);
    });
});
