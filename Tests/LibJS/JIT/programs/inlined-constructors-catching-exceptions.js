function T(flag, value) {
    try {
        if (flag) throw 1;
    } catch (e) {}
    this.v = value;
}
function make(flag, value) {
    return new T(flag, value).v;
}
for (let i = 0; i < 2000; i++) make(false, 2);
print(make(true, 42), make(false, 7));
