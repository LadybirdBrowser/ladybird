/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// NB: IterateDirect gets the iterator record from the receiver without calling @@iterator.
//     The loop performs IteratorStepValue and closes the iterator if the callback throws
//     or we return early. An invalid callback closes the iterator before we read next.

/**
 * 27.1.3.3.4 Iterator.prototype.every ( predicate ), https://tc39.es/ecma262/#sec-iterator.prototype.every
 */
function every(predicate) {
    // 1. Let obj be the this value.
    // 2. If obj is not an Object, throw a TypeError exception.
    ThrowIfNotObject(this);

    // 3. Let iterated be the Iterator Record { [[Iterator]]: obj, [[NextMethod]]: undefined, [[Done]]: false }.
    // 4. If IsCallable(predicate) is false, then
    //    a. Let error be ThrowCompletion(a newly created TypeError object).
    //    b. Return ? IteratorClose(iterated, error).
    if (!IsCallable(predicate)) IteratorCloseAndThrow(this, NewTypeError("predicate is not a function"));

    // 5. Set iterated to ? GetIteratorDirect(obj).
    // 6. Let counter be +0𝔽.
    let counter = 0;

    // 7. Repeat,
    for (const value of IterateDirect(this)) {
        // a. Let value be ? IteratorStepValue(iterated).
        // c. Let result be Completion(Call(predicate, undefined, « value, counter »)).
        // d. IfAbruptCloseIterator(result, iterated).
        const result = Call(predicate, undefined, value, counter);

        // e. If ToBoolean(result) is false, return ? IteratorClose(iterated, NormalCompletion(false)).
        if (!result) return false;

        // f. NOTE: The following step will not change counter once it reaches 2**53𝔽.
        // g. Set counter to counter + 1𝔽.
        ++counter;
    }

    // 7.b. If value is DONE, return true.
    return true;
}

/**
 * 27.1.3.3.6 Iterator.prototype.find ( predicate ), https://tc39.es/ecma262/#sec-iterator.prototype.find
 */
function find(predicate) {
    // 1. Let obj be the this value.
    // 2. If obj is not an Object, throw a TypeError exception.
    ThrowIfNotObject(this);

    // 3. Let iterated be the Iterator Record { [[Iterator]]: obj, [[NextMethod]]: undefined, [[Done]]: false }.
    // 4. If IsCallable(predicate) is false, then
    //    a. Let error be ThrowCompletion(a newly created TypeError object).
    //    b. Return ? IteratorClose(iterated, error).
    if (!IsCallable(predicate)) IteratorCloseAndThrow(this, NewTypeError("predicate is not a function"));

    // 5. Set iterated to ? GetIteratorDirect(obj).
    // 6. Let counter be +0𝔽.
    let counter = 0;

    // 7. Repeat,
    for (const value of IterateDirect(this)) {
        // a. Let value be ? IteratorStepValue(iterated).
        // c. Let result be Completion(Call(predicate, undefined, « value, counter »)).
        // d. IfAbruptCloseIterator(result, iterated).
        const result = Call(predicate, undefined, value, counter);

        // e. If ToBoolean(result) is true, return ? IteratorClose(iterated, NormalCompletion(value)).
        if (result) return value;

        // f. NOTE: The following step will not change counter once it reaches 2**53𝔽.
        // g. Set counter to counter + 1𝔽.
        ++counter;
    }

    // 7.b. If value is DONE, return undefined.
    return undefined;
}

/**
 * 27.1.3.3.8 Iterator.prototype.forEach ( procedure ), https://tc39.es/ecma262/#sec-iterator.prototype.foreach
 */
function forEach(procedure) {
    // 1. Let obj be the this value.
    // 2. If obj is not an Object, throw a TypeError exception.
    ThrowIfNotObject(this);

    // 3. Let iterated be the Iterator Record { [[Iterator]]: obj, [[NextMethod]]: undefined, [[Done]]: false }.
    // 4. If IsCallable(procedure) is false, then
    //    a. Let error be ThrowCompletion(a newly created TypeError object).
    //    b. Return ? IteratorClose(iterated, error).
    if (!IsCallable(procedure)) IteratorCloseAndThrow(this, NewTypeError("procedure is not a function"));

    // 5. Set iterated to ? GetIteratorDirect(obj).
    // 6. Let counter be +0𝔽.
    let counter = 0;

    // 7. Repeat,
    for (const value of IterateDirect(this)) {
        // a. Let value be ? IteratorStepValue(iterated).
        // c. Let result be Completion(Call(procedure, undefined, « value, counter »)).
        // d. IfAbruptCloseIterator(result, iterated).
        Call(procedure, undefined, value, counter);

        // e. NOTE: The following step will not change counter once it reaches 2**53𝔽.
        // f. Set counter to counter + 1𝔽.
        ++counter;
    }

    // 7.b. If value is DONE, return undefined.
    return undefined;
}

