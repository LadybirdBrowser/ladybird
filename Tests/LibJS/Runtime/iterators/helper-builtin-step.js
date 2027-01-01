test("a chain uses the helper next method captured by each iterator record", () => {
    const inner = [1, 2, 3].values().map(x => x * 2);
    const outer = inner.filter(x => x > 2);
    inner.next = () => ({ value: 42, done: true });
    expect(outer.toArray()).toEqual([4, 6]);
    expect(inner.next()).toEqual({ value: 42, done: true });
});

test("a borrowed helper next checks its receiver and uses the method's realm", () => {
    const other = createRealm();
    const helper = new other.Array(1, 2).values().take(1);
    const wrongReceiver = [3, 4].values();
    wrongReceiver.next = helper.next;
    expect(() => wrongReceiver.toArray()).toThrow(other.TypeError);
    expect(Iterator.prototype.toArray.call(helper)).toEqual([1]);
});

test("an iterator helper cannot resume itself while a consumer is stepping it", () => {
    const helper = [1, 2].values().map(() => helper.toArray());
    expect(() => helper.toArray()).toThrow(TypeError);
    expect(helper.next()).toEqual({ done: true, value: undefined });
});

test("a throwing helper marks the record done before the consumer handles the exception", () => {
    const error = new Error();
    const helper = [1].values().map(() => {
        throw error;
    });
    let closed = false;
    helper.return = () => {
        closed = true;
        return {};
    };

    let rejection;
    Promise.all(helper).catch(e => {
        rejection = e;
    });
    runQueuedPromiseJobs();
    expect(rejection).toBe(error);
    expect(closed).toBeFalse();
    expect(helper.next().done).toBeTrue();
});

test("a suspended helper stays executing through IteratorClose and completes if closing throws", () => {
    const error = new Error();
    const source = [1, 2].values();
    const helper = source.map(x => x);
    source.return = () => {
        expect(() => helper.next()).toThrow(TypeError);
        expect(() => helper.return()).toThrow(TypeError);
        throw error;
    };

    expect(helper.next().value).toBe(1);
    expect(() => helper.return()).toThrow(error);
    expect(helper.next()).toEqual({ value: undefined, done: true });
    expect(helper.return()).toEqual({ value: undefined, done: true });
});
