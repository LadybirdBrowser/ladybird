// Test that computed member access with string literal keys is optimized
// to GetById/PutNormalById, while array index strings stay as GetByValue.

function get_string_prop(o) {
    return o["hello"];
}
function set_string_prop(o) {
    o["hello"] = 42;
}
function get_index_prop(o) {
    return o["0"];
}
function get_length_prop(o) {
    return o["length"];
}
function get_largest_index_prop(o) {
    return o["4294967294"];
}
function get_non_index_props(o) {
    return [o["4294967295"], o["01"], o["-0"], o["\u0661"], o["\u00b2"], o["\uff11"]];
}

get_string_prop({});
set_string_prop({});
get_index_prop([]);
get_length_prop([]);
get_largest_index_prop([]);
get_non_index_props([]);
