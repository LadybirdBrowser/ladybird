test("iterator methods validate callbacks before getting next", () => {
    for (const method of ["every", "filter", "find", "flatMap", "forEach", "map", "reduce", "some"]) {
        const log = [];
        const source = {
            get next() {
                log.push("next");
                throw new Error();
            },
            return() {
                log.push("return");
                throw new Error();
            },
        };
        expect(() => Iterator.prototype[method].call(source, null)).toThrow(TypeError);
        expect(log).toEqual(["return"]);
        log.length = 0;
        expect(() => Iterator.prototype[method].call(source, () => {})).toThrow(Error);
        expect(log).toEqual(["next"]);
    }
});

test("Iterator.from and suspended helpers keep the captured receiver and next alive", () => {
    function makeIterator() {
        const source = {
            index: 0,
            get next() {
                return function () {
                    return { value: this.index++, done: false };
                };
            },
        };
        return Iterator.from(source)
            .map(x => x + 1)
            .take(3);
    }

    const iterator = makeIterator();
    expect(iterator.next().value).toBe(1);
    gc();
    expect(iterator.toArray()).toEqual([2, 3]);
});
