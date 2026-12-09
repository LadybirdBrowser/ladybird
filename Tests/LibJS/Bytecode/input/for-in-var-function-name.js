// Test that B.3.5 for-in head initializers with function expressions
// name the function after the binding.
function fn() {
    for (var f = (function () {}) in {}) {
    }
}
fn();
