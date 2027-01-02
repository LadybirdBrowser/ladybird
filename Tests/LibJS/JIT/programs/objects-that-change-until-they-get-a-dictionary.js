// Code that is compiled while an object, its prototype or its getter keep their slots runs again once so many changes of
// attributes and deletions gave them a dictionary shape, and then once more after a deletion moved the slots.

function read(object) {
    return object.value;
}
function call(object) {
    return object.method();
}
function write(object, value) {
    object.value = value;
    return object.value;
}
function keys(object) {
    let result = "";
    for (const key in object) result += key + " ";
    return result;
}

function changeUntilDictionary(object) {
    for (let i = 0; i < 300; ++i) Object.defineProperty(object, "first", { enumerable: i % 2 === 1 });
}
function replaceUntilDictionary(object) {
    for (let i = 0; i < 300; ++i) {
        object["p" + (i % 10)] = i;
        delete object["p" + ((i + 5) % 10)];
    }
}

function makeObject() {
    return { first: 0, value: 42, method: () => 17, last: 1 };
}
function makeGetter() {
    return {
        first: 0,
        get value() {
            return this.last;
        },
        set value(value) {
            this.last = value;
        },
        method: () => 18,
        last: 2,
    };
}

for (const change of [changeUntilDictionary, replaceUntilDictionary]) {
    for (const make of [makeObject, makeGetter]) {
        for (const onPrototype of [false, true]) {
            const holder = make();
            const object = onPrototype ? Object.create(Object.create(holder)) : holder;
            const log = () => {
                write(holder, read(object) + 1);
                console.log(read(object), call(object), keys(object));
            };

            for (let i = 0; i < 20000; ++i) {
                write(holder, i);
                read(object);
                call(object);
                keys(object);
            }
            log();
            change(holder);
            log();
            delete holder.first;
            log();
            holder.added = 3;
            delete holder.value;
            gc();
            log();
            holder.value = 4;
            log();
        }
    }
}
