/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// NB: TypedArrayGetElement(obj, 𝔽(k)) and TypedArraySetElement(obj, 𝔽(k), value) are `object[k]` and
//     `object[k] = value` here: a typed array has no integer index anywhere but in its elements.

/**
 * 23.2.3.8 %TypedArray%.prototype.every ( callback [ , thisArg ] ), https://tc39.es/ecma262/#sec-%typedarray%.prototype.every
 */
function every(callback, thisArg) {
    // 1. Let obj be the this value.
    const object = this;

    // 2. Let taRecord be ? ValidateTypedArray(obj, seq-cst).
    // 3. Let length be TypedArrayLength(taRecord).
    const length = ValidateTypedArray(object);

    // 4. If IsCallable(callback) is false, throw a TypeError exception.
    if (!IsCallable(callback)) ThrowNotAFunction(callback);

    // 5. Let k be 0.
    // 6. Repeat, while k < length,
    for (let k = 0; k < length; ++k) {
        // a. Let kValue be TypedArrayGetElement(obj, 𝔽(k)).
        const kValue = object[k];

        // b. Let testResult be ToBoolean(? Call(callback, thisArg, « kValue, 𝔽(k), obj »)).
        // c. If testResult is false, return false.
        if (!Call(callback, thisArg, kValue, k, object)) return false;

        // d. Set k to k + 1.
    }

    // 7. Return true.
    return true;
}

/**
 * 23.2.3.10 %TypedArray%.prototype.filter ( callback [ , thisArg ] ), https://tc39.es/ecma262/#sec-%typedarray%.prototype.filter
 */
function filter(callback, thisArg) {
    // 1. Let obj be the this value.
    const object = this;

    // 2. Let taRecord be ? ValidateTypedArray(obj, seq-cst).
    // 3. Let length be TypedArrayLength(taRecord).
    const length = ValidateTypedArray(object);

    // 4. If IsCallable(callback) is false, throw a TypeError exception.
    if (!IsCallable(callback)) ThrowNotAFunction(callback);

    // 5. Let kept be a new empty List.
    const kept = [];

    // 6. Let captured be 0.
    let captured = 0;

    // 7. Let k be 0.
    // 8. Repeat, while k < length,
    for (let k = 0; k < length; ++k) {
        // a. Let kValue be TypedArrayGetElement(obj, 𝔽(k)).
        const kValue = object[k];

        // b. Let selected be ToBoolean(? Call(callback, thisArg, « kValue, 𝔽(k), obj »)).
        // c. If selected is true, then
        if (Call(callback, thisArg, kValue, k, object)) {
            // i. Append kValue to kept.
            CreateDataPropertyOrThrow(kept, captured, kValue);

            // ii. Set captured to captured + 1.
            ++captured;
        }

        // d. Set k to k + 1.
    }

    // 9. Let result be ? TypedArraySpeciesCreate(obj, « 𝔽(captured) »).
    const result = TypedArraySpeciesCreate(object, captured);

    // 10. Let n be 0.
    // 11. For each element element of kept, do
    for (let n = 0; n < captured; ++n) {
        // a. NOTE: element may be undefined if invoking callback detaches or shrinks the buffer backing obj.
        // b. Perform ? TypedArraySetElement(result, 𝔽(n), element).
        result[n] = kept[n];

        // c. Set n to n + 1.
    }

    // 12. Return result.
    return result;
}

/**
 * 23.2.3.11 %TypedArray%.prototype.find ( predicate [ , thisArg ] ), https://tc39.es/ecma262/#sec-%typedarray%.prototype.find
 */
function find(predicate, thisArg) {
    // 1. Let obj be the this value.
    const object = this;

    // 2. Let taRecord be ? ValidateTypedArray(obj, seq-cst).
    // 3. Let length be TypedArrayLength(taRecord).
    const length = ValidateTypedArray(object);

    // 4. Let findRecord be ? FindViaPredicate(obj, length, ascending, predicate, thisArg).
    // 5. Return findRecord.[[Value]].
    // NB: FindViaPredicate's steps follow, with its records returned as the value they are read for.

    // 1. If IsCallable(predicate) is false, throw a TypeError exception.
    if (!IsCallable(predicate)) ThrowNotAFunction(predicate);

    // 2. If direction is ascending, then
    //    a. Let indices be a List of the integers in the interval from 0 (inclusive) to length (exclusive), in
    //       ascending order.
    // 4. For each integer k of indices, do
    for (let k = 0; k < length; ++k) {
        // a. Let propertyKey be ! ToString(𝔽(k)).
        // b. NOTE: If obj is a TypedArray, the following invocation of Get will return a normal completion.
        // c. Let kValue be ? Get(obj, propertyKey).
        const kValue = object[k];

        // d. Let testResult be ? Call(predicate, thisArg, « kValue, 𝔽(k), obj »).
        // e. If ToBoolean(testResult) is true, return the Record { [[Index]]: 𝔽(k), [[Value]]: kValue }.
        if (Call(predicate, thisArg, kValue, k, object)) return kValue;
    }

    // 5. Return the Record { [[Index]]: -1𝔽, [[Value]]: undefined }.
    return undefined;
}

