// Function.prototype.bind and Array.prototype.splice pass their bound arguments and inserted items to their runtime
// helpers on the native stack, from wherever compiled code keeps them, so that many distinct values need no more
// registers than the target has. Calls with more values than the helpers take stay native calls. Both must give what
// the interpreter gives.

const parameters = count => Array.from({ length: count }, (_, index) => "v" + index);

function target(...args) {
    return [this?.x, args.length, args.join(",")].join("|");
}

const log = [];
for (const count of [8, 16, 32, 33]) {
    const names = parameters(count);
    const binder = new Function("f", "t", ...names, "return f.bind(t, " + names.join(", ") + ");");
    const splicer = new Function("a", ...names, "return a.splice(1, 1, " + names.join(", ") + ");");
    let bindSum = 0;
    let spliceSum = 0;
    for (let i = 0; i < 300; ++i) {
        const values = names.map((_, index) => (index % 3 === 0 ? "s" + (i + index) : i * 100 + index));
        const bound = binder(target, { x: i }, ...values);
        bindSum += bound.length + bound("last").length;
        const array = [i, i + 1, i + 2];
        const removed = splicer(array, ...values);
        spliceSum += removed[0] + array.length + String(array[1]).length + String(array[array.length - 1]).length;
        if (i === 299) {
            log.push(count + " bind " + bound.name + " " + bound("last"));
            log.push(count + " splice " + removed.join() + " " + array.join());
        }
    }
    log.push(count + " sums " + bindSum + " " + spliceSum);
}
console.log(log.join("\n"));
