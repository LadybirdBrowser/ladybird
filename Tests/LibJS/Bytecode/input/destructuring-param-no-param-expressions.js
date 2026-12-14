// Destructuring without default values or computed keys puts the captured
// parameter directly in the function environment.

function f({ captured, local }) {
    return () => captured;
}

f({ captured: 1, local: 2 });
