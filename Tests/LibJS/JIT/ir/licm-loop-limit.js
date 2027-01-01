// The loop test keeps i below the length. The storage still has to
// cover that length, including after entering the loop with new inputs.
function sum(a) {
    let result = 0;
    for (let i = 0; i < a.length; ++i) result = (result + a[i]) | 0;
    return result;
}

const holey = [1, 2, 3, 4];
delete holey[1];
holey[1] = 2;
jit.prepare(sum);
for (let i = 0; i < 10; ++i) sum(holey);
jit.compile(sum);

// CHECK-FUNCTION: sum
// CHECK-PASS: refinement removal
// CHECK: [[LENGTH:v[0-9]+]]:int32 = LoadElementsLength
// CHECK: [[CAPACITY:v[0-9]+]]:int32 = LoadElementsCapacity
// CHECK: CheckLoopLimit ([[LENGTH]], [[CAPACITY]])
// CHECK: loop:
// CHECK: BranchInt32LessThan ([[I:v[0-9]+]], [[LENGTH]])
// CHECK: LoadElementAt Holey ({{v[0-9]+}}, [[I]])
// CHECK: CheckNotHole
// CHECK-COUNT-0: CheckBounds

if (sum(holey) !== 10) throw new Error("stored elements");
holey.length = 400;
if (sum(holey) !== 0 || sum([]) !== 0) throw new Error("missing elements");

function sumFrom(a, start) {
    let result = 0;
    for (let i = start; i < a.length; ++i) result = (result + a[i]) | 0;
    return result;
}

const values = [1, 2, 3, 4];
jit.prepare(sumFrom);
for (let i = 0; i < 10; ++i) sumFrom(values, 0);
jit.compile(sumFrom);

// CHECK-FUNCTION: sumFrom
// CHECK-PASS: refinement removal
// CHECK: [[START:v[0-9]+]]:int32 = CheckInt32
// CHECK: CheckLoopLimit
// CHECK: CheckNonNegativeInt32 ([[START]])
// CHECK: loop:
// CHECK: Phi ([[START]],
// CHECK-COUNT-0: CheckBounds

if (sumFrom(values, 2) !== 7) throw new Error("positive start");
values[-1] = 7;
if (sumFrom(values, -1) !== 17) throw new Error("negative start");
if (!jit.exitSites(sumFrom)[0].startsWith("Hoisted@")) throw new Error("wrong start guard");

// For typed arrays, the limit is the exact bound on the access.
function sumTyped(a) {
    let result = 0;
    for (let i = 0; i < a.length; i = (i + 1) | 0) result = (result + a[i]) | 0;
    return result;
}

const view = new Int32Array(values);
jit.prepare(sumTyped);
for (let i = 0; i < 10; ++i) sumTyped(view);
jit.compile(sumTyped);

// CHECK-FUNCTION: sumTyped
// CHECK-PASS: refinement removal
// CHECK: [[LENGTH:v[0-9]+]]:int32 = LoadTypedArrayLength
// CHECK: CheckTypedArrayLength ([[LENGTH]])
// CHECK: loop:
// CHECK: BranchInt32LessThan ([[I:v[0-9]+]], [[LENGTH]])
// CHECK: LoadElementAt TypedArray(Int32) ({{v[0-9]+}}, [[I]],
// CHECK-COUNT-0: CheckBounds
// CHECK-COUNT-0: CheckLoopLimit

if (sumTyped(view) !== 10 || sumTyped(new Int32Array(0)) !== 0) throw new Error("typed array bounds");

// A match exits early. Every path to the increment still passes the loop test.
function indexOfId(nodes, target) {
    for (let i = 0; i < nodes.length; ++i) {
        if (nodes[i].id === target) return i;
    }
    return -1;
}

const nodes = [{ id: 2 }, { id: 4 }, { id: 8 }];
jit.prepare(indexOfId);
for (let i = 0; i < 16; ++i) indexOfId(nodes, i & 1 ? 4 : 9);
jit.compile(indexOfId);

// CHECK-FUNCTION: indexOfId
// CHECK-PASS: refinement removal
// CHECK: CheckLoopLimit
// CHECK: loop:
// CHECK: BranchInt32LessThan
// CHECK: LoadElementAt Packed
// CHECK-COUNT-0: CheckBounds

if (indexOfId(nodes, 8) !== 2 || indexOfId(nodes, 7) !== -1) throw new Error("early exit");

// Here the false arm can also reach the increment. The comparison
// puts no upper bound on the counter at the back edge.
function sometimesRead(a, n) {
    let total = 0;
    for (let i = 0; ; i = (i + 1) | 0) {
        if (i < a.length) total = (total + a[i]) | 0;
        if (i >= n) break;
    }
    return total;
}

const numbers = [1, 2, 3];
jit.prepare(sometimesRead);
for (let i = 0; i < 16; ++i) sometimesRead(numbers, i);
jit.compile(sometimesRead);

// CHECK-FUNCTION: sometimesRead
// CHECK-PASS: refinement removal
// CHECK: loop:
// CHECK: BranchInt32LessThan
// CHECK: CheckBounds
// CHECK-COUNT-0: CheckLoopLimit

