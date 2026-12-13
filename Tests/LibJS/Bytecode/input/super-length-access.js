// super.length is read like every other property of the super base.

class A {
    get length() { return 42; }
}

class B extends A {
    m() {
        return super.length;
    }
}

new B().m();
