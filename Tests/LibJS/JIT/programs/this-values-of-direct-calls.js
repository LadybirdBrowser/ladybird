// The `this` value of a sloppy function that is called directly: objects as they are, the global object for null and
// undefined, and an object made for every other value.

// NB: A recursive function is called, not inlined.
function describe(depth) {
    if (depth > 0) return this.describe === undefined ? "no method" : this.describe(depth - 1);
    return `${this === globalThis ? "global" : typeof this} ${Object.prototype.toString.call(this)}`;
}
Object.prototype.describe = describe;

const callWith = receiver => receiver.describe(2);
const callPlain = () => describe(2);
const callAny = (receiver, depth) => describe.call(receiver, depth);

const object = { name: "object" };
for (let i = 0; i < 3_000; ++i) {
    callWith(object);
    callPlain();
    callAny(i % 3 ? object : undefined, 1);
}

const receivers = [object, [], () => {}, 1, 1.5, "text", true, 1n, Symbol("s")];
for (let round = 0; round < 3; ++round) {
    console.log(callPlain());
    for (const receiver of receivers) console.log(callWith(receiver), callAny(receiver, 1));
    for (const receiver of [null, undefined]) console.log(callAny(receiver, 0), callAny(receiver, 1));
    for (let i = 0; i < 1_000; ++i) callWith(receivers[i % (round + 1)]);
}
