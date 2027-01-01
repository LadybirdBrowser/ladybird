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

    def run_js(self, *arguments):
        return subprocess.run(
            [self.js, "--disable-ansi-colors", *arguments],
            cwd=self.directory,
            encoding="utf-8",
            capture_output=True,
            timeout=300,
        )

    def save(self, script):
        result = self.run_js("--save-state", self.file, "-c", script)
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

    def go_on(self, script, *expectations, output=""):
        """Each expectation is true after the script runs in a js that loaded what was saved last."""
        result = self.run_js("--load-state", self.file, "-c", f"{script}\n{self.checks_of(expectations)}")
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
