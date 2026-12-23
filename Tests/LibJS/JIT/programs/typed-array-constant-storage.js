// Compiled code depends on the data of the typed arrays it knows staying where it is. Where their buffer goes away
// while the code runs, in a callee of its loop, the rest of the loop must read no elements.

const buffer = new ArrayBuffer(4096);
const integers = new Int32Array(buffer);
const words = new Uint16Array(buffer);
const bytes = new Uint8Array(buffer);
for (let i = 0; i < 1024; ++i) integers[i] = i + 1;

let action = null;
function callee(i, at) {
    if (i === at) action();
    return i;
}
function hot(count, at) {
    let sum = 0;
    for (let i = 0; i < count; ++i) {
        callee(i, at);
        const value = integers[i & 1023];
        sum += value === undefined ? 1000000 : value;
        words[2000] = i;
    }
    return sum;
}
for (let i = 0; i < 500; ++i) hot(100, -1);
console.log("before", hot(100, -1), bytes[4000] + 256 * bytes[4001]);

let moved;
action = function () {
    moved = buffer.transfer();
};
console.log("during", hot(100, 50));
console.log("after", hot(10, -1), integers.length + words.length + bytes.length);
console.log("moved", new Int32Array(moved)[0], new Uint16Array(moved)[2000]);

// Views of resizable buffers have no constant storage.
const resizable = new ArrayBuffer(64, { maxByteLength: 128 });
const elements = new Int32Array(resizable);
elements[3] = 7;
function read(i) {
    return elements[i];
}
for (let i = 0; i < 2000; ++i) read(3);
console.log("resizable", read(3));
resizable.resize(8);
console.log("shrunk", read(3), read(1));
resizable.resize(128);
console.log("grown", read(3), read(31));
