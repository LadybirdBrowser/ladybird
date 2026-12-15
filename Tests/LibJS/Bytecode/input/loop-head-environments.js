function loops(start, source) {
    const readers = [];
    for (let i = start, n = source.items.length; i < n; ++i) readers.push(() => i);
    for (const item of this.items) readers.push(() => item);
    return readers;
}

const source = { items: [1] };
loops.call(source, 0, source);