/**
 * 23.2.3.12 %TypedArray%.prototype.findIndex ( predicate [ , thisArg ] ), https://tc39.es/ecma262/#sec-%typedarray%.prototype.findindex
 */
function findIndex(predicate, thisArg) {
    // 1. Let obj be the this value.
    const object = this;

    // 2. Let taRecord be ? ValidateTypedArray(obj, seq-cst).
    // 3. Let length be TypedArrayLength(taRecord).
    const length = ValidateTypedArray(object);

    // 4. Let findRecord be ? FindViaPredicate(obj, length, ascending, predicate, thisArg).
    // 5. Return findRecord.[[Index]].
    // NB: FindViaPredicate's steps follow, with its records returned as the value they are read for.

    // 1. If IsCallable(predicate) is false, throw a TypeError exception.
    if (!IsCallable(predicate)) ThrowNotAFunction(predicate);

    // 2. If direction is ascending, then
    //    a. Let indices be a List of the integers in the interval from 0 (inclusive) to length (exclusive), in
    //       ascending order.
    // 4. For each integer k of indices, do
    for (let k = 0; k < length; ++k) {
        // a. Let propertyKey be ! ToString(𝔽(k)).
        // b. NOTE: If obj is a TypedArray, the following invocation of Get will return a normal completion.
        // c. Let kValue be ? Get(obj, propertyKey).
        const kValue = object[k];

        // d. Let testResult be ? Call(predicate, thisArg, « kValue, 𝔽(k), obj »).
        // e. If ToBoolean(testResult) is true, return the Record { [[Index]]: 𝔽(k), [[Value]]: kValue }.
        if (Call(predicate, thisArg, kValue, k, object)) return k;
    }

    // 5. Return the Record { [[Index]]: -1𝔽, [[Value]]: undefined }.
    return -1;
}

/**
 * 23.2.3.13 %TypedArray%.prototype.findLast ( predicate [ , thisArg ] ), https://tc39.es/ecma262/#sec-%typedarray%.prototype.findlast
 */
function findLast(predicate, thisArg) {
    // 1. Let obj be the this value.
    const object = this;

    // 2. Let taRecord be ? ValidateTypedArray(obj, seq-cst).
    // 3. Let length be TypedArrayLength(taRecord).
    const length = ValidateTypedArray(object);

    // 4. Let findRecord be ? FindViaPredicate(obj, length, descending, predicate, thisArg).
    // 5. Return findRecord.[[Value]].
    // NB: FindViaPredicate's steps follow, with its records returned as the value they are read for.

    // 1. If IsCallable(predicate) is false, throw a TypeError exception.
    if (!IsCallable(predicate)) ThrowNotAFunction(predicate);

    // 3. Else,
    //    a. Let indices be a List of the integers in the interval from 0 (inclusive) to length (exclusive), in
    //       descending order.
    // 4. For each integer k of indices, do
    for (let k = length - 1; k >= 0; --k) {
        // a. Let propertyKey be ! ToString(𝔽(k)).
        // b. NOTE: If obj is a TypedArray, the following invocation of Get will return a normal completion.
        // c. Let kValue be ? Get(obj, propertyKey).
        const kValue = object[k];

        // d. Let testResult be ? Call(predicate, thisArg, « kValue, 𝔽(k), obj »).
        // e. If ToBoolean(testResult) is true, return the Record { [[Index]]: 𝔽(k), [[Value]]: kValue }.
        if (Call(predicate, thisArg, kValue, k, object)) return kValue;
    }

    // 5. Return the Record { [[Index]]: -1𝔽, [[Value]]: undefined }.
    return undefined;
}

/**
 * 23.2.3.14 %TypedArray%.prototype.findLastIndex ( predicate [ , thisArg ] ), https://tc39.es/ecma262/#sec-%typedarray%.prototype.findlastindex
 */
