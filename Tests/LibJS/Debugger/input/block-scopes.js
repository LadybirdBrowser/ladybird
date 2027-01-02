function shadowed() {
    let value = 1;
    {
        let value = 2;
        debugger;
    }
    try {
        throw 3;
    } catch (value) {
        debugger;
    }
    debugger;
    return value;
}

shadowed();