if (sometimesRead(numbers, 10) !== 6) throw new Error("counter past the end");

// The initial value of n cannot guard accesses after n has changed.
function changingLimit(a, n) {
    let result = 0;
    for (let i = 0; i < n; ++i) {
        result = (result + a[i]) | 0;
        if (result === 3) ++n;
    }
    return result;
}

jit.prepare(changingLimit);
for (let i = 0; i < 10; ++i) changingLimit(numbers, 2);
jit.compile(changingLimit);

// CHECK-FUNCTION: changingLimit
// CHECK-PASS: refinement removal
// CHECK: loop:
// CHECK: CheckBounds
// CHECK-COUNT-0: CheckLoopLimit

if (changingLimit(numbers, 3) !== 0) throw new Error("changing limit");

// A checked increment either advances or exits. A wrapping increment by
// two could make the next index negative if the limit is INT32_MAX.
function everyOther(a, n) {
    let result = 0;
    for (let i = 0; i < n; i += 2) result = (result + a[i]) | 0;
    return result;
}

function everyOtherWrap(a, n) {
    let result = 0;
    for (let i = 0; i < n; i = (i + 2) | 0) result = (result + a[i]) | 0;
    return result;
}

function everyOtherFixed(a) {
    let result = 0;
    for (let i = 0; i < 4; i = (i + 2) | 0) result = (result + a[i]) | 0;
    return result;
}

for (const f of [everyOther, everyOtherWrap, everyOtherFixed]) {
    jit.prepare(f);
    for (let i = 0; i < 16; ++i) f(values, 4);
    jit.compile(f);
    if (f(values, 4) !== 4 || f([1, 2], 4) !== 0) throw new Error("strided access");
}

// CHECK-FUNCTION: everyOther
// CHECK-PASS: refinement removal
// CHECK: CheckLoopLimit
// CHECK: loop:
// CHECK-COUNT-0: CheckBounds

// CHECK-FUNCTION: everyOtherWrap
// CHECK-PASS: refinement removal
// CHECK: loop:
// CHECK: CheckBounds
// CHECK-COUNT-0: CheckLoopLimit

// CHECK-FUNCTION: everyOtherFixed
// CHECK-PASS: refinement removal
// CHECK: CheckLoopLimit (#i32:4,
// CHECK: loop:
// CHECK-COUNT-0: CheckBounds

// Even if the first index is past the limit, a do-while loop runs
// once. The limit check must include that index.
function postTest(a, start, end) {
    let n = 0;
    do {
        n = (n + a[start]) | 0;
    } while (++start < end);
    return n;
}

jit.prepare(postTest);
for (let i = 0; i < 16; ++i) postTest(values, 1, 4);
jit.compile(postTest);

// CHECK-FUNCTION: postTest
// CHECK-PASS: refinement removal
// CHECK: [[AFTER:v[0-9]+]]:int32 = Int32Add ([[START:v[0-9]+]], #i32:1)
// CHECK: [[LIMIT:v[0-9]+]]:int32 = Int32Max ([[AFTER]], [[END:v[0-9]+]])
// CHECK: CheckLoopLimit ([[LIMIT]],
// CHECK: CheckNonNegativeInt32 ([[START]])
// CHECK: loop:
// CHECK: LoadElementAt Packed
// CHECK: [[NEXT:v[0-9]+]]:int32 = Int32WrappingAdd ({{v[0-9]+}}, #i32:1)
// CHECK: BranchInt32LessThan ([[NEXT]], [[END]])
// CHECK-COUNT-0: CheckBounds

if (postTest(values, 1, 4) !== 9 || postTest(values, 2, 1) !== 3 || postTest(values, 0, -1) !== 1)
    throw new Error("first iteration");
if (jit.exitSites(postTest).length) throw new Error("unexpected exit");
if (postTest([42], 1, 1) !== 0 || !jit.exitSites(postTest)[0].startsWith("Hoisted@"))
    throw new Error("missing bounds check");

// The load after a conditional runs on every iteration.
function afterBranch(a, mask, n) {
    let sum = 0;
    for (let i = 0; i < n; ++i) {
        if (mask[i]) sum = (sum + 7) | 0;
        sum = (sum + a[i]) | 0;
    }
    return sum;
}

const mask = new Uint8Array([0, 1, 0, 1]);
jit.prepare(afterBranch);
for (let i = 0; i < 16; ++i) afterBranch(values, mask, 4);
jit.compile(afterBranch);
if (afterBranch(values, mask, 4) !== 24 || afterBranch([], mask, 0) !== 0) throw new Error("after branch");
if (jit.exitSites(afterBranch).length) throw new Error("unexpected exit after a branch");

// CHECK-FUNCTION: afterBranch
// CHECK-PASS: refinement removal
// CHECK-COUNT-2: CheckLoopLimit
// CHECK: loop:
// CHECK: BranchInt32LessThan
// CHECK: LoadElementAt TypedArray(Uint8)
// CHECK: LoadElementAt Packed
// CHECK-COUNT-0: CheckBounds