function findLastIndex(predicate, thisArg) {
    // 1. Let obj be the this value.
    const object = this;

    // 2. Let taRecord be ? ValidateTypedArray(obj, seq-cst).
    // 3. Let length be TypedArrayLength(taRecord).
    const length = ValidateTypedArray(object);

    // 4. Let findRecord be ? FindViaPredicate(obj, length, descending, predicate, thisArg).
    // 5. Return findRecord.[[Index]].
    // NB: FindViaPredicate's steps follow, with its records returned as the value they are read for.

    // 1. If IsCallable(predicate) is false, throw a TypeError exception.
    if (!IsCallable(predicate)) ThrowNotAFunction(predicate);

    // 3. Else,
    //    a. Let indices be a List of the integers in the interval from 0 (inclusive) to length (exclusive), in
    //       descending order.
    // 4. For each integer k of indices, do
    for (let k = length - 1; k >= 0; --k) {
        // a. Let propertyKey be ! ToString(𝔽(k)).
        // b. NOTE: If obj is a TypedArray, the following invocation of Get will return a normal completion.
        // c. Let kValue be ? Get(obj, propertyKey).
        const kValue = object[k];

        // d. Let testResult be ? Call(predicate, thisArg, « kValue, 𝔽(k), obj »).
        // e. If ToBoolean(testResult) is true, return the Record { [[Index]]: 𝔽(k), [[Value]]: kValue }.
        if (Call(predicate, thisArg, kValue, k, object)) return k;
    }

    // 5. Return the Record { [[Index]]: -1𝔽, [[Value]]: undefined }.
    return -1;
}

/**
 * 23.2.3.15 %TypedArray%.prototype.forEach ( callback [ , thisArg ] ), https://tc39.es/ecma262/#sec-%typedarray%.prototype.foreach
 */
function forEach(callback, thisArg) {
    // 1. Let obj be the this value.
    const object = this;

    // 2. Let taRecord be ? ValidateTypedArray(obj, seq-cst).
    // 3. Let length be TypedArrayLength(taRecord).
    const length = ValidateTypedArray(object);

    // 4. If IsCallable(callback) is false, throw a TypeError exception.
    if (!IsCallable(callback)) ThrowNotAFunction(callback);

    // 5. Let k be 0.
    // 6. Repeat, while k < length,
    for (let k = 0; k < length; ++k) {
        // a. Let kValue be TypedArrayGetElement(obj, 𝔽(k)).
        const kValue = object[k];

        // b. Perform ? Call(callback, thisArg, « kValue, 𝔽(k), obj »).
        Call(callback, thisArg, kValue, k, object);

        // c. Set k to k + 1.
    }

    // 7. Return undefined.
    return undefined;
}

/**
 * 23.2.3.22 %TypedArray%.prototype.map ( callback [ , thisArg ] ), https://tc39.es/ecma262/#sec-%typedarray%.prototype.map
 */
function map(callback, thisArg) {
    // 1. Let obj be the this value.
    const object = this;

    // 2. Let taRecord be ? ValidateTypedArray(obj, seq-cst).
    // 3. Let length be TypedArrayLength(taRecord).
    const length = ValidateTypedArray(object);

    // 4. If IsCallable(callback) is false, throw a TypeError exception.
    if (!IsCallable(callback)) ThrowNotAFunction(callback);

    // 5. Let result be ? TypedArraySpeciesCreate(obj, « 𝔽(length) »).
    const result = TypedArraySpeciesCreate(object, length);

    // 6. Let k be 0.
    // 7. Repeat, while k < length,
    for (let k = 0; k < length; ++k) {
        // a. Let kValue be TypedArrayGetElement(obj, 𝔽(k)).
        const kValue = object[k];

        // b. Let mappedValue be ? Call(callback, thisArg, « kValue, 𝔽(k), obj »).
        // c. Perform ? TypedArraySetElement(result, 𝔽(k), mappedValue).
        result[k] = Call(callback, thisArg, kValue, k, object);

        // d. Set k to k + 1.
    }

    // 8. Return result.
    return result;
}

/**
 * 23.2.3.23 %TypedArray%.prototype.reduce ( callback [ , initialValue ] ), https://tc39.es/ecma262/#sec-%typedarray%.prototype.reduce
 */
