const array = new Int8Array(2 ** 31 + 1);
function access(index, value) {
    array[index] = value;
    return array[index];
}
for (let i = 0; i < 1000; i++) access(0, 1);
print(access(-(2 ** 31), 42), array[2 ** 31], access(2 ** 31, 3), access(-1, 4));
