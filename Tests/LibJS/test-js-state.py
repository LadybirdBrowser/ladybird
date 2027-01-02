#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

"""Has one js write what a script left behind to a file, and another js go on with it."""

import argparse
import json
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

    def check_lookalikes(self, make, *names):
        """
        `make` gives objects, each with a function that makes the ordinary object that a lookalike starts as, and the
        names that it takes over, before or after loading. What a place in the code found in one object must not be taken
        for a property of another.
        """
        self.save(
            f"""
            const copyProperties = ([object, , names], lookalike) => {{
                for (const name of names)
                    Object.defineProperty(lookalike, name, Object.getOwnPropertyDescriptor(object, name));
            }};
            const makeSamples = async () => {{
                const samples = await ({make})();
                return samples.map(sample => {{
                    const [lookalike, unfinished] = [sample[1](), sample[1]()];
                    copyProperties(sample, lookalike);
                    return {{ objects: [sample[0], lookalike, unfinished], finish: () => copyProperties(sample, unfinished) }};
                }});
            }};
            let samples;
            makeSamples().then(made => {{ samples = made; }});
            """
        )
        script = f"""
            const names = {json.dumps(names)};
            const resultOf = read => {{ try {{ return read(); }} catch (error) {{ return error.constructor; }} }};
            makeSamples().then(newSamples => samples.forEach((sample, index) => {{
                sample.finish();
                newSamples[index].finish();
                const objects = [...sample.objects, ...newSamples[index].objects];
                for (const first of objects) for (const second of objects) for (const name of names) {{
                    const key = JSON.stringify(name);
                    const byName = Function("object", `return object[${{key}}]`);
                    const byKey = Function("object", "key", "return object[key]");
                    for (const object of [first, first, first, second, first, second]) {{
                        const expected = resultOf(() => Reflect.get(object, name));
                        const results = [() => byName(object), () => byKey(object, name)].map(resultOf);
                        if (results.every(result => Object.is(result, expected))) continue;
                        throw new Error(`${{key}} of ${{index}}: ${{objects.indexOf(first)}}, ${{objects.indexOf(second)}}`);
                    }}
                }}
            }})).then(() => print(true), error => print(error));
        """
        for jit in ("off", "on,warmup=0,threshold=0,sync", "on,warmup=0,threshold=2,sync"):
            with self.subTest(jit=jit):
                result = self.run_js("--load-state", self.file, "-c", script, LIBJS_JIT=jit)
                self.assertEqual((result.returncode, result.stdout.strip(), result.stderr), (0, "true", ""))

    def check_goes_on(self, script, rest):
        """The rest has the same output, whether it is in the same js as the script or in one that loaded its state."""
        rest = f"(async () => {{ for (let i = 0; i < 50; ++i) await 0;\n{rest}\n}})();"
        expected = self.run_js("-c", f"{script}\n{rest}")
        self.assertEqual((expected.returncode, expected.stderr), (0, ""))
        self.assertNotEqual(expected.stdout, "")
        self.save(script)
        self.go_on(rest, output=expected.stdout.strip())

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

    def test_bound_functions(self):
        self.check(
            """
            const list = [], none = Math.max.bind(), one = Array.prototype.push.bind(list, 1);
            const several = Array.of.bind(null, 1, "two", list), nested = several.bind(null, 4), map = Map.bind(null, [[1, 2]]);
            none.own = 1;
            """,
            "none(1, 2) === 2 && none.name === 'bound max' && none.length === 2 && none.own === 1",
            "several(5)[2] === list && nested(5).length === 5 && nested.name === 'bound bound of'",
            "new map().get(1) === 2 && typeof none === 'function' && !('prototype' in none)",
        )
        self.go_on("one(2);", "list.join() === '1,2'")

    def test_many_bound_functions_in_each_other(self):
        self.check(
            """
            var bound = () => 2;
            for (let i = 0; i < 10_000; ++i) Object.defineProperty((bound = bound.bind()), "name", { value: "" });
            """,
            "bound() === 2",
        )

    def test_weak_collections(self):
        self.check(
            """
            const key = { weak: 1 }, symbol = Symbol("key"), chain = new WeakMap(), keys = new WeakSet([key, symbol]);
            const map = new WeakMap([[key, { next: "value" }], [Math, 1], [Symbol.iterator, 2], [symbol, 3]]);
            chain.set(map.get(key), key).set(key, chain);
            const target = new WeakRef(key), builtIn = new WeakRef(Array), ofSymbol = new WeakRef(symbol);
            keys.add(Reflect);
            """,
            "map.get(key).next === 'value' && map.get(Math) === 1 && map.get(Symbol.iterator) === 2",
            "map.get(symbol) === 3 && chain.get(map.get(key)) === key && chain.get(key) === chain",
            "keys.has(key) && keys.has(symbol) && keys.has(Reflect) && !keys.has(map)",
            "target.deref() === key && builtIn.deref() === Array && ofSymbol.deref() === symbol",
        )

    def test_a_long_chain_of_weak_references(self):
        self.check_after_load(
            """
            const first = {}, links = new WeakMap();
            for (let i = 0, last = first; i < 50_000; ++i) {
                const next = {};
                links.set(last, next);
                last = next;
            }
            """,
            "(() => { let count = -1; for (let at = first; at; at = links.get(at)) ++count; return count; })() === 50_000",
        )

    def test_what_only_weak_references_lead_to(self):
        self.check(
            """
            const log = [], registry = new FinalizationRegistry(Array.prototype.push.bind(log)), kept = {}, token = {};
            registry.register(kept, "kept", token);
            let gone;
            {
                const lost = { name: "garbage" }, map = new WeakMap([[lost, "garbage"]]), set = new WeakSet([lost]);
                gone = [new WeakRef(lost), map, set, new WeakMap([[{}, lost]])];
                registry.register(lost, "lost");
            }
            """,
            "log.length === 0 && gone[1] instanceof WeakMap",
        )
        self.assertFalse(b"garbage" in self.file.read_bytes())
        self.go_on("const undefinedNow = gone[0].deref();", "undefinedNow === undefined")
        # NB: What only weak references led to is garbage in the other js, so it cleans up after it.
        result = self.run_js("--load-state", self.file, "--save-state", self.file)
        self.assertEqual(result.stderr, "Not saved: a finalization registry is waiting to be cleaned up\n")
        result = self.run_js("--load-state", self.file, "--save-state", self.file, "--as-module", "-c", ";")
        self.assertEqual((result.returncode, result.stderr), (0, ""))
        self.go_on("const removed = registry.unregister(token);", "log.join() === 'lost' && removed")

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

    def test_revoked_proxies(self):
        self.check_after_load(
            """
            const object = Proxy.revocable({}, {});
            const callable = Proxy.revocable(Math.max, {});
            const constructor = Proxy.revocable(Object, {});
            const handler = { apply: () => 42, construct: () => ({ value: 1 }) };
            const outer = new Proxy(callable.proxy, handler);
            const outerConstructor = new Proxy(constructor.proxy, handler);
            object.revoke();
            callable.revoke();
            constructor.revoke();
            """,
            "typeof object.proxy === 'object' && object.revoke() === undefined",
            "typeof callable.proxy === 'function' && outer() === 42",
            "(() => { try { new outer(); } catch (error) { return error instanceof TypeError; } })()",
            "new outerConstructor().value === 1",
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

    def test_ordinary_objects_that_look_like_others(self):
        self.check_lookalikes(
            """
            () => {
                class Text extends String {}
                class Bytes extends Uint8Array {}
                class List extends Array {}
                for (const { prototype } of [Text, Bytes, List]) Object.assign(prototype, { "1.5": 1, "-1": 2, NaN: 3 });
                Object.setPrototypeOf(List.prototype, { __proto__: null, length: 4 });
                const proxy = new Proxy({}, { get: () => "trap" });
                return [
                    [new String("ab"), () => Object.create(String.prototype), ["length"]],
                    [new Text("ab"), () => Object.create(Text.prototype), ["length"]],
                    [new Uint8Array(2), () => Object.create(Uint8Array.prototype), []],
                    [new Bytes(2), () => Object.create(Bytes.prototype), []],
                    [[1, 2], () => Object.create(Array.prototype), []],
                    [new List(1, 2), () => Object.create(List.prototype), []],
                    [proxy, () => Object.create(null), []], [proxy, () => ({}), []],
                ];
            }
            """,
            *("length", "toString", "0", "1", "1.5", "-1", "NaN", "missing"),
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

    def test_functions_share_their_variables(self):
        self.check_after_load(
            """
            let calls = 0;
            function count() { return ++calls; }
            count();
            const counter = () => {
                let value = 1;
                return { add: amount => (value += amount), again: () => () => value * calls };
            };
            const [one, other] = [counter(), counter()];
            one.add(4);
            const later = one.again();
            """,
            "count() === 2 && calls === 2",
            "later() === 10 && one.add(1) === 6 && later() === 12",
            "other.add(0) === 1 && counter().add(1) === 2",
            "count.name === 'count' && count.toString() === 'function count() { return ++calls; }'",
        )

    def test_properties_that_functions_make_late(self):
        self.check_after_load(
            """
            function untouched(a, b) {}
            function touched(a, b) {}
            touched.prototype.own = 1;
            const renamed = function (a) {};
            Object.defineProperty(renamed, "name", { value: "another" });
            delete renamed.length;
            touched.extra = [touched];
            """,
            "Object.getOwnPropertyNames(untouched).join() === 'length,name,arguments,caller,prototype'"
            " || Object.getOwnPropertyNames(untouched).join() === 'length,name,prototype'",
            "untouched.length === 2 && untouched.prototype.constructor === untouched",
            "new touched().own === 1 && touched.extra[0] === touched",
            "renamed.name === 'another' && !Object.hasOwn(renamed, 'length')",
        )

    def test_functions_with_many_properties(self):
        # NB: Functions that make their own properties late can have more properties than other objects without a
        #     dictionary shape.
        for function in ("function (a) {}", "a => a", "class { static #field = 1 }", "async a => a", "function* () {}"):
            with self.subTest(function=function):
                self.check_is_saved_as_the_same_file(
                    f"""
                    const looks = [
                        f => f, f => f.name, f => f.prototype, f => Reflect.ownKeys(f), f => delete f.property0,
                        f => Object.freeze(f),
                    ];
                    const counts = [1, 124, 125, 126, 127, 128, 129, 130, 131, 200];
                    const makeFunctions = () => counts.flatMap(count => looks.map(look => {{
                        const f = {function};
                        for (let i = 0; i < count; ++i) f[`property${{i}}`] = i;
                        look(f);
                        return f;
                    }}));
                    const functions = makeFunctions(), others = makeFunctions().map(Object.getOwnPropertyDescriptors);
                    """
                )
                self.go_on(
                    "",
                    "functions.every((f, i) => Reflect.ownKeys(f).join() === Reflect.ownKeys(others[i]).join())",
                    "functions.every(f => Object.keys(f).every(key => key === `property${f[key]}`))",
                    "functions.every(f => !Object.hasOwn(f.prototype ?? {}, 'constructor') || f.prototype.constructor === f)",
                )

    def test_kinds_of_functions(self):
        self.check_after_load(
            """
            function* generator() { yield* [1, 2]; }
            async function waiting() {}
            async function* both() {}
            const object = { method() { return super.toString === Object.prototype.toString; }, get x() { return 3; } };
            const made = new Function("a", "b = 2", "return () => a + b");
            const remade = made(5);
            """,
            "[...generator()].join() === '1,2'",
            "Object.getPrototypeOf(waiting) === Object.getPrototypeOf(async () => {})",
            "generator().__proto__ === generator.prototype && !Object.hasOwn(generator.prototype, 'constructor')",
            "Object.getPrototypeOf(both.prototype) === Object.getPrototypeOf(async function* () {}.prototype)",
            "object.method() && object.x === 3",
            "remade() === 7 && made(1, 1)() === 2 && made.toString().startsWith('function anonymous(a,b = 2')",
        )

    def test_variables_of_direct_evals(self):
        self.check_after_load(
            """
            const inEval = (function () {
                eval("var added = 5; var gone = 6; function next() { return added++; } delete gone;");
                return { next, hasGone: () => typeof gone };
            })();
            inEval.next();
            const strict = (() => { "use strict"; return eval("var own = 1; () => own++"); })();
            strict();
            const indirect = (0, eval)("let hidden = 4; () => hidden++");
            """,
            "inEval.next() === 6 && inEval.hasGone() === 'undefined'",
            "strict() === 2 && typeof own === 'undefined'",
            "indirect() === 4 && indirect() === 5 && typeof hidden === 'undefined'",
        )

    def test_variables_that_evals_add(self):
        self.check_after_load(
            """
            const added = (() => { eval("var gone = 1"); return { run: text => eval(text), read: () => typeof gone }; })();
            var name = "global";
            const make = text => { eval(text); return () => name; };
            const [readGlobal, readLocal] = [make(""), make("var name = 'local'")];
            """,
            "added.read() === 'number' && added.run('delete gone') && added.read() === 'undefined'",
            # NB: What a function found out about a variable when it ran can be wrong the next time.
            "readGlobal() === 'global' && readGlobal() === 'global'",
            "readLocal() === 'local' && readLocal() === 'local'",
        )

    def test_what_direct_evals_may_use(self):
        self.check_after_load(
            """
            class Base { hi() { return "hi"; } }
            class Derived extends Base {
                field = eval("() => typeof new.target");
                constructor() { super(); this.target = eval("() => new.target"); }
                say() { return eval("() => super.hi()"); }
            }
            const derived = new Derived(), say = derived.say();
            const readThis = (() => { "use strict"; return eval("(function () { return this; })"); })();
            """,
            "say() === 'hi' && derived.target() === Derived && derived.field() === 'undefined'",
            "readThis() === undefined",
        )

    def test_variables_that_come_from_objects(self):
        self.check_after_load(
            """
            const scope = { value: 1 };
            let read;
            with (scope) read = () => value++;
            read();
            """,
            "read() === 2 && scope.value === 3",
        )

    def test_variables_without_a_value_yet(self):
        self.save(
            """
            const early = () => late;
            function fails() { try { early(); return false; } catch (error) { return error instanceof ReferenceError; } }
            const inner = (() => { const read = () => never; return read; let never = 1; })();
            """
        )
        self.go_on(
            "let innerFails = false; try { inner(); } catch (error) { innerFails = error instanceof ReferenceError; }",
            "innerFails",
        )

    def test_arguments_of_functions(self):
        self.check_after_load(
            """
            function mapped(a, b, c) {
                delete arguments[1];
                return { all: arguments, a: () => a, setA: value => (a = value), b: () => b, c: () => c };
            }
            const call = mapped(1, 2, 3, 4);
            call.setA(10);
            const strict = (function () { "use strict"; return arguments; })(1, 2);
            """,
            "call.all.length === 4 && call.all[0] === 10 && !(1 in call.all) && call.all[3] === 4",
            "(call.all[0] = 11) && call.a() === 11",
            "(call.all[1] = 12) && call.b() === 2",
            "(call.all[2] = 13) && call.c() === 13",
            "call.all.callee === mapped && Object.prototype.toString.call(call.all) === '[object Arguments]'",
            "strict.length === 2 && [...strict].join() === '1,2'",
        )

    def test_classes(self):
        self.check_after_load(
            """
            class Base {
                static made = 0;
                static #secret = 7;
                #own = 1;
                field = this.#own + 1;
                get own() { return this.#own; }
                set own(value) { this.#own = value; }
                #method() { return 9; }
                callMethod() { return this.#method(); }
                get #twice() { return this.#own * 2; }
                set #twice(value) { this.#own = value / 2; }
                static get #readOnly() { return 8; }
                addTwo() { this.#twice += 4; return this.#twice; }
                static readOnly() { return Base.#readOnly; }
                static is(object) { return #own in object; }
                static reveal() { return Base.#secret; }
            }
            class Derived extends Base {
                ["computed"] = 3;
                constructor() { super(); Base.made++; }
                get own() { return super.own * 10; }
            }
            const base = new Base();
            base.own = 5;
            const derived = new Derived();
            const nested = new (class { #x = 1; make() { const outer = this; return class { read() { return outer.#x; } }; } })();
            const Inner = nested.make();
            """,
            "base.own === 5 && base.field === 2 && base.callMethod() === 9",
            "derived.own === 10 && derived.computed === 3 && derived instanceof Base",
            "new Derived().computed === 3 && Base.made === 2",
            "Base.is(base) && Base.is(new Derived()) && !Base.is({}) && Base.reveal() === 7",
            "(base.own = 6) && base.own === 6 && derived.own === 10",
            "base.addTwo() === 16 && new Base().addTwo() === 6 && Base.readOnly() === 8",
            "new Inner().read() === 1",
            "Base.toString().startsWith('class Base {')",
            "(() => { try { Base(); } catch (error) { return error instanceof TypeError; } })()",
        )

    def test_functions_from_before_super(self):
        self.check_after_load(
            """
            const early = [];
            class Derived extends Object { constructor() { early.push(() => this, () => super()); throw 1; } }
            try { new Derived(); } catch {}
            const fails = () => { try { early[0](); } catch (error) { return error instanceof ReferenceError; } };
            """,
            "fails() && early[1]() === early[0]() && early[0]() instanceof Derived",
        )

    def test_functions_that_are_no_constructors(self):
        self.check_after_load(
            """
            const { get } = Object.getOwnPropertyDescriptor({ get x() { return 1; } }, "x");
            const functions = [{ method() {} }.method, class { static method() {} }.method, get, () => {}];
            const isConstructor = value => {
                try { Reflect.construct(Object, [], value); return true; } catch { return false; }
            };
            """,
            "!functions.some(isConstructor) && isConstructor(class {}) && isConstructor(function () {})",
        )

    def test_names_that_functions_get_when_they_are_made(self):
        self.check_after_load(
            """
            const key = "dynamic", named = { [key + 1]() { return new Error().stack; } };
            const Fields = class { [key] = () => 1; #own = () => 2; own() { return this.#own.name; } };
            """,
            "named.dynamic1.name === 'dynamic1' && named.dynamic1().includes('at dynamic1')",
            "new Fields().dynamic.name === 'dynamic' && new Fields().own() === '#own'",
        )

    def test_template_objects_stay_the_same(self):
        self.check_after_load(
            """
            const same = strings => strings;
            const tags = () => [same`a${1}b`, () => same`c${2}\\n`];
            const [outer, makeInner] = tags();
            const inner = makeInner();
            const nested = () => () => same`deep`;
            const deep = nested()();
            """,
            "tags()[0] === outer && makeInner() === inner && tags()[1]() === inner",
            "nested()() === deep",
            "Object.isFrozen(inner) && inner.raw.join() === 'c,\\\\n'",
        )

    def test_functions_of_deep_sources(self):
        depth = 200
        self.check_after_load(
            f"const deepest = ({'() => ' * depth} 5);",
            f"deepest{'()' * depth} === 5",
        )

    def test_a_function_in_far_too_many_others(self):
        def number(value):
            return bytes([value]) if value < 128 else bytes([value % 128 + 128]) + number(value // 128)

        content = self.save("function f() {}")
        # NB: This part starts with the realm. The last of its cells is the function: its source, how many others it is
        #     in, and its number. Then there are no cells of any of the other kinds.
        start = content.index(b"\x01\x01\0\0\0\x01")
        end = start + content[start - 1]
        part, rest = content[start:end], content[end:]
        function = part.rindex(1) + 1
        others = number(500_000) + bytes(500_000)
        part = part[: function + 1] + others + number(100) + part[function + 3 :]
        damaged = content[: start - 1] + number(len(part)) + part + rest
        self.check_damaged(damaged, "a source has no such function")

    def test_ordinary_objects_that_look_like_functions_and_arguments(self):
        self.check_lookalikes(
            """
            () => {
                const withoutName = made => { delete made.name; return made; };
                const entries = [
                    [function late() {}, []], [function early() {}, ["length", "name", "prototype"]],
                    [() => {}, []], [async function late() {}, []], [async () => {}, ["length", "name"]],
                    [function* early() {}, ["length", "name", "prototype"]],
                    [withoutName(function* () {}), ["length", "prototype"]],
                    [async function* early() {}, ["length", "name", "prototype"]],
                    [(function () {}).bind(), ["length", "name"]], [withoutName((() => {}).bind()), ["length"]],
                    [class { static own = 1; }, ["length", "name", "prototype", "own"]],
                    [(function (a) { return arguments; })(1), ["length", Symbol.iterator, "callee"]],
                    [(function (a) { "use strict"; return arguments; })(1), ["length", Symbol.iterator]],
                ];
                return entries.map(([made, names]) => [made, () => Object.create(Object.getPrototypeOf(made)), names]);
            }
            """,
            *("length", "name", "prototype", "0", "own", "toString", "missing"),
        )

    def test_damage_in_functions(self):
        self.check_damage_everywhere(
            """
            let shared = 1;
            const closure = ((a, b) => () => a + b + shared)(2, 3);
            function mapped(a) { return [arguments, () => a]; }
            const call = mapped(1);
            class Base { #own = 1; static is(object) { return #own in object; } }
            const base = new Base();
            const made = new Function("return () => 1");
            const inEval = (() => { eval("var added = 1"); return () => added; })();
            const tag = (strings => strings)`a`;
            """,
            """
            attempt(() => closure(), () => call[1](), () => (call[0][0] = 2), () => call[1](), () => inEval());
            attempt(() => Base.is(base), () => new Base(), () => made()(), () => mapped(1)[1](), () => tag.raw);
            """,
            every=20,
        )
        self.check_damage_everywhere(
            "function* generator() {} Object.preventExtensions(generator);",
            "attempt(() => generator().next());",
            "a function has properties that it can't make lazily",
        )

    def test_promises(self):
        self.save(
            """
            const log = [];
            let settle = {};
            const waiting = new Promise((resolve, reject) => (settle = { resolve, reject }));
            waiting.then(value => log.push("first " + value));
            const next = waiting.then(value => value + 1).finally(() => log.push("finally"));
            next.then(value => log.push("next " + value));
            waiting.then(undefined, () => log.push("never"));
            const [fulfilled, rejected] = [Promise.resolve("kept"), Promise.reject("reason")];
            rejected.catch(() => {});
            const extra = Object.assign(Promise.resolve(), { own: 1 });
            """
        )
        self.go_on(
            """
            settle.resolve(1);
            settle.resolve(2);
            settle.reject(3);
            fulfilled.then(value => log.push(value));
            rejected.catch(reason => log.push(reason));
            Promise.resolve().then(() => {}).then(() => {}).then(() => {}).then(() => {}).then(() => {}).then(() => {
                    print(log.join());
            });
            """,
            "log.length === 0 && extra.own === 1 && extra instanceof Promise",
            "settle.resolve.length === 1 && settle.resolve.name === ''",
            output='"first 1,kept,reason,finally,next 2"',
        )

    def test_promises_that_are_settled_later(self):
        self.save(
            """
            let settle, settleInner, reject;
            new Promise(resolve => { settle = resolve; }).then(print);
            settle(new Promise(resolve => { settleInner = resolve; }));
            new Promise((_, rejectPromise) => { reject = rejectPromise; });
            """
        )
        self.go_on("settle(2); settleInner(1);", output="1")
        result = self.run_js("--load-state", self.file, "-c", "reject('nobody waits for it');")
        self.assertIn("nobody waits for it", result.stdout + result.stderr)

    def test_promises_that_wait_for_others(self):
        self.save(
            """
            const results = {};
            const settle = [];
            const all = new Array(5).fill().map((_, index) => new Promise((resolve, reject) => {
                settle[index] = index === 1 ? reject : resolve;
            }));
            Promise.all([all[0], all[2]]).then(values => (results.all = values.join()));
            Promise.allSettled([all[0], all[1]]).then(values => (results.settled = values.map(it => it.status).join()));
            Promise.any([all[1], all[3]]).then(value => (results.any = value));
            Promise.any([all[1]]).catch(error => (results.none = error.errors.join()));
            Promise.race([all[3], all[4]]).then(value => (results.race = value));
            class Own extends Promise {}
            const own = Own.resolve(all[4]).then(value => value);
            settle[0]("a");
            """
        )
        self.go_on(
            """
            settle.slice(1).forEach((settle, index) => settle("bcde"[index]));
            let last = Promise.resolve();
            for (let i = 0; i < 20; i++) last = last.then(() => {});
            last.then(() => print(Object.keys(results).sort().map(key => `${key}: ${results[key]}`).join("; ")));
            """,
            "own instanceof Own",
            output='"all: a,c; any: d; none: b; race: d; settled: fulfilled,rejected"',
        )

    def test_combinators_at_every_step(self):
        """
        Each combinator is saved after 0, 1, 2... of the steps that settle its elements, and the others follow after
        loading. Only a reaction has the function for an element, or only script has it, or both have it.
        """
        self.save(
            """
            class Own extends Promise { static resolve(value) { return value; } }
            const describe = values => [values].flat().map(it => it.status ? `${it.status} ${it.value ?? it.reason}` : it);
            const makeCase = name => {
                const [settle, handlers, results] = [[], [], []];
                const waiting = index => new Promise((...functions) => { settle[index] = functions; });
                const ofScript = index => ({ then(...functions) { handlers[index] = functions; } });
                const ofBoth = index => ({
                    then(...functions) { handlers[index] = functions; waiting(index).then(...functions); },
                });
                const combine = (group, constructor, elements) => constructor[name](elements).then(
                    value => { results[group] = `fulfilled: ${describe(value)}`; },
                    reason => { results[group] = `rejected: ${describe(reason.errors ?? reason)}`; },
                );
                combine(0, Promise, [waiting(0), waiting(1), waiting(2)]);
                combine(1, Own, [ofScript(3), ofScript(4), ofScript(5)]);
                const { resolve } = Promise;
                Promise.resolve = value => value;
                combine(2, Promise, [waiting(6), ofScript(7), ofBoth(8), ofBoth(9)]);
                Promise.resolve = resolve;
                const [pass, decide] = name === "any" ? [1, 0] : [0, 1];
                const steps = [
                    () => settle[0][pass]("a"),
                    () => handlers[3][pass]("b"),
                    () => handlers[3][pass]("late"),
                    () => handlers[8][pass]("c"),
                    () => settle[8][pass]("late"),
                    () => settle[1][pass]("d"),
                    () => handlers[4][decide]("e"),
                    () => handlers[4][pass]("late"),
                    () => settle[9][pass]("f"),
                    () => handlers[9][pass]("late"),
                    () => settle[6][pass]("g"),
                    () => settle[2][pass]("h"),
                    () => handlers[5][pass]("i"),
                    () => handlers[7][pass]("j"),
                    () => handlers[7][decide]("late"),
                ];
                return { results, steps };
            };
            const run = async steps => {
                for (const step of steps) {
                    step();
                    for (let i = 0; i < 10; ++i) await 0;
                }
            };
            const cases = [];
            const makeCases = async name => {
                for (let count = 0; count <= makeCase(name).steps.length; ++count) {
                    const { results, steps } = makeCase(name);
                    await run(steps.splice(0, count));
                    cases.push({ name, results, steps });
                }
            };
            ["all", "allSettled", "any", "race"].forEach(makeCases);
            """
        )
        self.go_on(
            """
            const report = async () => {
                for (const { steps } of cases) await run(steps);
                for (const [name, casesOfName] of Map.groupBy(cases, ({ name }) => name)) {
                    const results = new Set(casesOfName.map(({ results }) => results.join("; ")));
                    print([name, casesOfName.length, ...results].join(" | "));
                }
            };
            report();
            """,
            output="\n".join(
                (
                    '"all | 16 | fulfilled: a,d,h; rejected: e; fulfilled: g,j,c,f"',
                    '"allSettled | 16 | fulfilled: fulfilled a,fulfilled d,fulfilled h;'
                    " fulfilled: fulfilled b,rejected e,fulfilled i;"
                    ' fulfilled: fulfilled g,fulfilled j,fulfilled c,fulfilled f"',
                    '"any | 16 | rejected: a,d,h; fulfilled: e; rejected: g,j,c,f"',
                    '"race | 16 | fulfilled: a; fulfilled: b; fulfilled: c"',
                )
            ),
        )

    def test_functions_that_script_and_a_promise_have(self):
        script = """
            const made = [];
            class Own extends Promise {
                constructor(executor) {
                    super((...functions) => { made.push(functions); executor(...functions); });
                }
                static resolve(value) { return value; }
            }
            const handlers = [];
            Own.race([1, 2].map(() => ({ then(...functions) { handlers.push(functions); } })));
            const [resolveRace, rejectRace] = made.at(-1);

            // The capability of a reaction has the functions that script has, or they are its handlers.
            const makers = {
                capability() {
                    const { promise: waiting, resolve: settle } = Own.withResolvers();
                    const promise = waiting.then(value => value);
                    const [resolve, reject] = made.at(-1);
                    return { settle, promise, resolve, reject };
                },
                handlers() {
                    const { promise: waiting, resolve: settle } = Promise.withResolvers();
                    const { promise, resolve, reject } = Promise.withResolvers();
                    waiting.then(resolve, reject);
                    return { settle, promise, resolve, reject };
                },
            };
            const cases = [];
            for (const make of Object.values(makers)) {
                for (const order of ["012", "021", "102", "120", "201", "210"]) {
                    for (let count = 0; count <= order.length; ++count) {
                        const { settle, promise, resolve, reject } = make();
                        promise.catch(() => {});
                        const steps = [() => settle("waited"), () => resolve("script"), () => reject("script rejects")];
                        const rest = Array.from(order, index => steps[index]);
                        rest.splice(0, count).forEach(step => step());
                        cases.push({ promise, rest });
                    }
                }
            }
        """
        self.check(script, "handlers.every(([resolve, reject]) => resolve === resolveRace && reject === rejectRace)")
        self.check_goes_on(
            script,
            """
            cases.forEach(({ rest }) => rest.forEach(step => step()));
            const results = await Promise.allSettled(cases.map(({ promise }) => promise));
            print(results.map(({ value, reason }) => value ?? reason).join());
            """,
        )

    def test_promises_of_which_script_has_one_function(self):
        self.check_goes_on(
            """
            const inner = [], held = [], promises = [];
            for (const index of [0, 1]) {
                for (const isLockedIn of [false, true]) {
                    promises.push(new Promise((...functions) => {
                        held.push(functions[index]);
                        if (isLockedIn) functions[0](new Promise(resolve => { inner.push(resolve); }));
                    }));
                }
            }
            """,
            """
            gc();
            held.forEach(settle => settle("outer"));
            inner.forEach(settle => settle("inner"));
            print(JSON.stringify(await Promise.allSettled(promises)));
            """,
        )

    def test_reactions_whose_promise_nobody_has(self):
        script = """
            class Own extends Promise {}
            const log = [];
            let settle;
            const waiting = new Promise(resolve => { settle = resolve; });
            waiting.then(value => log.push(`first ${value}`));
            Own.resolve(waiting).then(value => log.push(`own ${value}`));
            waiting.then(value => { throw `nobody hears ${value}`; });
            waiting.then(value => log.push(`last ${value}`)).then(() => print(log.join()));
        """
        rest = "gc(); settle('it');"
        expected = self.run_js("-c", f"{script}\n{rest}")
        self.assertIn("nobody hears it", expected.stdout + expected.stderr)
        self.save(script)
        result = self.run_js("--load-state", self.file, "-c", rest)
        self.assertEqual(
            (result.returncode, result.stdout, result.stderr), (expected.returncode, expected.stdout, expected.stderr)
        )

    def test_promises_that_are_cleaned_up_or_adopt_others(self):
        self.check_goes_on(
            """
            class Own extends Promise {}
            const [log, settleLast] = [[], []];
            const note = (name, promise) => promise.then(
                value => log.push(`${name} is fulfilled: ${value}`),
                reason => log.push(`${name} is rejected: ${reason}`),
            );
            for (const constructor of [Promise, Own]) for (const other of [Promise, Own]) for (const end of [0, 1]) {
                const wait = () => new other((...functions) => { settleLast.push(() => functions[end]("the last")); });
                const name = `${constructor.name} that waits for ${other.name}`;
                note(`then, ${name}`, constructor.resolve("value").finally(wait));
                note(`catch, ${name}`, constructor.reject("reason").finally(wait));
                const adopts = new constructor(resolve => resolve(wait()));
                note(`adoption, ${name}`, new constructor(resolve => resolve(adopts)));
            }
            """,
            """
            settleLast.forEach(settle => settle());
            for (let i = 0; i < 50; ++i) await 0;
            print(JSON.stringify([settleLast.length, log]));
            """,
        )

    def test_functions_of_the_engine_that_captured_something(self):
        self.check_after_load(
            """
            const { proxy, revoke } = Proxy.revocable({ value: 1 }, {});
            revoke.own = 2;
            class Own { constructor(executor) { this.executor = executor; executor(() => {}, () => {}); } then() {} }
            const capability = Promise.resolve.call(Own, 1);
            const handlers = [];
            const like = { constructor: Promise, then: (...functions) => handlers.push(...functions) };
            Promise.prototype.finally.call(like, () => "ignored");
            const last = [];
            class Like {
                static get [Symbol.species]() { return this; }
                constructor(executor) { executor(() => {}, () => {}); }
                then(handler) { last.push(handler); }
            }
            Promise.prototype.finally.call(
                { constructor: Like, then: (...functions) => functions.forEach((handler, index) => handler(index)) },
                () => "ignored",
            );
            """,
            "proxy.value === 1 && revoke.own === 2 && revoke.length === 0 && revoke.name === ''",
            "revoke() === undefined",
            "(() => { try { proxy.value; } catch (error) { return error instanceof TypeError; } })()",
            "(() => { try { capability.executor(1, 2); } catch (error) { return error instanceof TypeError; } })()",
            "handlers.length === 2 && handlers[0](3) instanceof Promise",
            "last.length === 2 && last[0]('ignored') === 0",
            "(() => { try { last[1]('ignored'); } catch (reason) { return reason === 1; } })()",
        )

    def write_modules(self, modules):
        for name, text in modules.items():
            (self.directory / name).write_text(text)

    def save_module(self, name):
        result = self.run_js("--as-module", "--save-state", self.file, name)
        self.assertEqual((result.returncode, result.stdout, result.stderr), (0, "", ""))
        return self.file.read_bytes()

    MODULES = {
        "main.mjs": """
            import byDefault, { count, increase as more } from "./counter.mjs";
            import * as counter from "./counter.mjs";
            import { nested, late } from "./counter.mjs";
            export let own = 1;
            export { nested as again };
            const inEval = text => eval(text);
            const meta = import.meta;
            const isSameMeta = () => meta === import.meta;
            Object.assign(globalThis, { more, counter, inEval, isSameMeta, nested, readCount: () => count, late });
            Object.assign(globalThis, { readDefault: () => byDefault, increaseOwn: () => ++own });
            more();
        """,
        "counter.mjs": """
            import { own } from "./main.mjs";
            export let count = 10;
            export const increase = () => ++count;
            export const readOwnOfMain = () => own;
            export default class {}
            export * from "./late.mjs";
            export * as nested from "./late.mjs";
        """,
        "late.mjs": """
            export const late = await Promise.resolve("waited");
            export const readLate = () => late;
        """,
    }

    def test_modules(self):
        self.write_modules(self.MODULES)
        self.save_module("main.mjs")
        for name in self.MODULES:
            (self.directory / name).unlink()
        self.go_on(
            "",
            "readCount() === 11 && more() === 12 && readCount() === 12 && counter.count === 12",
            "increaseOwn() === 2 && counter.readOwnOfMain() === 2",
            "readDefault() === counter.default && isSameMeta()",
            "inEval('count') === 12 && inEval('counter') === counter && inEval('late') === 'waited'",
            "counter.nested === nested && nested.readLate() === late",
            "Object.keys(counter).join() === 'count,default,increase,late,nested,readLate,readOwnOfMain'",
            "Object.prototype.toString.call(counter) === '[object Module]' && Object.getPrototypeOf(counter) === null",
            "(() => { 'use strict'; try { counter.count = 1; } catch (error) { return error instanceof TypeError; } })()",
            "(() => { try { inEval('count = 1'); } catch (error) { return error instanceof TypeError; } })()",
        )

    def test_modules_that_are_imported_once_more(self):
        import_once_more = "globalThis.importOnceMore = name => import(name);"
        self.write_modules({**self.MODULES, "main.mjs": self.MODULES["main.mjs"] + import_once_more})
        self.save_module("main.mjs")
        self.go_on(
            """
            more();
            Promise.all(["./main.mjs", "./counter.mjs", "./late.mjs"].map(importOnceMore)).then(([main, ...others]) => {
                print(main.again === nested && others[0] === counter && others[1] === nested, readCount());
            });
            """,
            output="true 12",
        )

    def test_ordinary_objects_that_look_like_modules(self):
        source = "const own = () => 1; export { own as toString, own as 'missing' };"
        self.write_modules({"0.mjs": source, "1.mjs": source, "2.mjs": "", "3.mjs": ""})
        self.check_lookalikes(
            """
            async () => {
                globalThis.nextModule ??= 0;
                const modules = await Promise.all([0, 2].map(number => import(`./${number + nextModule}.mjs`)));
                ++nextModule;
                const bases = [() => ({}), () => Object.setPrototypeOf(new Map(), Object.prototype)];
                return modules.flatMap(module => bases.map(base => [module, base, [Symbol.toStringTag]]));
            }
            """,
            *("toString", "valueOf", "missing", "__proto__"),
        )

    def test_modules_that_nothing_leads_to(self):
        self.write_modules(
            {
                "main.mjs": "import './counts.mjs'; import('./throws.mjs').catch(() => {});",
                "counts.mjs": "globalThis.runs = (globalThis.runs ?? 0) + 1;",
                "throws.mjs": "globalThis.runs += 10; throw (globalThis.error = new Error());",
            }
        )
        self.save("import('./main.mjs');")
        self.go_on(
            """
            const again = ["./main.mjs", "./counts.mjs", "./throws.mjs"].map(name => import(name));
            Promise.allSettled(again).then(results => print(runs, results[2].reason === error));
            """,
            output="11 true",
        )

    def test_modules_that_cannot_be_saved(self):
        self.write_modules(
            {
                "main.mjs": "import './data.json' with { type: 'json' };",
                "data.json": "{}",
                "waits.mjs": "await new Promise(() => {});",
            }
        )
        for name, reason in (
            ("main.mjs", r"not supported: SyntheticModule \(at module .*data\.json\)"),
            ("waits.mjs", r"a module that is not evaluated yet \(at module .*waits\.mjs → status\)"),
        ):
            with self.subTest(name=name):
                result = self.run_js("--save-state", self.file, "-c", f"import('./{name}');")
                self.assertEqual(result.returncode, REFUSED, result)
                self.assertRegex(result.stderr.splitlines()[0], f"^Not saved: {reason}$")
                self.assertFalse(self.file.exists())

    def test_damage_in_modules(self):
        self.write_modules(self.MODULES)
        self.check_damage_everywhere(
            lambda: self.save_module("main.mjs"),
            """
            attempt(() => more(), () => readCount(), () => counter.count, () => readDefault(), () => increaseOwn());
            attempt(() => inEval("count"), () => isSameMeta(), () => nested.readLate(), () => counter.readOwnOfMain());
            """,
            every=20,
        )

    def test_damage_in_promises(self):
        self.check_damage_everywhere(
            """
            const settle = [];
            const waiting = new Promise((...functions) => settle.push(...functions));
            const next = waiting.then(() => {}).finally(() => {});
            const { revoke } = Proxy.revocable({}, {});
            """,
            "attempt(() => settle[0](1), () => settle[1](1), () => revoke(), () => next.then());",
            "a promise is settled, and its resolving functions were not called yet",
            "a promise is resolved, and what resolves it did not do that yet",
            every=20,
        )

    def test_damage_in_combinators(self):
        self.check_damage_everywhere(
            """
            const settle = [], handlers = [];
            const waiting = new Promise((...functions) => settle.push(...functions));
            const thenable = { then: (...functions) => handlers.push(...functions) };
            class Own extends Promise { static resolve(value) { return value; } }
            const results = [Own.allSettled([waiting, thenable, waiting]), Promise.any([1, waiting, 2])];
            Promise.resolve(1).finally(() => waiting);
            """,
            "attempt(...settle, ...handlers, ...results.map(result => () => result.then(() => {})));",
            "a combinator does not wait for as many promises as it has values",
            "a combinator has no value with the index of a promise it waits for",
            every=10,
        )

    def test_generators(self):
        self.check_goes_on(
            """
            function* count(from) {
                for (let i = from; ; ++i) {
                    if ((yield () => i) === "stop") return i;
                }
            }
            const counter = count(5), notStarted = count(1), done = count(1);
            const five = counter.next().value;
            counter.next();
            done.next();
            done.next("stop");

            function* inner() { try { yield 1; yield 2; } finally { yield "cleanup"; } return "result"; }
            const delegates = (function* () { yield yield* inner(); })();
            delegates.next();
            const pattern = (function* () { const [a, ...b] = [yield "a", yield "b", 3]; return [a, b]; })();
            pattern.next();
            const wraps = (function* (object) { with (object) { var x = yield y; y = yield x; } })({ y: 1, x: 2 });
            wraps.next();
            const evaluates = (function* (a, b = () => a) { eval("var c = 3"); yield; var a = c; yield [a, b(), c]; })(1);
            evaluates.next();

            function* methodOf() { yield [this, arguments.length, arguments[1]]; }
            const withThis = methodOf.call(7, 1, 2);
            class Base { *values() { yield 1; } }
            class Derived extends Base { #own = 2; *values() { yield* super.values(); yield this.#own; } }
            const values = new Derived().values();
            values.next();
            """,
            """
            const show = (...results) => print(JSON.stringify(results));
            show(five(), counter.next().value(), counter.next("stop"), counter.next());
            show(notStarted.next().value(), done.next());
            show(delegates.next(), delegates.return("ignored"), delegates.next(), delegates.next());
            show(pattern.next(1), pattern.next(2));
            show(wraps.next(10), wraps.next(20), evaluates.next(), withThis.next(), values.next());
            """,
        )

    def test_async_functions(self):
        self.check_goes_on(
            """
            const log = [], waiting = [];
            const gate = () => new Promise((resolve, reject) => waiting.push({ resolve, reject }));
            (async () => {
                try {
                    throw await gate();
                } catch (error) {
                    log.push(`caught ${error}`);
                    await gate();
                } finally {
                    log.push(`finally ${await gate()}`);
                }
            })();
            class Account {
                #balance = 5;
                async add(amount) { this.#balance += amount * await gate(); return [this.#balance, arguments.length]; }
            }
            new Account().add(2, 3).then(result => log.push(result));
            (async () => {
                outer: for (let i = 0; i < 2; ++i) {
                    for (let j = 0; j < 2; ++j) {
                        const sum = () => i * 10 + j;
                        await gate();
                        if (j === 1) continue outer;
                        log.push(sum());
                    }
                }
            })();
            (async () => { eval("var added = 1"); await gate(); eval("added += 1; var more = 3"); log.push(added + more); })();
            Array.fromAsync([gate(), gate(), "last"]).then(array => log.push(array));
            """
            + f"(async () => {{ {''.join(f'let v{i} = {i}; ' for i in range(300))} await gate();"
            + f" log.push({' + '.join(f'v{i}' for i in range(300))}); }})();",
            """
            for (let count = 1; waiting.length; ++count) {
                waiting.shift()[count === 1 ? "reject" : "resolve"](count);
                for (let i = 0; i < 20; ++i) await 0;
            }
            print(JSON.stringify(log));
            """,
        )

    def test_async_functions_in_compiled_code(self):
        """The function runs in compiled code when it pauses, and again once it goes on in the js that loaded it."""
        options = ("--expose-jit-testing",)
        self.save(
            """
            const settle = [], steps = [];
            const waiting = () => new Promise((...functions) => { settle.push(functions); });
            const sum = async (values, steps) => {
                let total = 0;
                for (const value of values) {
                    const isCompiled = jit.inCompiledCode();
                    try { total += await value; } catch (reason) { total -= reason; }
                    steps.push([total, isCompiled, jit.inCompiledCode()]);
                }
                return total;
            };
            const compile = async () => {
                jit.prepare(sum);
                for (let i = 0; i < 20; ++i) await sum([1, Promise.resolve(2), Promise.reject(3)], []);
                if (jit.compile(sum) !== jit.enabled) throw new Error("the function is not compiled");
            };
            let result;
            const values = [1, Promise.resolve(2), 3, waiting(), 5, Promise.resolve(6), waiting(), 8, waiting(), 10];
            compile().then(() => sum(values, steps)).then(total => { result = total; });
            """,
            *options,
        )
        self.go_on(
            """
            const goOn = async () => {
                await compile();
                settle[0][0](4);
                await settle[1][1](7);
                for (let i = 0; i < 20; ++i) await 0;
                settle[2][0](9);
                for (let i = 0; i < 20; ++i) await 0;
                // NB: New code can still meet a value in the first step that it was not compiled for.
                const ranInCompiledCode = steps.slice(1).every(([, before, after]) => before && after);
                const canLeaveIt = !jit.enabled || jit.forcesExits || jit.forcesDiscards;
                print([steps.map(([total]) => total), result, ranInCompiledCode || canLeaveIt].join());
            };
            goOn();
            """,
            output='"1,3,6,10,15,21,14,22,31,41,41,true"',
            options=options,
        )

    def test_loops_of_paused_functions(self):
        loops = (
            "const x of [1, 2, 3]",
            "const x of 'a\\u{1f98b}c'",
            "const x of new Uint8Array([1, 2, 3])",
            "const x of arguments",
            "const x of { length: 2, 0: 1, 1: 2, [Symbol.iterator]: Array.prototype.values }",
            "const x of new Map([[1, 2], [3, 4]])",
            "const [x] of (function* () { try { yield [1]; yield [2]; } finally { log.push('closed'); } })()",
            "const x in { a: 1, b: 2, 7: 3 }",
            "const x in 'abc'",
            "const x in new Proxy({ a: 1 }, { ownKeys() { return ['a', 'b']; } })",
            "await (const x of [1, Promise.resolve(2)]",
        )
        scripts = "".join(
            f"(async function () {{ for {'' if loop.startswith('await') else '('}{loop}) {{ const f = () => x; await gate();"
            f" log.push([{index}, f()]); if (log.length > 15) break; }} }})(8, 9);\n"
            for index, loop in enumerate(loops)
        )
        self.check_goes_on(
            "const log = [], waiting = [], gate = () => new Promise(resolve => waiting.push(resolve));\n" + scripts,
            "while (waiting.length) { waiting.shift()(); for (let i = 0; i < 20; ++i) await 0; } print(JSON.stringify(log));",
        )

    def test_order_of_keys_in_paused_loops(self):
        self.check_goes_on(
            """
            const keys = (function* () { for (const key in { b: 1, a: 2, 1: 0 }) yield key; })();
            keys.next();
            """,
            "print([...keys].join());",
        )

    def test_classes_that_wait_for_a_name(self):
        self.check_goes_on(
            """
            const definition = (function* () { return class { #own = 1; static [yield](it) { return #own in it; } }; })();
            definition.next();
            """,
            "const Made = definition.next('has').value; print(Made.has(new Made()), Made.has({}));",
        )

    def test_paused_functions_that_make_global_variables(self):
        self.check_goes_on(
            """
            function* assign() { first = yield 1; second = first; }
            const generator = assign();
            generator.next();
            """,
            "generator.next('value'); print(first, second, Object.keys(globalThis).slice(-2).join());",
        )

    def test_finally_of_paused_functions(self):
        # NB: The same register has something else in it, depending on how the code got to where it waits.
        bodies = (
            "const a = {}; for (const key in { b: 1 }) a[key] = 1; try { a.c = 2; } finally { await gate; } return Object.keys(a);",
            "let read; try { null.x; } catch (error) { read = () => error.name; }"
            " try { await gate; } finally { read += 1; } return read.length;",
            "let read; for (const key of [1]) read = () => key; try { } finally { try { } finally { await gate; } } return read();",
            "for (const key in { a: 1 }) { try { await gate; continue; } finally { await gate; log.push(key); } } return 1;",
            "for (const key in object) { try { if (key) throw key; } finally { await gate; } } return 2;",
            "try { with (object) { try { a.b; } finally { await gate; log.push(a); } } } finally { await gate; } return 3;",
            "{ await using x = null; try { for (const key in object) await gate; } finally { await gate; } } return 4;",
        )
        for object in ("{ a: 1, b: 2 }", "null"):
            for body in bodies:
                with self.subTest(object=object, body=body):
                    self.check_goes_on(
                        f"""
                        let open;
                        const log = [], gate = new Promise(resolve => {{ open = resolve; }}), object = {object};
                        const result = (async () => {{ {body} }})().catch(error => String(error));
                        """,
                        "open(); print(JSON.stringify([await result, log]));",
                    )

    def test_loaded_paused_functions_are_saved_as_the_same_file(self):
        self.check_is_saved_as_the_same_file(
            """
            const closures = [];
            function* generator(a, isDone) {
                if (isDone) { closures.push(() => a); return; }
                { let b = a; yield () => b; }
            }
            const [done, one, other] = [generator(1, true), generator(2), generator(3)];
            [done, one, other].forEach(generator => generator.next());
            """
        )

    def test_async_generators(self):
        self.check_goes_on(
            """
            const log = [], waiting = [], gate = () => new Promise(resolve => waiting.push(resolve));
            async function* letters() { try { yield "a"; yield await gate(); } finally { await gate(); log.push("end"); } }
            const queued = letters(), notStarted = letters(), returns = letters();
            const note = name => result => log.push([name, result]);
            queued.next().then(note("first"));
            queued.next().then(note("second"));
            queued.return("returned").then(note("third"));
            returns.return(gate()).then(note("fourth"));
            const like = { *[Symbol.iterator]() { try { yield gate(); yield gate(); } finally { log.push("closed"); } } };
            (async () => { for await (const value of like) { log.push(value); await gate(); break; } })();
            """,
            """
            notStarted.next().then(note("fifth"));
            for (let count = 1; waiting.length; ++count) {
                waiting.shift()(count);
                for (let i = 0; i < 20; ++i) await 0;
            }
            print(JSON.stringify(log));
            """,
        )

    def test_iterator_helpers(self):
        self.check_goes_on(
            """
            const numbers = () => [1, 2, 3, 4, 5, 6].values();
            const helpers = [
                numbers().filter(x => x % 2).map(x => x * 10),
                numbers().flatMap(x => [x, x]),
                numbers().take(3),
                numbers().drop(2),
                Iterator.from({ next() { return { value: this.count++, done: this.count > 4 }; }, count: 0 }),
                Iterator.concat([1, 2], [3, 4]),
            ];
            if (Iterator.zip) helpers.push(Iterator.zip([[1, 2], [3, 4, 5]], { mode: "longest", padding: ["none"] }));
            if (Iterator.zipKeyed) helpers.push(Iterator.zipKeyed({ a: [1, 2], b: [3, 4] }));
            for (const helper of helpers) helper.next();
            const notStarted = numbers().map(x => -x);
            """,
            """
            print(JSON.stringify([...helpers, notStarted].map(helper => [...helper])));
            print(helpers[0][Symbol.toStringTag], helpers[0].next().done);
            """,
        )

    def test_disposables(self):
        self.check_goes_on(
            """
            const log = [], waiting = [], gate = () => new Promise(resolve => waiting.push(resolve));
            const sync = name => ({ [Symbol.dispose]() { log.push(name); } });
            const async = name => ({ async [Symbol.asyncDispose]() { log.push(name); await gate(); throw name; } });
            (async () => { using a = sync("a"), b = null; await gate(); log.push("body"); })();
            (async () => { await using a = async("c"), b = async("d"); await gate(); throw "e"; })()
                .catch(error => log.push([error.error, error.suppressed.error, error.suppressed.suppressed]));
            const stack = new DisposableStack(), asyncStack = new AsyncDisposableStack();
            stack.use(sync("used"));
            stack.adopt("adopted", value => log.push(value));
            stack.defer(() => log.push("deferred"));
            asyncStack.use(sync("async used"));
            asyncStack.adopt("async adopted", value => { log.push(value); return gate(); });
            const moved = stack.move();
            asyncStack.disposeAsync().then(() => log.push("async stack"));
            """,
            """
            log.push(stack.disposed, moved.disposed, asyncStack.disposed);
            moved.dispose();
            while (waiting.length) {
                waiting.shift()();
                for (let i = 0; i < 20; ++i) await 0;
            }
            print(JSON.stringify(log));
            """,
        )

    def test_damage_in_paused_functions(self):
        self.check_damage_everywhere(
            """
            let open;
            const gate = new Promise(resolve => { open = resolve; });
            (async function (a) { for (let x of [1, 2]) { const f = () => x; await gate; f(this, a); } })(1);
            (async () => { for (const key in { a: 1 }) { using b = null; await gate; key; } })();
            const generator = (function* (o) { with (o) { let c = 1; yield () => c; } })({});
            generator.next();
            const helper = [1].values().map(x => x);
            """,
            "attempt(() => generator.next().value(), () => generator.next(), () => helper.next(), () => open());",
            "a promise is resolved, and what resolves it did not do that yet",
            every=20,
        )

    def test_intl(self):
        self.check_goes_on(
            """
            const date = new Date(Date.UTC(2024, 1, 29, 21, 5, 7, 89)), later = new Date(Date.UTC(2024, 2, 1, 3));
            const dateFormats = [
                [undefined, { timeZone: "UTC" }],
                ["de", { dateStyle: "full", timeStyle: "long", timeZone: "Europe/Warsaw" }],
                ["en-u-hc-h23-ca-buddhist", { hour: "numeric", minute: "numeric", timeZone: "+05:30" }],
                ["en", { hour: "numeric", hour12: false, era: "short", timeZoneName: "long", timeZone: "Asia/Tokyo" }],
                ["ar-EG", { year: "numeric", month: "long", weekday: "narrow", dayPeriod: "long", timeZone: "UTC" }],
                ["ja-JP-u-ca-japanese", { dateStyle: "medium", timeZone: "UTC" }],
                ["zh", { calendar: "chinese", dateStyle: "full", timeZone: "Asia/Shanghai" }],
                ["he", { calendar: "hebrew", dateStyle: "long", timeStyle: "short", hour12: true, timeZone: "UTC" }],
                ["en", { timeStyle: "medium", hourCycle: "h24", timeZone: "UTC" }],
                ["en", { fractionalSecondDigits: 2, second: "numeric", timeZone: "UTC" }],
            ].map(options => new Intl.DateTimeFormat(...options));
            const numberFormats = [
                [],
                ["de", { style: "currency", currency: "EUR", currencySign: "accounting", currencyDisplay: "name" }],
                ["en-IN", { style: "unit", unit: "kilometer-per-hour", unitDisplay: "long", signDisplay: "always" }],
                ["ar-u-nu-latn", { style: "percent", minimumFractionDigits: 2, useGrouping: false }],
                ["ar-EG", { notation: "compact", compactDisplay: "long" }],
                ["en", { maximumSignificantDigits: 3, roundingPriority: "morePrecision", roundingMode: "floor" }],
                ["en", { roundingIncrement: 50, maximumFractionDigits: 2, minimumFractionDigits: 2,
                         trailingZeroDisplay: "stripIfInteger" }],
            ].map(options => new Intl.NumberFormat(...options));
            const collators = [
                ["sv"], ["de-u-co-phonebk"], ["en", { sensitivity: "base", numeric: true, caseFirst: "upper" }],
                ["en-u-kn-kf-lower", { usage: "search", ignorePunctuation: true }],
            ].map(options => new Intl.Collator(...options));
            const words = ["a10", "a2", "A2", "ä", "z", "ae", "af", "-a", "ö"];
            const others = [
                new Intl.PluralRules("en", { type: "ordinal" }), new Intl.PluralRules("ar", { minimumFractionDigits: 1 }),
                new Intl.RelativeTimeFormat("ar-EG", { numeric: "auto", style: "narrow" }),
                new Intl.ListFormat("de", { type: "disjunction", style: "short" }),
                new Intl.DisplayNames("fr", { type: "language", languageDisplay: "standard", fallback: "none" }),
                new Intl.DurationFormat("en", { style: "digital", fractionalDigits: 2, hoursDisplay: "always" }),
                new Intl.Segmenter("ja", { granularity: "sentence" }),
            ];
            const [ordinal, plural, relative, list, names, duration] = others;
            const locale = new Intl.Locale("en-Latn-u-ca-gregory-co-emoji-hc-h12-kn-nu-latn-fw-mon");
            """,
            """
            for (const format of [...dateFormats, ...numberFormats, ...collators, ...others]) {
                print(JSON.stringify(format.resolvedOptions()));
            }
            for (const format of dateFormats) {
                print(format.format(date), JSON.stringify(format.formatToParts(date)), format.formatRange(date, later));
            }
            for (const format of numberFormats) {
                for (const value of [-1234567.891, 0.125, 42n, NaN]) print(format.format(value));
                print(format.formatRange(1, 200), JSON.stringify(format.formatToParts(-9876.5)));
            }
            for (const collator of collators) print(words.toSorted(collator.compare).join());
            for (const number of [1, 2, 3, 11]) print(ordinal.select(number), plural.select(number));
            print(relative.format(-1, "day"), relative.format(12, "month"), list.format(["a", "b", "c"]));
            print(names.of("de-AT"), names.of("xx"), duration.format({ hours: 1, seconds: 3, milliseconds: 50 }));
            for (const name of ["calendar", "collation", "hourCycle", "numeric", "numberingSystem", "firstDayOfWeek"]) {
                print(name, locale[name]);
            }
            print(locale, locale.maximize(), locale.language);
            """,
        )

    def test_temporal_values_in_intl(self):
        self.check_goes_on(
            """
            const formats = [
                new Intl.DateTimeFormat("en", { dateStyle: "long", timeStyle: "short", timeZone: "UTC" }),
                new Intl.DateTimeFormat("de", { timeZone: "+01:00", calendar: "iso8601" }),
            ];
            formats[0].format(Temporal.PlainDate.from("2024-02-29"));
            """,
            """
            for (const format of formats) {
                print(format.format(Temporal.PlainDate.from("2024-02-29")));
                print(format.format(Temporal.PlainDateTime.from("2024-02-29T12:30")));
                print(format.format(Temporal.PlainTime.from("12:30")));
                print(format.format(Temporal.Instant.from("2024-02-29T12:30Z")));
            }
            print(formats[1].format(Temporal.PlainMonthDay.from({ monthCode: "M02", day: 29 })));
            """,
        )

    def test_functions_of_intl_objects(self):
        self.check(
            """
            const numberFormat = new Intl.NumberFormat("de"), collator = new Intl.Collator("de");
            const dateFormat = new Intl.DateTimeFormat("de", { timeZone: "UTC" });
            const { format } = numberFormat, { compare } = collator, formatDate = dateFormat.format;
            """,
            'format(1234.5) === "1.234,5"',
            'formatDate(0) === "1.1.1970"',
            'compare("ä", "b") === -1',
            "numberFormat.format === format && collator.compare === compare && dateFormat.format === formatDate",
        )

    def test_segments_of_texts(self):
        self.check_goes_on(
            """
            const text = "Hi there, \\u{1f468}\\u200d\\u{1f469}! こんにちは世界。 Bye.";
            const iterators = [];
            for (const granularity of ["grapheme", "word", "sentence"]) {
                const segments = new Intl.Segmenter("ja", { granularity }).segment(text);
                for (const count of [0, 1, 2, 1000]) {
                    const iterator = segments[Symbol.iterator]();
                    for (let i = 0; i < count; ++i) iterator.next();
                    iterators.push([segments, iterator]);
                }
            }
            """,
            """
            for (const [segments, iterator] of iterators) {
                print(JSON.stringify([...iterator]), JSON.stringify(segments.containing(11)), [...segments].length);
            }
            """,
        )

    def test_formats_of_older_scripts(self):
        """They call the constructors on an object that inherits from them, which gets a property with a hidden name."""
        self.check(
            """
            const old = Object.create(Intl.NumberFormat.prototype);
            Intl.NumberFormat.call(old, "de");
            """,
            'old.format(1.5) === "1,5"',
            "Object.getOwnPropertySymbols(old).length === 1",
            "Object.getOwnPropertySymbols(old)[0] === "
            "Object.getOwnPropertySymbols(Intl.DateTimeFormat.call(Object.create(Intl.DateTimeFormat.prototype)))[0]",
        )

    def test_damage_in_intl_objects(self):
        self.check_damage_everywhere(
            """
            const formats = [
                new Intl.NumberFormat("en-u-nu-thai", { style: "currency", currency: "EUR" }),
                new Intl.PluralRules("en", { roundingPriority: "morePrecision" }),
                new Intl.Collator("de-u-co-phonebk"), new Intl.ListFormat("de"), new Intl.RelativeTimeFormat("de"),
                new Intl.DisplayNames("fr", { type: "region" }), new Intl.DurationFormat("en"),
                new Intl.Locale("en-u-ca-gregory"),
                new Intl.DateTimeFormat("en", { dateStyle: "long", timeZone: "Europe/Warsaw" }),
                new Intl.DateTimeFormat("de-u-nu-thai", { hour: "numeric", timeZone: "UTC" }),
            ];
            const unit = new Intl.NumberFormat("en", { style: "unit", unit: "meter" });
            const iterator = new Intl.Segmenter("en", { granularity: "word" }).segment("A b.")[Symbol.iterator]();
            iterator.next();
            """,
            """
            attempt(...formats.flatMap(format => [() => format.resolvedOptions(), () => format.format?.(1)]));
            attempt(() => formats[1].select(1), () => formats[2].compare("a", "b"), () => formats[3].format(["a", "b"]));
            attempt(() => formats[4].format(1, "day"), () => formats[5].of("FR"), () => formats[6].format({ hours: 1 }));
            attempt(() => formats[7].maximize(), () => unit.format(1), () => iterator.next(), () => iterator.next());
            """,
            every=20,
        )

    def test_intl_objects_with_impossible_text(self):
        content = self.save('const format = new Intl.DateTimeFormat("en", { timeZone: "Europe/Warsaw" });')
        self.check_damaged(
            content.replace(b"Europe/Warsaw", b"Europe/Cracow"), "an Intl.DateTimeFormat has an unknown time zone"
        )
        content = self.save('const format = new Intl.DateTimeFormat("es", { dateStyle: "long" });')
        # NB: There is one for dates of each kind of Temporal as well.
        quotations = [match.start() for match in re.finditer(b"'de'", content)]
        self.assertGreater(len(quotations), 2)
        for place in quotations:
            for replacement in (b" ", b'"'):
                with self.subTest(place=place, replacement=replacement):
                    damaged = content[:place] + replacement + content[place + 1 :]
                    reason = "an Intl.DateTimeFormat has a pattern with a quotation that does not end"
                    self.check_damaged(damaged, reason)
        for options in ("{}", "{ dateStyle: 'long' }"):
            content = self.save(f'const format = new Intl.DateTimeFormat("en-u-nu-thai", {options});')
            self.assertIn(b"-nu-thai", content)
            self.check_damaged(content.replace(b"-nu-thai", b"-nu-thia"), "an Intl object has an unknown numbering")
        for name in ("NumberFormat", "RelativeTimeFormat"):
            content = self.save(f'const format = new Intl.{name}("en", {{ numberingSystem: "thai" }});')
            self.assertEqual(content.count(b"thai"), 1)
            self.check_damaged(content.replace(b"thai", b"thia"), "an Intl object has an unknown numbering system")
        content = self.save('const locale = new Intl.Locale("en-Latn-US");')
        self.assertEqual(content.count(b"en-Latn-US"), 1)
        self.check_damaged(content.replace(b"en-Latn-US", b"en-Latn-_S"), "an Intl object has an invalid locale")
        content = self.save('const names = new Intl.DisplayNames("fr-CA", { type: "region" });')
        self.assertEqual(content.count(b"fr-CA"), 2)
        self.check_damaged(content.replace(b"fr-CA", b"fr-C_"), "an Intl object has an invalid locale")
        content = self.save('const collator = new Intl.Collator("de");')
        self.assertEqual(content.count(b"default"), 1)
        self.check_damaged(content.replace(b"default", b"\xe9efault"), "an Intl object has an invalid extension key")

    def test_intl_objects_with_impossible_digits(self):
        reason = "an Intl object rounds to an impossible number of digits"
        # NB: Files have twice the number, and one less than that for a negative one.
        for name, options, similar_options, numbers in [
            ("NumberFormat", "minimumIntegerDigits: 1", "minimumIntegerDigits: 2", (0, 22)),
            ("NumberFormat", "maximumFractionDigits: 3", "maximumFractionDigits: 4", (-1,)),
            ("NumberFormat", "maximumSignificantDigits: 3", "maximumSignificantDigits: 4", (0, 22)),
            ("NumberFormat", "roundingIncrement: 2", "roundingIncrement: 5", (0, 3)),
            ("PluralRules", "minimumFractionDigits: 1", "minimumFractionDigits: 2", (-1, 4)),
        ]:
            value = f'new Intl.{name}("en", {{ {options} }})'
            similar_value = f'new Intl.{name}("en", {{ {similar_options} }})'
            for number in numbers:
                self.check_impossible(value, similar_value, 2 * number if number >= 0 else -2 * number - 1, reason)
        self.check_impossible(
            'new Intl.DurationFormat("en", { fractionalDigits: 8 })',
            'new Intl.DurationFormat("en", { fractionalDigits: 9 })',
            10,
            "an Intl.DurationFormat has an impossible number of digits",
        )
        content = self.save('const format = new Intl.DateTimeFormat("en", { fractionalSecondDigits: 3 });')
        slots = b"\x01%c\x00\x01\x06SSS"
        self.assertEqual(content.count(slots % 3), 1)
        for digits in (0, 4):
            damaged = content.replace(slots % 3, slots % digits)
            self.check_damaged(damaged, "an Intl.DateTimeFormat has an impossible number of digits")

    def test_temporal(self):
        self.check_goes_on(
            """
            const values = [
                Temporal.Duration.from("-P1Y2M3W4DT5H6M7.008009010S"), new Temporal.Duration(),
                Temporal.Instant.from("2024-02-29T12:30:15.123456789Z"), new Temporal.Instant(-8640000000000000000000n),
                Temporal.PlainDate.from("2024-02-29"), Temporal.PlainDate.from("2024-02-29[u-ca=hebrew]"),
                Temporal.PlainDateTime.from("-271821-04-20T23:59:59.999999999[u-ca=gregory]"),
                Temporal.PlainMonthDay.from("02-29"), Temporal.PlainTime.from("23:59:59.999999999"),
                Temporal.PlainYearMonth.from("2024-02"),
                Temporal.ZonedDateTime.from("2024-03-31T01:30+01:00[Europe/Warsaw][u-ca=japanese]"),
                Temporal.ZonedDateTime.from("2024-03-31T01:30+05:30[+05:30]"),
            ];
            """,
            """
            for (const value of values) {
                print(value.constructor.name, value.toString(), value.toJSON(), value.calendarId, value.timeZoneId);
                if (value.epochNanoseconds) print(value.epochNanoseconds);
            }
            for (const index of [4, 5, 6, 10, 11]) {
                const next = values[index].add({ months: 1, days: 1, hours: index === 6 ? 1 : 0 });
                print(next, values[index].until(next, { largestUnit: "month" }), next.monthCode, next.era, next.eraYear);
            }
            print(values[10].hoursInDay, values[0].negated(), values[0].total({ unit: "days", relativeTo: values[4] }));
            """,
        )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("js", type=os.path.abspath)
    arguments, rest = parser.parse_known_args()
    StateTests.js = arguments.js
    unittest.main(argv=[__file__, *rest])