function reduce(callback, initialValue) {
    // 1. Let obj be the this value.
    const object = this;

    // 2. Let taRecord be ? ValidateTypedArray(obj, seq-cst).
    // 3. Let length be TypedArrayLength(taRecord).
    const length = ValidateTypedArray(object);

    // 4. If IsCallable(callback) is false, throw a TypeError exception.
    if (!IsCallable(callback)) ThrowNotAFunction(callback);

    const initialValueIsPresent = ArgumentCount() > 1;

    // 5. If length = 0 and initialValue is not present, throw a TypeError exception.
    if (length === 0 && !initialValueIsPresent) ThrowTypeError("Reduce of empty array with no initial value");

    // 6. Let k be 0.
    let k = 0;

    // 7. Let accumulator be undefined.
    let accumulator = undefined;

    // 8. If initialValue is present, then
    if (initialValueIsPresent) {
        // a. Set accumulator to initialValue.
        accumulator = initialValue;
    }
    // 9. Else,
    else {
        // a. Set accumulator to TypedArrayGetElement(obj, 𝔽(k)).
        accumulator = object[k];

        // b. Set k to k + 1.
        ++k;
    }

    // 10. Repeat, while k < length,
    for (; k < length; ++k) {
        // a. Let kValue be TypedArrayGetElement(obj, 𝔽(k)).
        const kValue = object[k];

        // b. Set accumulator to ? Call(callback, undefined, « accumulator, kValue, 𝔽(k), obj »).
        accumulator = Call(callback, undefined, accumulator, kValue, k, object);

        // c. Set k to k + 1.
    }

    // 11. Return accumulator.
    return accumulator;
}

/**
 * 23.2.3.24 %TypedArray%.prototype.reduceRight ( callback [ , initialValue ] ), https://tc39.es/ecma262/#sec-%typedarray%.prototype.reduceright
 */
function reduceRight(callback, initialValue) {
    // 1. Let obj be the this value.
    const object = this;

    // 2. Let taRecord be ? ValidateTypedArray(obj, seq-cst).
    // 3. Let length be TypedArrayLength(taRecord).
    const length = ValidateTypedArray(object);

    // 4. If IsCallable(callback) is false, throw a TypeError exception.
    if (!IsCallable(callback)) ThrowNotAFunction(callback);

    const initialValueIsPresent = ArgumentCount() > 1;

    // 5. If length = 0 and initialValue is not present, throw a TypeError exception.
    if (length === 0 && !initialValueIsPresent) ThrowTypeError("Reduce of empty array with no initial value");

    // 6. Let k be length - 1.
    let k = length - 1;

    // 7. Let accumulator be undefined.
    let accumulator = undefined;

    // 8. If initialValue is present, then
    if (initialValueIsPresent) {
        // a. Set accumulator to initialValue.
        accumulator = initialValue;
    }
    // 9. Else,
    else {
        // a. Set accumulator to TypedArrayGetElement(obj, 𝔽(k)).
        accumulator = object[k];

        // b. Set k to k - 1.
        --k;
    }

    // 10. Repeat, while k ≥ 0,
    for (; k >= 0; --k) {
        // a. Let kValue be TypedArrayGetElement(obj, 𝔽(k)).
        const kValue = object[k];

        // b. Set accumulator to ? Call(callback, undefined, « accumulator, kValue, 𝔽(k), obj »).
        accumulator = Call(callback, undefined, accumulator, kValue, k, object);

        // c. Set k to k - 1.
    }

    // 11. Return accumulator.
    return accumulator;
}

/**
 * 23.2.3.28 %TypedArray%.prototype.some ( callback [ , thisArg ] ), https://tc39.es/ecma262/#sec-%typedarray%.prototype.some
 */
function some(callback, thisArg) {
    // 1. Let obj be the this value.
    const object = this;

    // 2. Let taRecord be ? ValidateTypedArray(obj, seq-cst).
    // 3. Let length be TypedArrayLength(taRecord).
    const length = ValidateTypedArray(object);

    // 4. If IsCallable(callback) is false, throw a TypeError exception.
    if (!IsCallable(callback)) ThrowNotAFunction(callback);

    // 5. Let k be 0.
    // 6. Repeat, while k < length,
    for (let k = 0; k < length; ++k) {
        // a. Let kValue be TypedArrayGetElement(obj, 𝔽(k)).
        const kValue = object[k];

        // b. Let testResult be ToBoolean(? Call(callback, thisArg, « kValue, 𝔽(k), obj »)).
        // c. If testResult is true, return true.
        if (Call(callback, thisArg, kValue, k, object)) return true;

        // d. Set k to k + 1.
    }

    // 7. Return false.
    return false;
}
