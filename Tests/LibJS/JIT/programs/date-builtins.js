// Compiled code calls Date.now and the getters of Date.prototype without a
// native frame. Their results must be those of the builtins for every value,
// and a replaced builtin or another callee runs instead. The clock may step
// back, so the checks of the clock only hold for any time after a fixed one
// in the past.

// 2020-01-01T00:00:00Z.
const past = 1577836800000;

// Prints the values in lines short enough for the shell to print whole.
function print(label, values) {
    for (let i = 0; i < values.length; i += 16) console.log(label, values.slice(i, i + 16).join());
}

function isTime(time) {
    return typeof time === "number" && Number.isInteger(time) && time > past && time <= 8.64e15;
}

// How many of n pairs of reads of the clock were times.
function clockReads(n) {
    let fine = 0;
    for (let i = 0; i < n; ++i) {
        const now = Date.now();
        const again = Date.now();
        if (isTime(now) && isTime(again)) ++fine;
    }
    return fine;
}

function callNow(now) {
    return now();
}

for (let round = 0; round < 3; ++round) {
    let integral = 0;
    for (let i = 0; i < 2000; ++i) if (isTime(callNow(Date.now))) ++integral;
    print("clock", [clockReads(2000), integral]);
}

// Another callee at a site that saw Date.now.
print("other callee", [callNow(() => "not the clock")]);

// Date.now replaced while compiled code calls it.
const originalNow = Date.now;
Date.now = () => 42;
print("replaced clock", [clockReads(10), callNow(Date.now)]);
Date.now = originalNow;
print("clock again", [clockReads(10)]);
