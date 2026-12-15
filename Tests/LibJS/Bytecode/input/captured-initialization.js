function captured(a = 1) {
    let x = a;
    const read = () => x;
    x = a + 1;
    return [x, typeof x, read(), () => [a, x, read]];
}

function directEntry(n) {
    switch (n) {
        case 0:
            let x = 1;
            return [x, () => x];
        case 1:
            return [x, () => x];
    }
}

captured()[3]();
directEntry(0)[1]();
