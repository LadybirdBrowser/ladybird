function outer() {
    function first() { return second; }
    function second() { return first; }
    function third() { return third; }
    return first;
}
outer();
