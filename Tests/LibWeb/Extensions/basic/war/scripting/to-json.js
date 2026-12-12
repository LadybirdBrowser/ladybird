// Ends with a value whose toJSON() tells whether it ran.
var toJSONRan = false;
({
    toJSON() {
        toJSONRan = true;
        return 1;
    },
});
