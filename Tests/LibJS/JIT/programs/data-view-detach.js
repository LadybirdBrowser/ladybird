// Buffers that a call detaches or resizes between two accesses of a DataView in compiled code: the access after the
// call must see what the builtin sees, a TypeError for a detached buffer and the new length of a resized one, and so
// must every other view of the buffer.

function attempt(f) {
    try {
        return String(f());
    } catch (e) {
        return e.constructor.name;
    }
}

// The loop calls `between` between the two reads and the two writes of each iteration.
function readAndWrite(view, n, between) {
    let sum = 0;
    for (let i = 0; i < n; ++i) {
        sum += view.getInt32(4, true);
        view.setInt16(2, i);
        between(i);
        sum += view.getUint16(2) + view.getFloat64(8);
        view.setFloat32(12, i / 2, true);
    }
    return sum;
}

const nothing = () => {};
for (let i = 0; i < 30; ++i) readAndWrite(new DataView(new ArrayBuffer(32)), 50, nothing);

for (const [name, detach] of [
    ["transfer", buffer => buffer.transfer()],
    ["transfer to fixed length", buffer => buffer.transferToFixedLength(64)],
]) {
    for (const at of [0, 1, 37]) {
        const buffer = new ArrayBuffer(32);
        const view = new DataView(buffer);
        const bytes = new Uint8Array(buffer);
        const result = attempt(() =>
            readAndWrite(view, 50, i => {
                if (i === at) detach(buffer);
            })
        );
        print(name, at, result, buffer.detached, view.byteLength, bytes.length);
    }
}

// A resizable buffer that a call shrinks, grows and shrinks below the accesses.
for (const sizes of [
    [12, 32],
    [8, 2, 32],
    [64, 16],
]) {
    const buffer = new ArrayBuffer(32, { maxByteLength: 64 });
    const tracking = new DataView(buffer);
    const fixed = new DataView(buffer, 0, 16);
    for (const view of [tracking, fixed]) {
        let step = 0;
        const result = attempt(() =>
            readAndWrite(view, 40, i => {
                if (i % 7 === 6 && step < sizes.length) buffer.resize(sizes[step++]);
            })
        );
        print("resize", sizes.join("/"), view === tracking ? "tracking" : "fixed", result, buffer.byteLength);
        buffer.resize(32);
    }
}

// Many views of one buffer, and a typed array, each read and written in compiled code, then the buffer is detached.
function access(view, index) {
    view.setUint8(index, index + 1);
    return view.getUint8(index) + view.getInt16(0);
}
function accessArray(array, index) {
    array[index] = index + 1;
    return array[index];
}
const shared = new ArrayBuffer(64);
const many = [];
for (let offset = 0; offset < 48; offset += 3) many.push(new DataView(shared, offset, 16));
const array = new Uint8Array(shared, 8, 16);
let before = 0;
for (let i = 0; i < 200; ++i) {
    for (const view of many) before += access(view, i & 15);
    before += accessArray(array, i & 15);
}
shared.transfer();
print(
    "many",
    before,
    many.map(view => attempt(() => access(view, 3))).join(" "),
    attempt(() => accessArray(array, 3)),
    array.length
);
