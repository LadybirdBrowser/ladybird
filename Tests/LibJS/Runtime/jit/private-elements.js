// JIT code reads and writes the private elements its property lookup caches saw without looking their names up.

function compiled(f, run) {
    jit.prepare(f);
    for (let i = 0; i < 10; ++i) run();
    expect(jit.compile(f)).toBe(jit.enabled);
}

// Makes a function that evaluates a class body. Each has code of its own, as compiled code only looks at private
// elements itself if its caches saw one evaluation.
function pointMaker() {
    return new Function(`
        return class Point {
            #x;
            #y = 2;
            constructor(x) {
                this.#x = x;
            }
            #scale(value) {
                return value * 10;
            }
            get #sum() {
                return this.#x + this.#y;
            }
            static read(point) {
                return point.#x;
            }
            static makeReader() {
                return point => point.#x;
            }
            static write(point, value) {
                point.#x = value;
                return point.#x + point.#y;
            }
            static scaled(point) {
                return point.#scale(point.#x);
            }
            static sum(point) {
                return point.#sum;
            }
            static writeMethod(point, value) {
                if (value) point.#scale = value;
                return point.#x;
            }
            static readTwice(point) {
                return Point.read(point) + Point.read(point);
            }
        };
    `);
}

const missing = "Private field '#x' does not exist on object";

test("compiled reads and writes", () => {
    const makePoint = pointMaker();
    const Point = makePoint();
    const point = new Point(1);
    compiled(Point.read, () => Point.read(point));
    compiled(Point.write, () => Point.write(point, 1));
    for (let i = 0; i < 5; ++i) {
        expect(Point.write(point, i)).toBe(i + 2);
        expect(Point.read(point)).toBe(i);
    }
    expect(Point.write(point, "string")).toBe("string2");
    expect(Point.read(new Point("other"))).toBe("other");
});

test("compiled accesses of objects without the element still throw", () => {
    const makePoint = pointMaker();
    const Point = makePoint();
    const point = new Point(1);
    compiled(Point.read, () => Point.read(point));
    compiled(Point.write, () => Point.write(point, 1));
    for (const other of [{}, [], 1, "string", Object.create(point)]) {
        expect(() => Point.read(other)).toThrowWithMessage(TypeError, missing);
        expect(() => Point.write(other, 1)).toThrowWithMessage(TypeError, missing);
    }
    expect(() => Point.read(undefined)).toThrow(TypeError);
    expect(Point.read(point)).toBe(1);
});

test("compiled accesses keep evaluations of one class body apart", () => {
    const makePoint = pointMaker();
    const First = makePoint();
    const Second = makePoint();
    const first = new First("first");
    const second = new Second("second");
    compiled(First.read, () => First.read(first));
    compiled(Second.write, () => Second.write(second, "second"));
    for (let i = 0; i < 5; ++i) {
        expect(First.read(first)).toBe("first");
        expect(Second.read(second)).toBe("second");
        expect(() => First.read(second)).toThrowWithMessage(TypeError, missing);
        expect(() => Second.read(first)).toThrowWithMessage(TypeError, missing);
        expect(() => First.write(second, "wrong")).toThrowWithMessage(TypeError, missing);
        expect(() => Second.write(first, "wrong")).toThrowWithMessage(TypeError, missing);
    }
});

test("compiled accesses of an object from another evaluation of the class body", () => {
    const makePoint = pointMaker();
    const First = makePoint();
    const Second = makePoint();
    const point = new First("first");
    compiled(First.read, () => First.read(point));
    expect(() => Second.read(point)).toThrowWithMessage(TypeError, missing);
    compiled(First.write, () => First.write(point, "first"));
    expect(() => Second.write(point, "wrong")).toThrowWithMessage(TypeError, missing);
    expect(First.read(point)).toBe("first");
});

