function product(p, q) {
    return p * q + 34;
}
let productFunction = product;
function xorWithZero(a, b, c) {
    let r = (a - b) | 17;
    r = productFunction(r, c);
    return r ^ 0;
}
let sum = 0;
for (let i = 0; i < 2000; i++) sum += xorWithZero(i, i + 1, i & 3);
print(sum, xorWithZero(3, 3, NaN), xorWithZero(4, 4, Infinity));
