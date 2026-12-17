// A key that is a constant string names the property, unless it is an array index.

function deleteKeys(object) {
    delete object["name"];
    delete object["0"];
    delete object[0];
    return delete object?.["name"];
}
deleteKeys({});
