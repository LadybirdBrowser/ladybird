/**
 * 7.3.10 GetMethod ( V, P ), https://tc39.es/ecma262/#sec-getmethod
 */
function GetMethod(value, property) {
    // 1. Let func be ? GetV(V, P).
    const function_ = value[property];

    // 2. If func is either undefined or null, return undefined.
    if (function_ === undefined || function_ === null) return undefined;

    // 3. If IsCallable(func) is false, throw a TypeError exception.
    if (!IsCallable(function_)) ThrowTypeError("Not a function");

    // 4. Return func.
    return function_;
}

/**
 * 7.4.2 GetIteratorDirect ( obj ), https://tc39.es/ecma262/#sec-getiteratordirect
 */
function GetIteratorDirect(object) {
    // 1. Let nextMethod be ? Get(obj, "next").
    const nextMethod = object.next;

    // 2. Let iteratorRecord be the Iterator Record { [[Iterator]]: obj, [[NextMethod]]: nextMethod, [[Done]]: false }.
    const iteratorRecord = NewObjectWithNoPrototype();
    iteratorRecord.iterator = object;
    iteratorRecord.nextMethod = nextMethod;
    iteratorRecord.done = false;

    // 3. Return iteratorRecord.
    return iteratorRecord;
}

/**
 * 7.4.3 GetIteratorFromMethod ( obj, method ), https://tc39.es/ecma262/#sec-getiteratorfrommethod
 */
function GetIteratorFromMethod(object, method) {
    // 1. Let iterator be ? Call(method, obj).
    const iterator = Call(method, object);

    // 2. If iterator is not an Object, throw a TypeError exception.
    ThrowIfNotObject(iterator);

    // 3. Return ? GetIteratorDirect(iterator).
    return GetIteratorDirect(iterator);
}

/**
 * 7.4.7 IteratorComplete ( iteratorResult ) - https://tc39.es/ecma262/#sec-iteratorcomplete
 */
function IteratorComplete(iteratorResult) {
    // 1. Return ToBoolean(? Get(iteratorResult, "done")).
    return ToBoolean(iteratorResult.done);
}

/**
 * 7.4.13 AsyncIteratorClose ( iteratorRecord, completion ) - https://tc39.es/ecma262/#sec-asynciteratorclose
 */
async function AsyncIteratorClose(iteratorRecord, completionValue, isThrowCompletion) {
    // FIXME: 1. Assert: iteratorRecord.[[Iterator]] is an Object.

    // 2. Let iterator be iteratorRecord.[[Iterator]].
    const iterator = iteratorRecord.iterator;

    let innerResult;

    try {
        // 3. Let innerResult be Completion(GetMethod(iterator, "return")).
        innerResult = GetMethod(iterator, "return");

        // 4. If innerResult is a normal completion, then
        // a. Let return be innerResult.[[Value]].
        // b. If return is undefined, return ? completion.
        // NOTE: If isThrowCompletion is true, it will override this return in the finally block.
        if (innerResult === undefined) return completionValue;

        // c. Set innerResult to Completion(Call(return, iterator)).
        // d. If innerResult is a normal completion, set innerResult to Completion(Await(innerResult.[[Value]])).
        innerResult = await Call(innerResult, iterator);
    } finally {
        // 5. If completion is a throw completion, return ? completion.
        if (isThrowCompletion) throw completionValue;

        // 6. If innerResult is a throw completion, return ? innerResult.
        // NOTE: If the try block threw, it will rethrow when leaving this finally block.
    }

    // 7. If innerResult.[[Value]] is not an Object, throw a TypeError exception.
    ThrowIfNotObject(innerResult);

    // 8. Return ? completion.
    // NOTE: Because of step 5, this will not be a throw completion.
    return completionValue;
}

/**
 * The loop of 23.1.2.1 Array.from ( items [ , mapper [ , thisArg ] ] ) with a mapper over the values of a builtin array
 * iterator, https://tc39.es/ecma262/#sec-array.from
 *
 * NB: The iterator reads the length of its array-like and then one element at each step, so nothing needs the iterator
 *     itself until the mapper throws.
 */
