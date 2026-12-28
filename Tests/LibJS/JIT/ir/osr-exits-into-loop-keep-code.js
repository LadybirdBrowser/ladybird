// Code that exits into a loop on a path that few calls take, like a tokenizer that reaches the end of a line, stays in
// use until the code that is compiled with what the exits taught it replaces it.

function scan(text) {
    debugger; // Keeps the function from being inlined.
    let lines = 0;
    let position = 0;
    for (; position < text.length; ++position) {
        const unit = text.charCodeAt(position);
        if (unit === 10) lines += 1;
        else if (unit === 44) break;
    }
    return position * 10 + lines;
}
const field = "abcdefghijklmnopqrstuvwxyz,";
const endOfLine = `a\n${"b".repeat(100)},`;
jit.prepare(scan);
for (let i = 0; i < 20; ++i) scan(field);
jit.compile(scan);
for (let i = 0; i < 9; ++i) {
    if (scan(endOfLine) !== 1021) throw new Error("The loop computed a wrong result");
    if (!jit.isCompiled(scan)) throw new Error(`The function had no code after ${i + 1} exits`);
}
if (jit.discardCount(scan) !== 1) throw new Error("The code was not replaced once");

// CHECK-FUNCTION: scan
// CHECK-PASS: graph building
// CHECK: osr entry at pc
