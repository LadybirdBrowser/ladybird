function lexical(values, object) {
    let sum = 0;
    for (const value of values) sum += value;
    for (let key in object) sum += object[key];
    return sum;
}

function lastValueOfVar(values) {
    for (var value of values);
    return value;
}

function captured(values) {
    const functions = [];
    for (const value of values) functions.push(() => value);
    return functions;
}

lexical([1], { a: 1 });
lastValueOfVar([1]);
captured([1]);
