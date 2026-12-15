// OPTIONS: inline-depth=0

// The callback can change the let binding and the object's properties.
// The const binding always holds the same object within a given call.
function makeReader(object) {
    const fixed = object;
    let changing = 1;
    function change(target, value) {
        target.value = value;
        changing = value + 1;
    }
    return [
        function read(callback) {
            callback(fixed, changing);
            return fixed.value + changing;
        },
        change,
    ];
}

const [read, change] = makeReader({});
const [otherRead, otherChange] = makeReader({});
jit.prepare(read);
for (let i = 0; i < 10; ++i) {
    read(change);
    otherRead(otherChange);
}
jit.compile(read);
if (read(change) !== 23 || otherRead(otherChange) !== 23) throw new Error("stale binding");

// CHECK-FUNCTION: read
// CHECK-PASS: graph building
// CHECK-COUNT-2: LoadImmutableEnvironmentBinding
// CHECK-PASS: global value numbering
// CHECK-COUNT-1: LoadImmutableEnvironmentBinding
// CHECK-COUNT-2: LoadEnvironmentBinding
