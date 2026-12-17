// The tests of loops branch on each operand of a logical expression without keeping its value.

function loops(a, n) {
    let i = 0;
    while (i < n && a[i] !== 0) i++;
    do i--;
    while (i > 5 || a[i]);
    for (let j = 0; j < n && a[j]; j++) i++;
    return i;
}

loops([1, 2, 0], 3);
