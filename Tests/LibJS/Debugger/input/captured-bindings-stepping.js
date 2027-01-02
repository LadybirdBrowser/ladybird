function returnsEarly(value, early) {
    var assigned;
    if (early) {
        return value;
    }
    return () => assigned;
}

returnsEarly(1, false)();

const object = {
    __proto__: { inherited: 7 },
    own: 1,
    method(early) {
        if (early) return new.target;
        return () => super.inherited + this.own;
    },
};

object.method(true);
