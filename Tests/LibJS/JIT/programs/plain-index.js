function read(object, index) {
    return object[index];
}

function run(proto) {
    const object = Object.create(proto);
    object[0] = 3;
    object[2] = 7;
    for (let i = 0; i < 500; ++i) {
        if (read(object, i & 1 ? 1 : 3) !== undefined) throw new Error("expected a missing index");
    }

    Object.setPrototypeOf(object, {
        get 1() {
            return this[2];
        },
    });
    print(read(object, 1));
    Object.setPrototypeOf(object, Object.prototype);
    try {
        Object.prototype[1] = 21;
        print(read(object, 1));
        Object.prototype[3] = 42;
        print(read(object, 3));
    } finally {
        delete Object.prototype[1];
        delete Object.prototype[3];
    }
}
run(null);
run(Object.prototype);
