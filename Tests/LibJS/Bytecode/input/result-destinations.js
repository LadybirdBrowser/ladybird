function literals() {
    const object = {};
    const C = class {};
    return [object, C];
}

function callThroughFinally(f) {
    try {
        return f();
    } finally {}
}

callThroughFinally(literals);

const object = {
    read(key) {
        const named = super.foo;
        const computed = super[key];
        return [named, computed];
    },
};
object.read("foo");
