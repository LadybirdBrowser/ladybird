function choose(a, b, c) {
    return (a ? b ?? c : b && (a || c)) + 1;
}

choose(false, true, 42);
