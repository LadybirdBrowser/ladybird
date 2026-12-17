function commaInTest(x, y, z) {
    if ((x++, x < y && y < z)) return 1;
    return (y--, x < y || y < z) ? 2 : 3;
}

commaInTest(1, 2, 3);