function MapArrayIteratorValues(target, arrayLike, isTypedArray, mapper, thisArg) {
    let k = 0;
    for (; isTypedArray || k < ToLength(arrayLike.length); ++k) {
        const value = arrayLike[k];

        // NB: No element of a typed array is undefined, so this is the end, or the typed array is out of bounds, where
        //     the iterator throws.
        if (isTypedArray && value === undefined) {
            ValidateTypedArray(arrayLike);
            break;
        }

        let mappedValue;
        try {
            mappedValue = Call(mapper, thisArg, value, k);
        } catch (error) {
            CloseArrayIteratorAndThrow(arrayLike, k + 1, error);
        }
        CreateDataPropertyOrThrow(target, k, mappedValue);
    }

    // 1. Perform ? Set(A, "length", F(k), true).
    // OPTIMIZATION: The array has the k elements that were added to it, so its length is k already, unless that is more
    //               than an array can have.
    if (k > 4294967295) target.length = k;
}

/**
 * The loops of 23.2.2.1 %TypedArray%.from ( source [ , mapper [ , thisArg ] ] ) with a mapper,
 * https://tc39.es/ecma262/#sec-%typedarray%.from
 */
function MapToTypedArray(target, source, length, mapper, thisArg) {
    for (let k = 0; k < length; ++k) target[k] = Call(mapper, thisArg, source[k], k);
}

/**
 * Sorts for step 4 of SortIndexedProperties ( obj, length, sortCompare, holes ) with a comparator,
 * https://tc39.es/ecma262/#sec-sortindexedproperties
 *
 * NB: This is a stable sort, which sorts short parts by insertion and merges them. `items` has at least two elements,
 *     and no other code can reach it or `scratch`, so each access is one of an own data property. Returns the one of
 *     the two that ends up sorted.
 */
function SortItems(items, comparator) {
    const length = items.length;

    // OPTIMIZATION: A sorted collection often gets sorted again after an insertion, so find the first run. Only a
    //               strictly descending one is reversed, so elements that compare equal stay in their original order.
    const descending = +Call(comparator, undefined, items[1], items[0]) < 0;
    let run = 2;
    while (run < length && +Call(comparator, undefined, items[run], items[run - 1]) < 0 === descending) ++run;
    if (descending) {
        for (let left = 0, right = run - 1; left < right; ++left, --right) {
            const item = items[left];
            items[left] = items[right];
            items[right] = item;
        }
    }
    if (run === length) return items;

    // Split the items into a power of two of parts, whose lengths differ by one at most, and sort each by insertion.
    // The first run is sorted already.
    let parts = 1;
    while (length > parts * 8) parts *= 2;
    for (let part = 1, start = 0; ; ++part) {
        // For a short array the first part is also the last, whose end we already know.
        const end = part === parts ? length : ((part * length) / parts) >>> 0;
        for (let i = start < run ? run : start + 1; i < end; ++i) {
            // INTEROP: Pass the later element first and keep the earlier one first unless it compares below it.
            //          Server-rendered pages depend on comparators such as () => 1 preserving the original order.
            const item = items[i];
            let low = start;
            let high = i;
            while (low < high) {
                const middle = (low + high) >>> 1;
                if (+Call(comparator, undefined, item, items[middle]) < 0) high = middle;
                else low = middle + 1;
            }
            if (low === i) continue;
            let j = i;
            do {
                items[j] = items[j - 1];
            } while (--j > low);
            items[low] = item;
        }
        if (part === parts) break;
        start = end;
    }
    if (parts === 1) return items;

    // Merge pairs of parts until one is left.
    // NB: The buffers swap at each level, so nothing is copied back. Both start with the first run in place.
    let scratch = CopyPackedArray(items);
    for (; parts > 1; parts /= 2) {
        let end = 0;
        for (let part = 2; part <= parts; part += 2) {
            const start = end;
            const middle = (((part - 1) * length) / parts) >>> 0;
            end = ((part * length) / parts) >>> 0;
            if (end <= run) continue;

            let left = start;
            let right = middle;
            let out = start;
            // Both parts start nonempty. Only the part we take an item from can run out.
            while (true) {
                const earlier = items[left];
                const later = items[right];
                if (+Call(comparator, undefined, later, earlier) < 0) {
                    scratch[out++] = later;
                    if (++right === end) break;
                } else {
                    scratch[out++] = earlier;
                    if (++left === middle) break;
                }
            }
            for (; left < middle; ++left, ++out) scratch[out] = items[left];
            for (; right < end; ++right, ++out) scratch[out] = items[right];
        }
        const sorted = scratch;
        scratch = items;
        items = sorted;
    }
    return items;
}
