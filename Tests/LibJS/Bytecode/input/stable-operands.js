function stableOperands(x, y) {
    const z = x + 1;
    return [x, z, x < y ? 3 : 4];
}

stableOperands(1, 2);
