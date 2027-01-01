#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

"""Has one js write what a script left behind to a file, and another js go on with it."""

import argparse
import os
import re
import subprocess
import tempfile
import unittest

from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

REFUSED = 3


class StateTests(unittest.TestCase):
    js: str

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.directory = Path(directory.name)
        self.file = self.directory / "state"

    def run_js(self, *arguments, **environment):
        return subprocess.run(
            [self.js, "--disable-ansi-colors", *arguments],
            cwd=self.directory,
            env={**os.environ, **environment},
            encoding="utf-8",
            capture_output=True,
            timeout=300,
        )

    def save(self, script, *options):
        result = self.run_js(*options, "--save-state", self.file, "-c", script)
        self.assertEqual((result.returncode, result.stderr), (0, ""))
        return self.file.read_bytes()

    def check(self, script, *expectations):
        """Each expectation is an expression that is true after the script, and has to be in the other js."""
        self.save(f"{script}\n{self.checks_of(expectations)}")
        self.go_on("", *expectations)

    def check_after_load(self, script, *expectations):
        """For expectations that change something, and that come one after the other."""
        self.save(script)
        self.go_on("", *expectations)

    def go_on(self, script, *expectations, output="", options=()):
        """Each expectation is true after the script runs in a js that loaded what was saved last."""
        script = f"{script}\n{self.checks_of(expectations)}"
        result = self.run_js(*options, "--load-state", self.file, "-c", script)
        self.assertEqual((result.returncode, result.stdout.strip(), result.stderr), (0, output, ""))

    def checks_of(self, expectations):
        return "".join(f"if (!({expectation})) throw new Error({expectation!r});\n" for expectation in expectations)

    def check_refused(self, script, *reasons, options=()):
        result = self.run_js(*options, "--save-state", self.file, "-c", script)
        self.assertEqual(result.returncode, REFUSED, result)
        self.assertEqual(result.stderr.splitlines(), [f"Not saved: {reason}" for reason in reasons])
        self.assertFalse(self.file.exists())

    def test_primitive_values(self):
        for value in (
            "undefined",
            "null",
            "true",
            "false",
            "0",
            "-0",
            "1",
            "-1",
            "2 ** 31 - 1",
            "-(2 ** 31)",
            "2 ** 53 + 2",
            "1.5",
            "NaN",
            "-Infinity",
            "5e-324",
            "''",
            "'text'",
            "'caf\\xe9'",
            "'\\u{1f98b}'",
            "'\\ud83e alone'",
            "'in two parts of a rope, '.repeat(20) + 'and the end'",
        ):
            with self.subTest(value=value):
                self.check(
                    f"var ofVar = {value}; let ofLet = {value}; const object = {{ property: {value} }};",
                    f"Object.is(ofVar, {value})",
                    f"Object.is(ofLet, {value})",
                    f"Object.is(object.property, {value})",
                )

    def test_variables(self):
        self.check(
            "var ofVar = 1; let ofLet = 2; const ofConst = 3; assigned = 4; let withoutValue;",
            "ofVar + ofLet + ofConst + assigned === 10",
            "withoutValue === undefined",
            "!Object.getOwnPropertyDescriptor(globalThis, 'ofVar').configurable",
            "Object.getOwnPropertyDescriptor(globalThis, 'assigned').configurable",
            "!('ofLet' in globalThis) && !('ofConst' in globalThis)",
        )
        result = self.run_js("--load-state", self.file, "-c", "ofLet = 5; if (ofLet !== 5) throw 1; ofConst = 6;")
        self.assertIn("TypeError", result.stderr)
        result = self.run_js("--load-state", self.file, "-c", "let ofLet;")
        self.assertIn("SyntaxError", result.stdout + result.stderr)

    def test_variable_that_never_got_its_value(self):
        result = self.run_js("--save-state", self.file, "-c", "let before = 1; let never = null.property;")
        self.assertEqual(result.returncode, 1)
        result = self.run_js("--load-state", self.file, "-c", "print(before); never;")
        self.assertEqual((result.returncode, result.stdout), (1, "1\n"))
        self.assertIn("ReferenceError", result.stderr)

    def test_objects_that_refer_to_each_other(self):
        self.check(
            """
            const first = { name: "first" }, second = { name: "second", first };
            first.second = second;
            first.self = first;
            """,
            "first.self === first && first.second === second && second.first === first",
            "first.second.first.second.name === 'second'",
            "Object.getPrototypeOf(first) === Object.prototype && first.toString() === '[object Object]'",
        )

    def test_order_and_attributes_of_properties(self):
        self.check(
            """
            const object = { z: 1, a: 2, gone: 3, m: 4, "": 5, "with space": 6 };
            delete object.gone;
            Object.defineProperty(object, "hidden", { value: 7, configurable: true });
            Object.defineProperty(object, "constant", { value: 8, enumerable: true });
            object.b = 9;
            """,
            "JSON.stringify(Object.getOwnPropertyNames(object)) ==="
            ' \'["z","a","m","","with space","hidden","constant","b"]\'',
            "JSON.stringify(Object.getOwnPropertyDescriptor(object, 'hidden')) ==="
            ' \'{"value":7,"writable":false,"enumerable":false,"configurable":true}\'',
            "JSON.stringify(Object.getOwnPropertyDescriptor(object, 'constant')) ==="
            ' \'{"value":8,"writable":false,"enumerable":true,"configurable":false}\'',
            "object.z + object.a + object.m + object[''] + object['with space'] + object.b === 27",
        )

    def test_objects_that_cannot_be_extended(self):
        self.check(
            """
            const frozen = Object.freeze({ a: 1 }), sealed = Object.seal({ a: 1 }), open = { a: 1 };
            const closed = Object.preventExtensions({ a: 1 }), empty = Object.freeze({});
            """,
            "Object.isFrozen(frozen) && Object.isFrozen(empty)",
            "Object.isSealed(sealed) && !Object.isFrozen(sealed)",
            "!Object.isExtensible(closed) && !Object.isSealed(closed)",
            "Object.isExtensible(open)",
        )

    def test_prototypes(self):
        self.check(
            """
            const top = { inherited: 1, own: 2, __proto__: null };
            const middle = { __proto__: top, own: 3 };
            const bottom = { __proto__: middle };
            middle.addedLater = 4;
            const likeAnArray = { __proto__: Array.prototype };
            """,
            "Object.getPrototypeOf(top) === null && Object.getPrototypeOf(middle) === top",
            "Object.getPrototypeOf(bottom) === middle && Object.keys(bottom).length === 0",
            "bottom.inherited === 1 && bottom.own === 3 && bottom.addedLater === 4",
            "likeAnArray instanceof Array && !Array.isArray(likeAnArray)",
        )

    def test_many_properties(self):
        self.check(
            """
            const many = {}, inherits = { __proto__: many };
            for (let i = 0; i < 1000; ++i) many[`property${i}`] = i;
            for (let i = 0; i < 1000; i += 3) delete many[`property${i}`];
            """,
            "Object.keys(many).length === 666",
            "Object.keys(many).every(key => many[key] === Number(key.slice(8)) && many[key] % 3 !== 0)",
            "inherits.property998 === 998 && inherits.property999 === undefined",
        )

    def test_many_objects_in_a_chain(self):
        self.check(
            "var list = null; for (let i = 0; i < 100_000; ++i) list = { i, next: list };",
            "(() => { let count = 0; for (let at = list; at; at = at.next) ++count; return count; })() === 100_000",
        )
        self.check(
            """
            var root = { own: 1 }, heir = root;
            for (let i = 0; i < 100_000; ++i) heir = Object.create(heir, { own: { value: i, writable: true } });
            """,
            "root.isPrototypeOf(heir) && heir.own === 99_999",
        )

    def test_arrays(self):
        self.check(
            """
            const array = [1, "two", { three: 3 }], empty = [], nested = [[1, 2], [3, [4]]];
            array.push(array);
            array.named = "property";
            """,
            "Array.isArray(array) && array.length === 4 && array[3] === array && array[2].three === 3",
            "array.named === 'property' && Object.keys(array).join() === '0,1,2,3,named'",
            "empty.length === 0 && nested.flat(2).join() === '1,2,3,4'",
            "Object.getPrototypeOf(array) === Array.prototype && array.map(it => typeof it).length === 4",
        )
        self.go_on("array.push(5);", "array.length === 5 && array.at(-1) === 5")

    def test_arrays_with_holes(self):
        self.check(
            """
            const holes = [, 1, , 3, , ], only = new Array(5), sparse = [], longest = [];
            sparse[4_000_000_000] = "far";
            longest.length = 2 ** 32 - 1;
            """,
            "holes.length === 5 && Object.keys(holes).join() === '1,3' && !(0 in holes)",
            "only.length === 5 && Object.keys(only).length === 0",
            "sparse.length === 4_000_000_001 && Object.keys(sparse).join() === '4000000000'",
            "longest.length === 2 ** 32 - 1",
        )

    def test_attributes_of_elements(self):
        self.check(
            """
            const frozen = Object.freeze([1, 2]), sealed = Object.seal([1, , 3]), one = [1, 2, 3];
            Object.defineProperty(one, 1, { enumerable: false });
            const fixed = Object.defineProperty([1, 2], "length", { writable: false });
            """,
            "Object.isFrozen(frozen) && frozen.join() === '1,2'",
            "Object.isSealed(sealed) && !Object.isFrozen(sealed) && !(1 in sealed)",
            "Object.keys(one).join() === '0,2' && one.join() === '1,2,3'",
            "!Object.getOwnPropertyDescriptor(fixed, 'length').writable && fixed.length === 2",
        )

    def test_elements_of_other_objects(self):
        self.check(
            "const object = { name: 1, 7: 'seven', 3: 'three' }, inherits = { __proto__: object, 0: 'zero' };",
            "Object.keys(object).join() === '3,7,name' && object[7] === 'seven'",
            "inherits[3] === 'three' && inherits[0] === 'zero'",
        )

    def test_symbols(self):
        self.check(
            """
            const own = Symbol("own"), other = Symbol("own"), without = Symbol();
            const shared = Symbol.for("shared"), iterator = Symbol.iterator;
            const object = { [own]: 1, [other]: 2, [shared]: 3, [Symbol.toStringTag]: "Tagged", last: 4 };
            globalThis[shared] = 5;
            """,
            "own.description === 'own' && own !== other && without.description === undefined",
            "shared === Symbol.for('shared') && Symbol.keyFor(own) === undefined && iterator === Symbol.iterator",
            "object[own] === 1 && object[other] === 2 && object[Symbol.for('shared')] === 3",
            "Object.prototype.toString.call(object) === '[object Tagged]' && globalThis[shared] === 5",
            "Reflect.ownKeys(object).indexOf(other) === 2",
        )

    def test_bigints(self):
        self.check(
            "const bigints = [0n, 1n, -1n, 2n ** 64n, -(2n ** 200n) + 1n];",
            "bigints[0] === 0n && bigints[1] === 1n && bigints[2] === -1n",
            "bigints[3] === 2n ** 64n && bigints[4] === -(2n ** 200n) + 1n",
        )

    def test_maps_and_sets(self):
        self.check(
            """
            const key = {}, map = new Map([["text", 1], [key, 2], [NaN, 3], [-0, 4], [2n ** 70n, 5]]);
            map.set(map, map).delete("text");
            map.set("text", 6).own = 7;
            const set = new Set([1, "1", key, Symbol.iterator]);
            const many = new Map(Array.from({ length: 1000 }, (_, i) => [`key${i}`, i]));
            for (let i = 0; i < 1000; i += 2) many.delete(`key${i}`);
            """,
            "map.size === 6 && map.get('text') === 6 && map.get(key) === 2 && map.get(NaN) === 3",
            "map.get(0) === 4 && Object.is([...map.keys()][2], 0) && map.get(2n ** 70n) === 5 && map.get(map) === map",
            "[...map.values()].map(it => typeof it).join() === 'number,number,number,number,object,number'",
            "map.own === 7 && map instanceof Map && Object.prototype.toString.call(map) === '[object Map]'",
            "set.size === 4 && set.has(key) && set.has('1') && [...set][3] === Symbol.iterator",
            "many.size === 500 && many.get('key999') === 999 && !many.has('key998')",
        )

    def test_iterators_go_on_where_they_were(self):
        self.save(
            """
            const map = new Map([[1, "a"], [2, "b"], [3, "c"]]), set = new Set([1, 2, 3]), array = [1, 2, 3];
            const all = [map.entries(), map.keys(), set.values(), set.entries(), array.entries(), "a\\u{1f98b}c"[Symbol.iterator](),
                "a1b2c3".matchAll(/[a-z]/g), new Uint8Array(array).values()];
            for (const it of all) it.next();
            map.delete(1);
            set.delete(2);
            const finished = [].values(), finishedMap = new Map().keys();
            finished.next(), finishedMap.next();
            """
        )
        self.go_on(
            """
            map.set(4, "d"), set.add(4), array.push(4);
            const rest = all.map(it => JSON.stringify([...it]));
            """,
            """rest[0] === '[[2,"b"],[3,"c"],[4,"d"]]' && rest[1] === '[2,3,4]'""",
            "rest[2] === '[3,4]' && rest[3] === '[[3,3],[4,4]]' && rest[4] === '[[1,2],[2,3],[3,4]]'",
            """rest[5] === '["\\u{1f98b}","c"]' && rest[6] === '[["b"],["c"]]' && rest[7] === '[2,3]'""",
            "finished.next().done && finishedMap.next().done",
        )

    def test_objects_of_primitive_values(self):
        self.check(
            """
            const objects = [new Number(-0), new String("text"), new Boolean(false), Object(Symbol.iterator), Object(5n)];
            objects[1].own = 1;
            objects[1][7] = 2;
            const date = new Date(86400000), never = new Date(NaN), raw = JSON.rawJSON("1.0");
            """,
            "Object.is(objects[0].valueOf(), -0) && objects[1].length === 4 && objects[1][1] === 'e'",
            "Object.keys(objects[1]).join() === '0,1,2,3,7,own' && !objects[2].valueOf()",
            "objects[3].valueOf() === Symbol.iterator && objects[4] + 1n === 6n",
            "date.toISOString() === '1970-01-02T00:00:00.000Z' && Number.isNaN(never.getTime())",
            "JSON.isRawJSON(raw) && JSON.stringify([raw]) === '[1.0]' && Object.isFrozen(raw)",
        )

    def test_regular_expressions(self):
        self.check(
            """
            const sticky = /(?<letter>[a-z])/giu, empty = new RegExp(), slash = new RegExp("/", "v");
            sticky.exec("ab");
            sticky.own = 1;
            """,
            "sticky.source === '(?<letter>[a-z])' && sticky.flags === 'giu' && sticky.lastIndex === 1 && sticky.own === 1",
            "new RegExp(sticky, 'y').sticky && sticky instanceof RegExp",
            "empty.source === '(?:)' && slash.source === '\\\\/' && slash.test('/')",
        )
        self.go_on("", "sticky.exec('ab').groups.letter === 'b' && sticky.lastIndex === 2")

    def test_errors(self):
        self.save(
            """
            const errors = [new Error("message", { cause: 1 }), new EvalError(), new RangeError(), new ReferenceError(),
                new SyntaxError(), new TypeError("type"), new URIError()];
            errors.push(new AggregateError(errors, "all"), new SuppressedError(1, 2, "one"));
            errors[1].name = "Mine";
            const stack = errors[0].stack;
            """
        )
        self.go_on(
            "",
            "errors.slice(0, 5).join() === 'Error: message,Mine,RangeError,ReferenceError,SyntaxError'",
            "errors.slice(5).join() === 'TypeError: type,URIError,AggregateError: all,SuppressedError: one'",
            "errors[0].stack === stack && stack.includes('at ') && errors[5].stack.startsWith('TypeError: type')",
            "errors[0].cause === 1 && errors[7].errors.length === 7 && errors[8].error === 1",
            "errors.every(Error.isError) && errors[2] instanceof RangeError",
        )

    def test_proxies(self):
        self.check(
            """
            const target = [1, 2], handler = { get: Reflect.get }, proxy = new Proxy(target, handler);
            const nested = new Proxy(proxy, {}), callable = new Proxy(Math.max, {}), object = { __proto__: proxy };
            handler.has = Math.max;
            let revoked;
            {
                const revocable = Proxy.revocable({}, {});
                revocable.revoke();
                revoked = revocable.proxy;
            }
            """,
            "Array.isArray(nested) && nested.length === 2 && object[1] === 2 && handler.has === Math.max",
            "typeof callable === 'function' && callable(1, 2) === 2 && typeof nested === 'object'",
        )
        self.go_on(
            "handler.get = Array.of; let error; try { revoked.a; } catch (it) { error = it; }",
            "proxy[0][0] === target && proxy[0][1] === '0' && error instanceof TypeError",
        )

    def test_many_proxies_in_each_other(self):
        self.check(
            "var proxy = { own: 1 }; for (let i = 0; i < 10_000; ++i) proxy = new Proxy(proxy, {});",
            "typeof proxy === 'object'",
        )

    def test_buffers_and_their_views(self):
        self.check(
            """
            const buffer = new ArrayBuffer(16), bytes = new Uint8Array(buffer), shorts = new Int16Array(buffer, 4, 3);
            const view = new DataView(buffer, 2, 8), empty = new Float16Array(), shared = new SharedArrayBuffer(4);
            const resizable = new ArrayBuffer(4, { maxByteLength: 64 }), tracking = new Uint32Array(resizable);
            const growable = new SharedArrayBuffer(4, { maxByteLength: 8 }), detached = new ArrayBuffer(4);
            const ofDetached = new Uint8Array(detached), floats = new Float64Array([0.1, NaN]);
            const all = [Uint8ClampedArray, Int8Array, Uint16Array, Int32Array, Float32Array];
            for (const i in all) all[i] = new all[i]([1, 300, -1]);
            const bigints = [new BigInt64Array([-1n]), new BigUint64Array([-1n])];
            bytes.set([1, 2, 3, 4, 5, 6], 2);
            shorts.own = 1;
            new Uint8Array(shared)[1] = 7;
            detached.transfer();
            """,
            "bytes.join() === '0,0,1,2,3,4,5,6,0,0,0,0,0,0,0,0' && bytes.buffer === buffer && shorts.buffer === buffer",
            "shorts.byteOffset === 4 && shorts.length === 3 && shorts[0] === 1027 && shorts.own === 1",
            "view.byteOffset === 2 && view.byteLength === 8 && view.getUint16(0) === 258",
            "empty.length === 0 && empty instanceof Float16Array && new Uint8Array(shared)[1] === 7",
            "resizable.resizable && resizable.maxByteLength === 64 && tracking.length === 1",
            "growable.growable && growable.maxByteLength === 8 && shared instanceof SharedArrayBuffer",
            "detached.detached && ofDetached.length === 0 && floats[0] === 0.1 && floats[1] !== floats[1]",
            "all.map(it => it.join()).join(';') === '1,255,0;1,44,-1;1,300,65535;1,300,-1;1,300,-1'",
            "bigints[0][0] === -1n && bigints[1][0] === 2n ** 64n - 1n && !('1' in bigints[0])",
        )
        self.go_on(
            "bytes[6] = 9; resizable.resize(64); growable.grow(8);",
            "shorts[1] === 1545 && tracking.length === 16 && growable.byteLength === 8",
        )

    def test_typed_arrays_in_compiled_code(self):
        """Code goes by the header of a typed array, whether it was compiled for a loaded one, a new one or other kinds."""
        options = ("--expose-jit-testing",)
        make_arrays = """
            const kinds = [Uint8Array, Uint8ClampedArray, Uint16Array, Uint32Array, BigUint64Array, Int8Array, Int16Array];
            kinds.push(Int32Array, BigInt64Array, Float16Array, Float32Array, Float64Array);
            const makeArrays = () => kinds.map(kind => [
                new kind(4),
                new kind(new ArrayBuffer(40), 8, 4),
                new kind(new ArrayBuffer(32, { maxByteLength: 64 })),
            ]);
        """
        self.save(f"let loaded; {{ {make_arrays} loaded = makeArrays(); }}", *options)
        self.go_on(
            make_arrays
            + """
            const valuesFor = kind => (kind.name.startsWith("Big") ? [7n, -1n, 2n ** 70n + 5n] : [7, -1, 300.7]);
            const canLeaveCode = !jit.enabled || jit.forcesExits || jit.forcesDiscards;
            const check = (name, seen, array, mustBeCompiled = true) => {
                const access = Function("array", "index", "value",
                    "const before = array[index]; array[index] = value; return [before, array[index], jit.inCompiledCode()];");
                jit.prepare(access);
                for (let i = 0; i < 20; ++i) for (const other of seen) access(other, i % 4, other[0]);
                if (jit.compile(access) !== jit.enabled) throw new Error("the function is not compiled");
                const kind = array.constructor, last = array.length - 1;
                const results = valuesFor(kind).map(value => {
                    const expected = [Reflect.get(array, last), new kind([value])[0]];
                    const result = access(array, last, value);
                    if (expected.every((it, i) => Object.is(it, result[i])) && Object.is(Reflect.get(array, last), expected[1]))
                        return result[2];
                    throw new Error(`${kind.name} ${name}: ${result}, not ${expected}`);
                });
                const isCompiled = results.every(it => it);
                if (!isCompiled && mustBeCompiled && !canLeaveCode) throw new Error(`${kind.name} ${name}: not compiled`);
                return isCompiled;
            };
            const fresh = makeArrays();
            kinds.forEach((kind, index) => {
                const next = (index + 1) % kinds.length;
                // NB: Code that saw a resizable buffer makes fewer assumptions, so that is for one place in the code only.
                for (const i of [0, 1, 2]) {
                    const [array, newArray] = [loaded[index][i], fresh[index][i]];
                    check("where a new one was", [newArray], array);
                    check("where it was", [array], array);
                    check("that is new, where a loaded one was", [array], newArray);
                    const isCompiled = check("that is new, where another kind was", [fresh[next][i], newArray], newArray, false);
                    check("where another kind was", [loaded[next][i], array], array, isCompiled);
                }
                const tracking = loaded[index][2];
                for (const size of [64, 16]) {
                    tracking.buffer.resize(size);
                    check(`in ${size} bytes`, [fresh[index][2]], tracking);
                }
            });
            """,
            options=options,
        )

    def test_damage_in_collections_and_buffers(self):
        self.check_damage_everywhere(
            """
            const map = new Map([["a", 1], ["b", 2]]), keys = map.keys(), set = new Set([1, 2]), values = set.values();
            const array = [1, 2].values(), text = ""[Symbol.iterator](), proxy = new Proxy({}, {}), regexp = /a/g;
            const date = new Date(0), error = new TypeError("a");
            """,
            """
            attempt(() => [...map, ...keys, ...set, ...values], () => [...array], () => [...text]);
            attempt(() => proxy.a, () => regexp.exec("aa"), () => date.toISOString(), () => error.stack);
            """,
            every=20,
        )
        self.check_damage_everywhere(
            """
            const buffer = new ArrayBuffer(8), shorts = new Int16Array(buffer, 2, 2), view = new DataView(buffer, 4);
            const resizable = new ArrayBuffer(4, { maxByteLength: 4 }), bytes = new Uint8Array(resizable);
            const text = new String("ab");
            """,
            """
            attempt(() => shorts.fill(1), () => view.setInt32(0, 1), () => bytes.fill(1), () => text + text[1]);
            attempt(() => resizable.resize(2), () => bytes.join(), () => buffer.slice(1));
            """,
            "a view is out of the bounds of its buffer",
            every=20,
        )

    def test_slots_with_impossible_values(self):
        text_iterator = "(() => {{ const iterator = 'abc'[Symbol.iterator](); {} return iterator; }})()"
        for value, similar_value, byte, reason in [
            ("new Map([[3, 0], [4, 0]])", "new Map([[3, 0], [5, 0]])", 6, "a collection has a key twice"),
            ("new Set().values()", "new Set().entries()", 0, "a Set iterator goes through keys"),
            (
                text_iterator.format("iterator.next();"),
                text_iterator.format("iterator.next(); iterator.next();"),
                4,
                "a string iterator is behind the end of its string",
            ),
            (
                "new ArrayBuffer(4, { maxByteLength: 4 })",
                "new ArrayBuffer(4, { maxByteLength: 5 })",
                3,
                "a buffer has an impossible [[ArrayBufferMaxByteLength]]",
            ),
        ]:
            self.check_impossible(value, similar_value, byte, reason)

    def check_impossible(self, value, similar_value, byte, reason):
        """The files of the two values differ in one byte, in place of which `byte` makes it impossible."""
        with self.subTest(value=value, byte=byte):
            content = bytearray(self.save(f"const value = {value};"))
            similar_content = self.save(f"const value = {similar_value};")
            [place] = [place for place, byte in enumerate(content) if byte != similar_content[place]]
            content[place] = byte
            self.check_damaged(content, re.escape(reason))

    def test_external_memory(self):
        """What cells have outside of the heap counts once, so the heap collects when it would for new ones."""

        def collects(*arguments):
            result = self.run_js(*arguments, LIBGC_LOG_LEVEL="1")
            self.assertEqual(result.returncode, 0, result.stderr)
            return "Garbage collection report" in result.stderr

        for make, sizes in [
            ("const value = new ArrayBuffer(8, {{ maxByteLength: {} * 1024 * 1024 }});", (10, 20)),
            ("const value = new Map(); for (let i = 0; i < {}; ++i) value.set(i, i);", (200000, 400000)),
        ]:
            for size, is_enough in zip(sizes, (False, True)):
                with self.subTest(make=make, size=size):
                    script = make.format(size)
                    self.save(script)
                    self.assertEqual(collects("-c", script), is_enough)
                    self.assertEqual(collects("--load-state", self.file, "-c", ""), is_enough)

    def test_built_in_objects_have_names(self):
        self.check(
            "var max = Math.max, all = { prototype: Map.prototype, global: globalThis, name: Math.max.name };",
            "max === Math.max && max(1, 2) === 2",
            "all.prototype === Map.prototype && all.global === globalThis && all.name === 'max'",
        )
        walk = """
            const found = new Set([globalThis]);
            for (const object of found) {
                const values = [Object.getPrototypeOf(object)];
                for (const key of Reflect.ownKeys(object)) {
                    const { value, get, set } = Object.getOwnPropertyDescriptor(object, key);
                    if (key !== "builtIns") values.push(value, get, set);
                }
                for (const value of values) if (value === Object(value)) found.add(value);
            }
        """
        self.save(
            f"globalThis.builtIns = {{}}; {{ {walk} let i = 0; for (const it of found) builtIns[`no${{i++}}`] = it; }}"
        )
        result = self.run_js(
            "--load-state",
            self.file,
            "-c",
            f"{{ {walk} let i = 0; for (const it of found) if (builtIns[`no${{i++}}`] !== it) throw i; print(i > 900); }}",
        )
        self.assertEqual((result.stdout, result.stderr), ("true\n", ""))

    def check_is_saved_as_the_same_file(self, script):
        before = self.save(script)
        again = self.directory / "again"
        result = self.run_js("--load-state", self.file, "--save-state", again)
        self.assertEqual((result.returncode, result.stderr), (0, ""))
        self.assertEqual(again.read_bytes(), before)

    def test_state_that_was_loaded_is_saved_as_the_same_file(self):
        self.check_is_saved_as_the_same_file(
            """
            var a = { text: "text", b: { __proto__: null, max: Math.max } }; a.b.a = a; const c = a.b;
            const frozen = Object.freeze([1, , 2]), changedBack = [1, 2];
            Object.defineProperty(changedBack, 0, { enumerable: false });
            Object.defineProperty(changedBack, 0, { enumerable: true });
            """
        )

    def test_loaded_objects_have_the_same_kind_of_shape(self):
        # NB: A shape that gets too large becomes a dictionary, and so do some of those that lose properties. The file
        #     says whether an object has one, so the other js saves the same file if the objects are of the same kind.
        for count in (1, 100, 127, 128, 129, 200):
            with self.subTest(count=count):
                self.check_is_saved_as_the_same_file(
                    f"""
                    var objects;
                    {{
                        const add = (object, count = {count}) => {{
                            for (let i = 0; i < count; ++i) object[`property${{i}}`] = i;
                            return object;
                        }};
                        const remove = (object, count) => {{
                            for (let i = 0; i < count; ++i) delete object[`property${{i}}`];
                            return object;
                        }};
                        const makeDictionary = object => remove(add(object, 200), 200 - {count});
                        const makePrototype = object => (Object.create(object), object);
                        const makers = [
                            () => ({{}}), () => [1, 2], () => ({{ __proto__: null }}), () => makePrototype({{}}),
                            () => Object.create({{ inherited: 1 }}),
                        ];
                        objects = makers.flatMap(make => [
                            add(make()), makeDictionary(make()), remove(add(make()), {count}),
                            Object.freeze(add(make())), Object.freeze(makeDictionary(make())),
                            makePrototype(makeDictionary(make())), remove(makePrototype(add(make())), 1),
                            Object.setPrototypeOf(makeDictionary(make()), {{}}),
                        ]);
                        for (const object of [add({{}}), makeDictionary({{}})])
                            objects.push(
                                JSON.parse(JSON.stringify(object)), {{ ...object }}, Object.assign({{}}, object),
                                Object.fromEntries(Object.entries(object)), Object.getOwnPropertyDescriptors(object),
                            );
                    }}
                    """
                )

    def test_what_is_not_supported(self):
        for value, place in (
            ("$262", "outer → inner"),
            ("[1, $262]", "outer → inner → [1]"),
            ("{ __proto__: { a: $262 } }", "outer → inner → [[Prototype]] → a"),
            ("{ [Symbol('Symbol.a')]: $262 }", "outer → inner → [Symbol.a]"),
            ("{ [Symbol.iterator]: $262 }", "outer → inner → [@@iterator]"),
        ):
            with self.subTest(value=value):
                # NB: The object of a realm that is not the one of the script.
                value = value.replace("$262", "$262.createRealm()")
                self.check_refused(
                    f"var outer = {{ inner: {value} }};",
                    f"not supported: Dollar262Object (at globalThis → {place})",
                    options=["--use-test262-global"],
                )

    def test_everything_in_the_way_is_reported(self):
        self.check_refused(
            """
            let { global } = $262.createRealm(), both = { first: $262.createRealm(), second: $262.createRealm() };
            Math.max.extra = $262.createRealm();
            Math.sin = global.Math;
            """,
            "not supported: MathObject (at %Math% → sin)",
            "not supported: Dollar262Object ×3 (at %Math.max% → extra)",
            "not supported: Test262GlobalObject (at GlobalEnvironment → global)",
            options=["--use-test262-global"],
        )

    def test_changed_built_in_objects(self):
        self.check(
            """
            Math.PI2 = 6.28;
            delete Math.max;
            Math.min = Math.abs;
            Math.sign.extra = 1;
            Object.defineProperty(Math, "floor", { enumerable: true });
            Number.parseFloat = parseInt;
            Object.defineProperty(Map, Symbol.species, Object.getOwnPropertyDescriptor(Set, Symbol.species));
            delete globalThis.WeakMap;
            WeakSet = { replaced: true };
            Object.freeze(Reflect);
            Object.setPrototypeOf(JSON, null);
            Object.defineProperty(Map.prototype, "size", { get: undefined });
            Object.getPrototypeOf([].values()).extra = 2;
            Array.prototype[Symbol.iterator] = Array.prototype.keys;
            globalThis[3] = "three";
            """,
            "Math.PI2 === 6.28 && !('max' in Math) && Math.min === Math.abs && Math.min(-1) === 1",
            "Math.sign.extra === 1 && Math.sign(-5) === -1",
            "Object.keys(Math).join() === 'floor,PI2' && Math.floor(1.5) === 1",
            "Number.parseFloat === parseInt && parseInt.name === 'parseInt'",
            "Object.getOwnPropertyDescriptor(Map, Symbol.species).get"
            " === Object.getOwnPropertyDescriptor(Set, Symbol.species).get",
            "typeof WeakMap === 'undefined' && WeakSet.replaced",
            "Object.isFrozen(Reflect) && !Object.isFrozen(Math)",
            "Object.getPrototypeOf(JSON) === null && JSON.stringify([1]) === '[1]'",
            "Object.getOwnPropertyDescriptor(Map.prototype, 'size').get === undefined",
            "Object.getPrototypeOf([].values()).extra === 2",
            "[...['a', 'b']].join() === '0,1'",
            "globalThis[3] === 'three'",
        )

    def test_elements_and_length_of_the_prototype_of_arrays(self):
        self.check(
            """
            Array.prototype[3] = "inherited";
            Array.prototype.length = 7;
            Object.defineProperty(Array.prototype, "length", { writable: false });
            """,
            "Array.prototype.length === 7 && [1, 2][3] === 'inherited' && !(4 in Array.prototype)",
            "!Object.getOwnPropertyDescriptor(Array.prototype, 'length').writable",
        )

    def test_order_of_the_properties_of_a_built_in_object(self):
        self.check(
            """
            const before = Object.getOwnPropertyNames(Math);
            const { max } = Math;
            delete Math.max;
            Math.added = 1;
            Math.max = max;
            const after = Object.getOwnPropertyNames(Math);
            """,
            "JSON.stringify(Object.getOwnPropertyNames(Math)) === JSON.stringify(after)",
            "after.slice(-2).join() === 'added,max' && before.length + 1 === after.length && Math.max(1, 2) === 2",
        )
        self.check_after_load(
            """
            const { prototype } = Object.getPrototypeOf(Uint8Array);
            const moved = [[globalThis, "Map"], [Iterator.prototype, "drop"], [prototype, "map"], [Array.prototype, "map"]];
            for (const [object, name] of moved) {
                const descriptor = Object.getOwnPropertyDescriptor(object, name);
                delete object[name];
                Object.defineProperty(object, name, descriptor);
            }
            """,
            "moved.every(([object, name]) => Object.getOwnPropertyNames(object).at(-1) === name)",
            "typeof Temporal.Now.instant() === 'object' && JSON.stringify([Math.sign(-5)]) === '[-1]'",
            "[1, 2].values().some(it => it === 2) && [1, 2].values().reduce((sum, it) => sum + it) === 3",
            "new Uint8Array([1, 2]).every(it => it) && Array.prototype[Symbol.unscopables].flat",
        )

    def test_built_in_functions_that_are_not_in_their_place(self):
        self.check(
            """
            const { max, min } = Math, { get } = Object.getOwnPropertyDescriptor(Map.prototype, "size");
            const has = Map.prototype.has;
            [Math.max, Math.min] = [Math.min, Math.max];
            Object.defineProperty(max, "name", { value: "min" });
            Map.prototype.has = 1;
            Object.defineProperty(Map.prototype, "size", { get: max });
            Set.prototype.add = undefined;
            """,
            "max(1, 2) === 2 && min(1, 2) === 1 && Math.max === min && Math.min === max && max.name === 'min'",
            "get.name === 'get size' && get !== max && Map.prototype.__lookupGetter__('size') === max",
            "has.name === 'has' && Map.prototype.has === 1 && Set.prototype.add === undefined",
        )

    def test_built_in_functions_that_do_not_look_different(self):
        self.check_after_load(
            """
            const TypedArray = Object.getPrototypeOf(Uint8Array);
            const { every } = Iterator.prototype, { map } = TypedArray.prototype;
            const species = Object.getOwnPropertyDescriptor(Map, Symbol.species).get;
            delete Iterator.prototype.every;
            delete TypedArray.prototype.map;
            delete Map[Symbol.species];
            """,
            "every !== Array.prototype.every && every.call([1, 2].values(), it => it < 3)",
            "map !== Array.prototype.map && map.call(new Uint8Array([1]), it => it + 1) instanceof Uint8Array",
            "species !== Object.getOwnPropertyDescriptor(Array, Symbol.species).get && species.call(5) === 5",
        )

    def test_an_object_in_place_of_a_built_in_one(self):
        self.check(
            """
            var Reflect = { mine: 1 };
            Object.defineProperty(Array.prototype, Symbol.unscopables, { value: { __proto__: null, mine: 2 } });
            """,
            "Reflect.mine === 1 && Object.keys(Reflect).length === 1",
            "Object.keys(Array.prototype[Symbol.unscopables]).join() === 'mine'",
        )

    def test_slots_of_the_regexp_constructor(self):
        self.check(
            "/(b)(c)?(d)/.exec('abdx');",
            "RegExp.$1 === 'b' && RegExp.$2 === '' && RegExp.$3 === 'd' && RegExp.$4 === ''",
            "RegExp.input === 'abdx' && RegExp.lastMatch === 'bd' && RegExp.lastParen === 'd'",
            "RegExp.leftContext === 'a' && RegExp.rightContext === 'x'",
        )
        self.check(
            "/(b)/.exec('ab'); new (class extends RegExp {})('b').exec('ab'); RegExp.input = 'c';",
            "RegExp.input === 'c' && RegExp.$1 === '' && RegExp.lastMatch === '' && RegExp.leftContext === ''",
        )

    def test_slots_of_the_console(self):
        self.save(
            """
            console.count(); console.count(); console.count("b"); console.group("g"); console.time("t");
            for (const start = Date.now(); Date.now() < start + 100; );
            """
        )
        result = self.run_js(
            "--load-state",
            self.file,
            "-c",
            "console.count(); console.count('b'); console.groupEnd(); console.timeEnd('t');",
        )
        self.assertRegex(result.stdout, r'^  "default: 3"\n  "b: 2"\n"t: (0\.[1-9]|[1-9]).*"\n$')

    def test_reading_a_built_in_object_does_not_change_it(self):
        size = len(self.save(""))
        content = self.save(
            """
            Array.prototype.map.length + Reflect.ownKeys(Intl.Collator.prototype).length;
            Object.getOwnPropertyDescriptor(Map.prototype, "size");
            [Temporal, Math.max, [].values()];
            """
        )
        self.assertEqual(len(content), size)

    def test_jobs(self):
        for script, what in (
            (
                "const all = new FinalizationRegistry(() => {}); for (let i = 0; i < 10; ++i) all.register({}); gc();",
                "a finalization registry is waiting to be cleaned up",
            ),
            (
                "Atomics.waitAsync(new Int32Array(new SharedArrayBuffer(4)), 0, 0); throw 'before it is notified';",
                "an Atomics.waitAsync() is waiting",
            ),
        ):
            with self.subTest(script=script):
                result = self.run_js("--save-state", self.file, "-c", script)
                self.assertEqual((result.returncode, result.stderr.splitlines()[-1]), (REFUSED, f"Not saved: {what}"))

    def load_damaged(self, content):
        self.file.write_bytes(content)
        return self.run_js("--load-state", self.file, "-c", "print('ran')")

    def check_damaged(self, content, reason):
        result = self.load_damaged(content)
        self.assertEqual((result.returncode, result.stdout), (REFUSED, ""))
        self.assertRegex(result.stderr, f"^Not loaded: the file is damaged: {reason}")

    def test_files_of_the_wrong_length(self):
        content = self.save("var a = { text: 'text' }; let b = { __proto__: a, n: 1.5 };")
        for length in range(0, len(content), 9):
            with self.subTest(length=length):
                self.check_damaged(content[:length], "")
        self.check_damaged(content + b"\0", "more bytes follow")

    def test_names_that_no_property_has(self):
        content = self.save("const array = [1, 2]; array.Length = 1;")
        self.check_damaged(content.replace(b"Length", b"length"), "an array has a second length")
        content = self.save("const object = { One: 1 };")
        self.check_damaged(content.replace(b"One", b"123"), "the name of a property is an array index")

    def check_damage_everywhere(self, script, use, *reasons, every=1):
        """
        Loading a file with another byte somewhere refuses it or gives something. That can be impossible, and then ends the
        process when `use` comes to it, but only with a message. One of `every` bytes is tried, and more if no file was
        refused for one of the reasons.
        """
        content = self.save(script) if isinstance(script, str) else script()
        # NB: The damage can be in the name of a variable, or in the prototype of an object.
        use_everything = f"""
            print("loaded");
            gc();
            const seen = new Set();
            const visit = value => {{
                if (value !== Object(value) || seen.has(value)) return;
                seen.add(value);
                for (const key of Reflect.ownKeys(value)) visit(Object.getOwnPropertyDescriptor(value, key)?.value);
                visit(Object.getPrototypeOf(value));
            }};
            const attempt = (...uses) => {{ for (const use of uses) try {{ visit(use()); }} catch {{ }} }};
            visit({{ ...globalThis }});
            {use}
            gc();
        """

        def load(variant):
            place, change = variant
            damaged = bytearray(content)
            damaged[place] = (damaged[place] + change) % 256
            file = self.directory / f"{place}{change:+}"
            file.write_bytes(damaged)
            return variant, self.run_js("--load-state", file, "-c", use_everything)

        _, undamaged = load((0, 0))
        self.assertIn("loaded", undamaged.stdout, undamaged.stderr)

        # NB: What comes before the kinds of cells is mostly text, such as sources. Names that are close to each other
        #     after that are those of fields. They and what is between them say how to read the file, and are only
        #     compared with what this js expects.
        kinds = content.index(b"BuiltIn")
        names = [name.span() for name in re.finditer(rb"[ -~]{4,}", content) if name.start() >= kinds]
        gaps = zip([0, *(end for _, end in names)], [*(start for start, _ in names), len(content)])
        places = [place for start, end in gaps if end - start >= 6 for place in range(start, end)]
        missing_reasons = {f"Not loaded: the file is damaged: {reason}" for reason in reasons}
        with ThreadPoolExecutor(os.cpu_count()) as pool:
            for start in range(every):
                variants = [(place, change) for place in places[start::every] for change in (-1, 1)]
                for variant, result in pool.map(load, variants):
                    with self.subTest(variant=variant):
                        if result.returncode == REFUSED:
                            self.assertEqual(result.stdout, "")
                            self.assertRegex(result.stderr, "^Not loaded: ")
                        elif "loaded" in result.stdout and re.search("panicked at|VERIFICATION FAILED", result.stderr):
                            continue
                        elif result.returncode == 0:
                            self.assertIn("loaded", result.stdout, result.stderr)
                        else:
                            # NB: What is another value now can make the script throw.
                            self.assertEqual(result.returncode, 1, result.stderr)
                    missing_reasons -= {line.split(" (at ")[0] for line in result.stderr.splitlines()}
                if not missing_reasons:
                    break
        self.assertEqual(missing_reasons, set(), "no file was refused for these reasons")

    def test_damage(self):
        # NB: The change of a byte by one turns the number of a thing into that of the next.
        self.check_damage_everywhere(
            """
            var a = { text: 'text' }; let b = { __proto__: a, n: 1.5 }, c = 1; var max = Math.max;
            a.list = [1, 2, , 1n]; a[Symbol.iterator] = Symbol.for("s"); delete Math.min; a.g = b;
            """,
            "attempt(() => a.list.push(1), () => a.text + b.n + a.list[3], () => max(c, 2), () => { a.n = b.n = c; });",
            "an object inherits from itself",
            "a reference is out of bounds",
            "a choice is out of bounds",
            "a name is out of bounds",
            "a property has unknown attributes",
            "an object has a property twice",
            "two variables have the same name",
            "the elements of an object are out of order",
            "an array is shorter than its elements",
            every=5,
        )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("js", type=os.path.abspath)
    arguments, rest = parser.parse_known_args()
    StateTests.js = arguments.js
    unittest.main(argv=[__file__, *rest])
