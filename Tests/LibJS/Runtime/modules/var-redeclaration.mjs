var repeated = 1;
var repeated;
var other = 2,
    repeated;

for (var repeated of []) {
}

{
    var other;
}

if (false) {
    var repeated, deadOnly;
}

export const passed = repeated === 1 && other === 2 && deadOnly === undefined;
