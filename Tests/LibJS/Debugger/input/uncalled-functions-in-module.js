export function unused() {
    return 1;
}

export default function () {
    return 2;
}
export function used() {
    return 3;
}

async function* generator() {
    yield 4;
}

const values = [used()];
await null;
for await (const value of generator()) values.push(value);
export { values };
