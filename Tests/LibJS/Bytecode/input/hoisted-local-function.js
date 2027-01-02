function outer() {
    return inner();
    function inner() {
        return 42;
    }
}

outer();
