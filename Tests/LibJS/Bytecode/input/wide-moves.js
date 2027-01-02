// Put b and c beyond the range of an ordinary operand.
const move = Function("a,".repeat(255) + "b,c", "let x = b; if (x) b = c; else c = x; return b;");
move();