test("compiled accesses inlined into their callers", () => {
    const makePoint = pointMaker();
    const First = makePoint();
    const Second = makePoint();
    const first = new First(3);
    const second = new Second(4);
    compiled(First.readTwice, () => First.readTwice(first));
    expect(First.readTwice(first)).toBe(6);
    expect(() => First.readTwice(second)).toThrowWithMessage(TypeError, missing);

    const readers = [First.read, Second.read];
    const readWith = (read, point) => read(point);
    compiled(readWith, () => [readWith(First.read, first), readWith(Second.read, second)]);
    for (let i = 0; i < 5; ++i) {
        expect(readWith(readers[0], first)).toBe(3);
        expect(readWith(readers[1], second)).toBe(4);
        expect(() => readWith(readers[0], second)).toThrowWithMessage(TypeError, missing);
        expect(() => readWith(readers[1], first)).toThrowWithMessage(TypeError, missing);
    }
});

test("compiled accesses of closures inlined into their callers", () => {
    const makePoint = pointMaker();
    const First = makePoint();
    const Second = makePoint();
    const first = new First(3);
    const second = new Second(4);
    const readers = [First.makeReader(), First.makeReader()];
    const readWith = (read, point) => read(point);
    compiled(readWith, () => readers.forEach(read => readWith(read, first)));
    compiled(readers[0], () => readers[0](first));
    // The reader may run in code of its own or inlined into any caller, and its exit sites cover both.
    const keyExits = () => jit.exitSites(readers[0]).filter(site => site.startsWith("UnexpectedValue")).length;
    for (const read of readers) expect(readWith(read, first)).toBe(3);
    if (!jit.forcesExits) expect(keyExits()).toBe(0);

    const otherReader = Second.makeReader();
    expect(() => readWith(otherReader, first)).toThrowWithMessage(TypeError, missing);
    if (jit.enabled && !jit.forcesExits) expect(keyExits()).toBe(1);
    expect(readWith(otherReader, second)).toBe(4);
    expect(() => readWith(readers[0], second)).toThrowWithMessage(TypeError, missing);
    expect(readWith(readers[0], first)).toBe(3);
});

test("compiled accesses of private methods and accessors", () => {
    const makePoint = pointMaker();
    const Point = makePoint();
    const point = new Point(4);
    compiled(Point.scaled, () => Point.scaled(point));
    compiled(Point.sum, () => Point.sum(point));
    compiled(Point.writeMethod, () => Point.writeMethod(point));
    for (let i = 0; i < 5; ++i) {
        Point.write(point, i);
        expect(Point.scaled(point)).toBe(i * 10);
        expect(Point.sum(point)).toBe(i + 2);
        expect(Point.writeMethod(point)).toBe(i);
        expect(() => Point.writeMethod(point, 1)).toThrow(TypeError);
        expect(Point.scaled(point)).toBe(i * 10);
    }
});

test("compiled accesses of objects with several shapes", () => {
    const makePoint = pointMaker();
    const Point = makePoint();
    const points = [0, 1, 2].map(index => {
        const point = new Point(index);
        for (let i = 0; i < index; ++i) point["property" + i] = i;
        return point;
    });
    compiled(Point.read, () => points.forEach(Point.read));
    for (let i = 0; i < 5; ++i) {
        expect(points.map(Point.read)).toEqual([0, 1, 2]);
        const other = new Point(i);
        other["other" + i] = i;
        expect(Point.read(other)).toBe(i);
    }
});

test("compiled accesses after collections", () => {
    const makePoint = pointMaker();
    let Point = makePoint();
    let point = new Point(5);
    const read = Point.read;
    compiled(read, () => read(point));
    gc();
    expect(read(point)).toBe(5);

    Point = null;
    point = null;
    gc();
    for (let i = 0; i < 20; ++i) {
        const Other = makePoint();
        const other = new Other(i);
        expect(() => read(other)).toThrowWithMessage(TypeError, missing);
        expect(Other.read(other)).toBe(i);
    }
});
