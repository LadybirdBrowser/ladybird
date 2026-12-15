function keys() {
    const object = { a: 1, b: 2 };
    const readers = [];
    for (let key in object) readers.push(() => key);
    return readers;
}

keys()[0]();