/**
 * 27.1.3.3.12 Iterator.prototype.reduce ( reducer [ , initialValue ] ), https://tc39.es/ecma262/#sec-iterator.prototype.reduce
 */
function reduce(reducer, initialValue) {
    // 1. Let obj be the this value.
    // 2. If obj is not an Object, throw a TypeError exception.
    ThrowIfNotObject(this);

    // 3. Let iterated be the Iterator Record { [[Iterator]]: obj, [[NextMethod]]: undefined, [[Done]]: false }.
    // 4. If IsCallable(reducer) is false, then
    //    a. Let error be ThrowCompletion(a newly created TypeError object).
    //    b. Return ? IteratorClose(iterated, error).
    if (!IsCallable(reducer)) IteratorCloseAndThrow(this, NewTypeError("reducer is not a function"));

    // 5. Set iterated to ? GetIteratorDirect(obj).
    // 6. If initialValue is not present, then
    // 7. Else,
    //     a. Let accumulator be initialValue.
    //     b. Let counter be +0𝔽.
    let accumulator = initialValue;
    let counter = 0;
    const hasInitialValue = ArgumentCount() >= 2;

    // 8. Repeat,
    for (const value of IterateDirect(this)) {
        // a. Let value be ? IteratorStepValue(iterated).
        if (!hasInitialValue && counter === 0) {
            // 6.a. Let accumulator be ? IteratorStepValue(iterated).
            accumulator = value;
        } else {
            // c. Let result be Completion(Call(reducer, undefined, « accumulator, value, counter »)).
            // d. IfAbruptCloseIterator(result, iterated).
            // e. Set accumulator to result.
            accumulator = Call(reducer, undefined, accumulator, value, counter);
        }

        // f. NOTE: The following step will not change counter once it reaches 2**53𝔽.
        // g. Set counter to counter + 1𝔽.
        ++counter;
    }

    // 6.b. If accumulator is DONE, throw a TypeError exception.
    if (!hasInitialValue && counter === 0) ThrowTypeError("Reduce of empty array with no initial value");

    // 8.b. If value is DONE, return accumulator.
    return accumulator;
}

/**
 * 27.1.3.3.13 Iterator.prototype.some ( predicate ), https://tc39.es/ecma262/#sec-iterator.prototype.some
 */
function some(predicate) {
    // 1. Let obj be the this value.
    // 2. If obj is not an Object, throw a TypeError exception.
    ThrowIfNotObject(this);

    // 3. Let iterated be the Iterator Record { [[Iterator]]: obj, [[NextMethod]]: undefined, [[Done]]: false }.
    // 4. If IsCallable(predicate) is false, then
    //    a. Let error be ThrowCompletion(a newly created TypeError object).
    //    b. Return ? IteratorClose(iterated, error).
    if (!IsCallable(predicate)) IteratorCloseAndThrow(this, NewTypeError("predicate is not a function"));

    // 5. Set iterated to ? GetIteratorDirect(obj).
    // 6. Let counter be +0𝔽.
    let counter = 0;

    // 7. Repeat,
    for (const value of IterateDirect(this)) {
        // a. Let value be ? IteratorStepValue(iterated).
        // c. Let result be Completion(Call(predicate, undefined, « value, counter »)).
        // d. IfAbruptCloseIterator(result, iterated).
        const result = Call(predicate, undefined, value, counter);

        // e. If ToBoolean(result) is true, return ? IteratorClose(iterated, NormalCompletion(true)).
        if (result) return true;

        // f. NOTE: The following step will not change counter once it reaches 2**53𝔽.
        // g. Set counter to counter + 1𝔽.
        ++counter;
    }

    // 7.b. If value is DONE, return false.
    return false;
}
