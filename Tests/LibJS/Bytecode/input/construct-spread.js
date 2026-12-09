class C {}
function f() {
    return C;
}
const a = [1, 2];
new C(...a);
new C(0, ...a);
new (f())(...a);
