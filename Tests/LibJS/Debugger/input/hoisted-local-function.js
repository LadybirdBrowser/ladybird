function outer() {
    var x;
    var unused;
    function inner() {}
    let y = 1;
    return [x, inner, y, later()];
    function later() {}
}

outer();
