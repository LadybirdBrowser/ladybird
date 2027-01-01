function callsEval() {
    return eval(
        "function unused() {\n    return 1;\n}\nfunction used() {\n    return new.target;\n}\nused();\nnew.target;\n//# sourceURL=evaluated.js"
    );
}

class Fields {
    field = eval("(() => {\n    return super.toString;\n})();\n//# sourceURL=field.js");
}

callsEval();
new Fields();
new Function("value", "function unused() {\n    return 1;\n}\nreturn value;\n//# sourceURL=dynamic.js")(1);
callsEval();
