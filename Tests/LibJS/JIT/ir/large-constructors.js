// Objects that a constructor gives a hundred properties share their shape, so code that one of them taught the property
// lookup caches runs for all of them.

const names = Array.from({ length: 100 }, (_, i) => `field${i}`);
const Large = new Function(`return class Large {
    constructor() {
        ${names.map((name, i) => `this.${name} = ${i};`).join("\n")}
    }
}`)();

function sum(object) {
    return object.field1 + object.field99;
}
jit.prepare(sum);
for (let i = 0; i < 10; ++i) sum(new Large());
jit.compile(sum);
if (sum(new Large()) !== 100) throw new Error("wrong sum");

// CHECK-FUNCTION: sum
// CHECK-PASS: check elimination
// CHECK-COUNT-1: CheckShape
// CHECK-COUNT-2: LoadNamed
// CHECK-NOT: GetById
