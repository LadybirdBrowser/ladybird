/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

/**
 * 20.1.2.13 Object.groupBy ( items, callback ), https://tc39.es/ecma262/#sec-object.groupby
 * 7.3.36 GroupBy ( items, callback, keyCoercion ), https://tc39.es/ecma262/#sec-groupby
 */
function groupBy(items, callback) {
    // 1. Perform ? RequireObjectCoercible(items).
    RequireObjectCoercible(items);

    // 2. If IsCallable(callback) is false, throw a TypeError exception.
    if (!IsCallable(callback)) ThrowNotAFunction(callback);

    // 3. Let groups be a new empty List.
    // OPTIMIZATION: The result and the arrays of its groups are private until
    // we return, so we can build them directly as we visit the elements.
    const groups = NewObjectWithNoPrototype();

    // 4. Let iteratorRecord be ? GetIterator(items, sync).
    // 5. Let k be 0.
    // 6. Repeat,
    let k = 0;
    for (const value of items) {
        // e-h. Call the callback and convert the key. Only the primitive
        // conversion can run user code. The accesses below finish ToPropertyKey.
        const key = ToPrimitiveWithStringHint(Call(callback, undefined, value, k));

        // i. Perform AddValueToKeyedGroup(groups, key, value).
        // NB: The null prototype rules out inherited properties, and a
        // group is always an array. Appends must ignore inherited setters.
        const group = groups[key];
        if (group === undefined) groups[key] = [value];
        else CreateDataPropertyOrThrow(group, group.length, value);

        // j. Set k to k + 1.
        ++k;
        // a. Check the limit before the next iterator step. Both this throw
        // and abrupt completions of the callback or key conversion close
        // the iterator through the for-of loop.
        if (k >= MAX_ARRAY_LIKE_INDEX) ThrowTypeError("Maximum array size exceeded");
    }

    return groups;
}
