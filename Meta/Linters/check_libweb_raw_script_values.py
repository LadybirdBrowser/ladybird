#!/usr/bin/env python3
"""Keeps the Rust code of LibWeb's bindings from handing script of one wrapper world a value of another.

The values of a call are branded with the wrapper world of the call (see
Libraries/LibWeb/Bindings/Rust/src/bindings/world.rs and Documentation/WrapperArchitecture.md). The compiler
checks the brand wherever the types name it, and this check keeps the code that does not name it yet from growing.

A file that is not on the list in libweb_raw_script_value_files.txt must not keep a raw script value in a struct or an
enum, which would let it return the value to script of another world than the one that gave it. It keeps a value as
StoredValue and a promise as StoredPromise instead. No file but the module of the brand converts values between
worlds by hand or brands a raw value, and no file but the Internals object of tests hands script a value of another
world on purpose. No file loads a stored value while it holds a borrow of a cell: the load may run script, which can
borrow the cell mutably. A stored value that a struct keeps on its own goes in a Cell rather than a GcRefCell. A file that is not on the list declares no type alias of a raw script value type either, as a
struct that kept a value of the alias would keep the raw type without naming it.

The list only shrinks: a file on it that no longer keeps a raw script value, declares an alias of one, or settles a
promise raw must leave it.

The check reads the text of the files, without parsing them: it does not see a raw value that a struct keeps
through a type alias of a file on the list or a type of another file, nor one in a `static`. Of the borrows that a
`let` binds, it sees only those whose initializer ends in the borrow call, not `Some(cell.borrow())`, and it does not
see a borrow that the scrutinee of a `match` or an `if let` holds across a load in one of its arms. Each run checks
the check on the sources of SELF_TEST_FIELDS, SELF_TEST_ALIASES, SELF_TEST_LOADS, SELF_TEST_CELLS and
SELF_TEST_COERCIONS, and on the lists of SELF_TEST_LISTS, first;
--self-test runs only that.
"""

import pathlib
import re
import subprocess
import sys

REPO_ROOT = pathlib.Path(__file__).resolve().parents[2]
SOURCE_DIRECTORY = "Libraries/LibWeb/Bindings/Rust/src"
LIST_PATH = pathlib.Path(__file__).resolve().parent / "libweb_raw_script_value_files.txt"

# The module of the brand, and the conversions behind it.
BRAND_FILES = {
    f"{SOURCE_DIRECTORY}/bindings/world.rs",
    f"{SOURCE_DIRECTORY}/bindings/world_value.rs",
}

# The JS object types of libjs_rust that a Gc, a GcWeak or a Root of a struct can name.
OBJECT_TYPES = (
    "Array",
    "ArrayBuffer",
    "DataView",
    "Error",
    "FunctionObject",
    "HostArray",
    "HostFunction",
    "HostObject",
    "Map",
    "NativeFunction",
    "Object",
    "Promise",
    "PromiseCapability",
    "Set",
    "TypedArrayBase",
    "WeakMap",
)

# A raw script value type: a Value without the lifetime of a brand, a thrown value, a WebIDL promise, or a handle of
# a JS object.
RAW_SCRIPT_VALUE_TYPE = re.compile(
    r"\bValue\b(?!\s*<)"
    r"|\bThrow\b"
    r"|\bWebIdlPromise\b"
    r"|\b(?:Gc|GcWeak|Root)<\s*(?:[\w:]*::)?(?:" + "|".join(OBJECT_TYPES) + r")\s*>"
)

# What only the module of the brand may name: the conversions between worlds, and the brand of a raw value.
BRAND_INTERNALS = re.compile(r"(?<!\bmod )\bworld_value\b|\bargument_unchecked\b")

# The value that an operation that is [ReturnsValuesOfOtherWorlds] hands script of any world as it is, which only the
# module of the brand and the Internals object of tests, whose evaluateInWorld() reaches into another world, may name.
VALUE_OF_OTHER_WORLDS = re.compile(r"\bValueOfOtherWorlds\b")
VALUE_OF_OTHER_WORLDS_FILES = {f"{SOURCE_DIRECTORY}/internals/internals.rs"}

# The start of an inherent impl block of a branded type of the module of the brand. Such a block must define no
# coercion (`fn to_*`): a value is converted to its IDL type in the realm that it comes from, before it crosses into
# another world, so a branded value, which has crossed already, is never coerced.
BRANDED_TYPE_IMPL = re.compile(
    r"\bimpl\s*(?:<[^{}]*?>)?\s*(?:Value|Object|Promise)\s*<[^{}]*?>\s*(?:\bwhere\b[^{};]*)?\{"
)
COERCION = re.compile(r"\bfn\s+(to_\w+)")

# A borrow of a cell, and a load of a stored value. The load may run script, which can borrow the cell mutably and
# panic: a statement that borrows a cell must not load a stored value after the borrow, as the guard of the borrow
# lives to the end of the statement, and a guard that a `let` binds must not be alive at a load.
BORROW = re.compile(r"\.borrow(?:_mut)?\(")
LOAD = re.compile(r"\.load(?:_mirroring_a_promise)?\(")
LET_GUARD = re.compile(r"\blet\s+(?:mut\s+)?(\w+)\s*(?::[^=]*)?=\s*([^*\s][^;]*)$")
DROP = r"\bdrop\(\s*{}\s*\)"

# The start of a type alias, before its generic parameters, whose defaults can hold a `=`, and the type that it names.
TYPE_ALIAS_START = re.compile(r"\btype\s+\w+\s*")
TYPE_ALIAS_TYPE = re.compile(r"\s*=\s*([^;]*);")

# A stored value that a struct keeps on its own in a GcRefCell, which a Cell keeps without a borrow to hold.
STORED_VALUE_IN_GC_REF_CELL = re.compile(r"\bGcRefCell<\s*(?:Option<\s*)?Stored(?:Value|Promise)\s*>?\s*>")

# The functions that hand script a raw value without converting it for the world of the script: a file that is not on
# the list settles a promise through StoredPromise, which converts the value in the world of the promise.
RAW_SCRIPT_VALUE_DELIVERY = re.compile(
    r"(?<!\.)\b(?:resolve_promise|reject_promise|create_resolved_promise|create_rejected_promise|react_to_promise"
    r"|upon_fulfillment|upon_rejection)\b(?!\s*!)"
)

ITEM_START = re.compile(r"\b(struct|enum)\s+\w+")

WHERE_KEYWORD = re.compile(r"where\b")

# The start of a raw string literal or a raw byte string literal, with the hashes that its terminator repeats.
RAW_STRING_START = re.compile(r'b?r(#*)"')


def without_comments_and_strings(text):
    """The text with its comments and the contents of its string and character literals blanked out, keeping its
    lines."""
    result = []
    index = 0
    length = len(text)
    while index < length:
        if text.startswith("//", index):
            end = text.find("\n", index)
            end = length if end == -1 else end
            index = end
            continue
        if text.startswith("/*", index):
            # NB: Block comments nest in Rust.
            depth = 0
            end = index
            while end < length:
                if text.startswith("/*", end):
                    depth += 1
                    end += 2
                elif text.startswith("*/", end):
                    depth -= 1
                    end += 2
                    if depth == 0:
                        break
                else:
                    end += 1
            result.append("\n" * text.count("\n", index, end))
            index = end
            continue
        raw_string = RAW_STRING_START.match(text, index)
        if raw_string and (index == 0 or not is_identifier_character(text[index - 1])):
            terminator = '"' + raw_string.group(1)
            end = text.find(terminator, raw_string.end())
            end = length if end == -1 else end + len(terminator)
            result.append('""' + "\n" * text.count("\n", index, end))
            index = end
            continue
        character = text[index]
        if character == '"':
            end = index + 1
            while end < length and text[end] != '"':
                end += 2 if text[end] == "\\" else 1
            result.append('""' + "\n" * text.count("\n", index, end))
            index = end + 1
            continue
        if character == "'":
            # NB: A quote starts a character literal, or a lifetime or a label, which has no closing quote.
            if text.startswith("\\", index + 1):
                end = text.find("'", index + 3)
                end = length if end == -1 else end + 1
            elif index + 2 < length and text[index + 2] == "'":
                end = index + 3
            else:
                result.append(character)
                index += 1
                continue
            result.append("' '")
            index = end
            continue
        result.append(character)
        index += 1
    return "".join(result)


def is_identifier_character(character):
    return character.isalnum() or character == "_"


def skip_balanced(text, index, opening, closing):
    """The index after the bracket that closes the one at the index."""
    depth = 0
    while index < len(text):
        if text[index] == opening:
            depth += 1
        elif text[index] == closing:
            depth -= 1
            if depth == 0:
                return index
        index += 1
    return index


def bodies_of_structs_and_enums(text):
    """The kind of each struct and enum, the text between its braces or its parentheses, and the line that text
    starts on."""
    for match in ITEM_START.finditer(text):
        index = match.end()
        angle_depth = 0
        in_where_clause = False
        while index < len(text):
            character = text[index]
            if character == "<":
                angle_depth += 1
            elif character == ">" and text[index - 1] != "-":
                angle_depth -= 1
            elif angle_depth == 0 and WHERE_KEYWORD.match(text, index) and not is_identifier_character(text[index - 1]):
                in_where_clause = True
            elif angle_depth == 0 and character == "(" and in_where_clause:
                # NB: The parentheses of a bound such as Fn(u32) in a where clause, which only a braced body follows.
                index = skip_balanced(text, index, "(", ")")
            elif angle_depth == 0 and character in "{(;":
                break
            index += 1
        if index >= len(text) or text[index] == ";":
            continue
        opening = text[index]
        closing = "}" if opening == "{" else ")"
        start = index
        index = skip_balanced(text, index, opening, closing)
        yield match.group(1), text.count("\n", 0, start) + 1, text[start + 1 : index]


def payloads_of_variants(body):
    """The text between the parentheses or the braces of each variant of the body of an enum, with its offset in the
    body: the types of the fields of the variants, without the names of the variants."""
    index = 0
    while index < len(body):
        character = body[index]
        if body.startswith("#[", index):
            # NB: The attribute of a variant, whose arguments can hold a `=` and parentheses.
            index = skip_balanced(body, index + 1, "[", "]") + 1
            continue
        if character in "({":
            closing = ")" if character == "(" else "}"
            end = skip_balanced(body, index, character, closing)
            yield index + 1, body[index + 1 : end]
            index = end
        elif character == "=":
            # NB: The discriminant of a variant, which ends at the comma of the next variant.
            while index < len(body) and body[index] != ",":
                index += 1
        index += 1


def raw_script_value_fields(text):
    """The raw script value types that the structs and the enums of the text keep, with their lines."""
    text = without_comments_and_strings(text)
    for kind, start_line, body in bodies_of_structs_and_enums(text):
        parts = payloads_of_variants(body) if kind == "enum" else [(0, body)]
        for offset, part in parts:
            for match in RAW_SCRIPT_VALUE_TYPE.finditer(part):
                yield start_line + body.count("\n", 0, offset + match.start()), match.group(0)


def raw_script_value_aliases(text):
    """The raw script value types that the type aliases of the text name, with their lines: a struct that keeps a
    value of such an alias keeps the raw type without naming it."""
    text = without_comments_and_strings(text)
    for alias in TYPE_ALIAS_START.finditer(text):
        index = alias.end()
        generics = ""
        if text.startswith("<", index):
            end = skip_balanced_angle_brackets(text, index) + 1
            generics, index = text[index:end], end
        aliased = TYPE_ALIAS_TYPE.match(text, index)
        if not aliased:
            continue
        # NB: The defaults of the generic parameters are types that the alias can name as well.
        match = RAW_SCRIPT_VALUE_TYPE.search(generics) or RAW_SCRIPT_VALUE_TYPE.search(aliased.group(1))
        if match:
            yield text.count("\n", 0, alias.start()) + 1, match.group(0)


def skip_balanced_angle_brackets(text, index):
    """The index of the angle bracket that closes the one at the index, past the `>` of any `->` in between."""
    depth = 0
    while index < len(text):
        if text[index] == "<":
            depth += 1
        elif text[index] == ">" and text[index - 1] != "-":
            depth -= 1
            if depth == 0:
                return index
        index += 1
    return index


def coercions_of_branded_types(text):
    """The coercion methods that the inherent impl blocks of branded types in the text define, with their lines."""
    text = without_comments_and_strings(text)
    for block in BRANDED_TYPE_IMPL.finditer(text):
        depth = 1
        end = block.end()
        while end < len(text) and depth:
            depth += {"{": 1, "}": -1}.get(text[end], 0)
            end += 1
        for match in COERCION.finditer(text, block.end(), end):
            yield text.count("\n", 0, match.start()) + 1, match.group(1)


def statements(text):
    """The statements of the text, as the text between a `;`, a `{` or a `}` and the next one, with their offsets."""
    start = 0
    for index, character in enumerate(text):
        if character in ";{}":
            yield start, text[start:index], character
            start = index + 1
    yield start, text[start:], ""


def end_of_scope(text, index):
    """The offset of the brace that closes the block that the offset is in."""
    depth = 0
    while index < len(text):
        if text[index] == "{":
            depth += 1
        elif text[index] == "}":
            if depth == 0:
                return index
            depth -= 1
        index += 1
    return index


def loads_in_borrows(text):
    """The lines of the loads of stored values while a borrow of a cell is held, see BORROW."""
    text = without_comments_and_strings(text)
    lines = set()
    for start, statement, terminator in statements(text):
        borrow = BORROW.search(statement)
        if not borrow:
            continue
        load = LOAD.search(statement, borrow.end())
        if load:
            lines.add(text.count("\n", 0, start + load.start()) + 1)
            continue
        guard = LET_GUARD.search(statement)
        if terminator != ";" or not guard or not ends_in_borrow(guard.group(2)):
            continue
        scope_start = start + len(statement) + 1
        scope_end = end_of_scope(text, scope_start)
        # NB: A drop ends the guard only in the rest of the block that it is in: a drop in a nested block, such as
        #     the arm of an `if`, leaves the guard alive on the paths that do not run that block.
        drops = [
            (dropped.start(), end_of_scope(text, dropped.start()))
            for dropped in re.compile(DROP.format(re.escape(guard.group(1)))).finditer(text, scope_start, scope_end)
        ]
        for load in LOAD.finditer(text, scope_start, scope_end):
            if not any(drop_start < load.start() < drop_end for drop_start, drop_end in drops):
                lines.add(text.count("\n", 0, load.start()) + 1)
    return sorted(lines)


def ends_in_borrow(expression):
    """Whether the expression ends in a borrow of a cell, whose arguments may contain calls such as `cx.vm()`."""
    expression = expression.rstrip()
    if not expression.endswith(")"):
        return False
    depth = 0
    for index in range(len(expression) - 1, -1, -1):
        if expression[index] == ")":
            depth += 1
        elif expression[index] == "(":
            depth -= 1
            if depth == 0:
                return re.search(r"\.borrow(?:_mut)?$", expression[:index]) is not None
    return False


def stored_values_in_gc_ref_cells(text):
    """The lines of the stored values that a struct keeps on its own in a GcRefCell."""
    text = without_comments_and_strings(text)
    for match in STORED_VALUE_IN_GC_REF_CELL.finditer(text):
        yield text.count("\n", 0, match.start()) + 1


# Sources with the raw script value fields that the check finds in them.
SELF_TEST_FIELDS = (
    ("struct Holder { detail: Value }", ["Value"]),
    ("struct Holder(Value);", ["Value"]),
    ("enum Holder { Detail(Gc<Object>) }", ["Gc<Object>"]),
    ("struct Holder<'w> { detail: Value<'w>, stored: StoredValue }", []),
    ("// struct Holder { detail: Value }", []),
    ("/* outer /* inner */ struct Holder { detail: Value } */", []),
    ("/* outer /* inner */ */ struct Holder { detail: Value }", ["Value"]),
    ('const BACKSLASH: &str = r"\\";\nstruct Holder { detail: Value }', ["Value"]),
    ('const QUOTE: &str = r#"a " quote"#;\nstruct Holder { detail: Value }', ["Value"]),
    ('const TEXT: &str = "struct Holder { detail: Value }";', []),
    ('const BYTES: &[u8] = br"\\";\nstruct Holder { detail: Value }', ["Value"]),
    ("const QUOTE: char = '\"';\nstruct Holder { detail: Value }", ["Value"]),
    ("const QUOTE: char = '\\'';\nstruct Holder { detail: Value }", ["Value"]),
    ("struct Holder<'a> { name: &'a str, detail: Value }", ["Value"]),
    ("struct Holder<F> where F: Fn(u32) -> u32 { callback: F, detail: Value }", ["Value"]),
    ("struct Holder<F>(F, Value) where F: Fn(u32) -> u32;", ["Value"]),
    ("fn holder() -> Value { struct Plain; Value::UNDEFINED }", []),
    ("enum Kind { Value }", []),
    ("enum Kind { Value = 1, Other }", []),
    ("enum Kind { Item(Value) }", ["Value"]),
    ("enum Kind { Item { detail: Value } }", ["Value"]),
    ("enum Kind { Value, Item(Gc<Object>), Other }", ["Gc<Object>"]),
    ('enum Holder { #[doc = "payload"] Item(Value), Other }', ["Value"]),
    ("enum Holder { #[cfg(all(test, unix))] Item(Value), Other }", ["Value"]),
    ("enum Kind { #[default] Value = 1, Other }", []),
)

# Sources with the raw script value types that the check finds their type aliases naming.
SELF_TEST_ALIASES = (
    ("type MyValue = libjs::Value;\nstruct Foo { value: MyValue }", ["Value"]),
    ("type Steps<C> = fn(&Vm, C) -> Gc<Object>;", ["Gc<Object>"]),
    ("type Branded<'w> = Value<'w>;", []),
    ("type Raw<T = ()> = (T, libjs::Value);", ["Value"]),
    ("type Steps<F = fn(u32) -> u32> = (F, Gc<Object>);", ["Gc<Object>"]),
    ("type Raw<T = libjs::Value> = T;\nstruct Holder { value: Raw }", ["Value"]),
    ("type Count = u32;", []),
)

# Sources with the number of loads within a borrow that the check finds in them.
SELF_TEST_LOADS = (
    ("Ok(self.detail.borrow().load(cx))", 1),
    ("Ok(self.state.borrow().data.load(cx))", 1),
    ("self.state\n    .borrow_mut(cx.vm())\n    .data\n    .load_mirroring_a_promise(cx)", 1),
    ("let detail = *self.detail.borrow();\nOk(detail.load(cx))", 0),
    ("Ok(self.detail.get().load(cx))", 0),
    ("// self.detail.borrow().load(cx)", 0),
    ("Ok(self.values.borrow().get(0).unwrap().load(cx))", 1),
    ("Ok((*self.detail.borrow()).load(cx))", 1),
    ("Ok(self.detail.borrow().clone().load(cx))", 1),
    ("let detail = self.detail.borrow().load(cx);", 1),
    ("let detail = self.detail.borrow();\nOk(detail.load(cx))", 1),
    ("let mut state = self.state.borrow_mut(vm);\nstate.count += 1;\nstate.data.load(cx)", 1),
    ("{ let detail = self.detail.borrow(); detail.len() }\nOk(stored.load(cx))", 0),
    ("let detail = self.detail.borrow();\ndrop(detail);\nOk(stored.load(cx))", 0),
    ("let count = self.values.borrow().len();\nOk(stored.load(cx))", 0),
    ("let values = self.values.borrow().clone();\nOk(values[0].load(cx))", 0),
    ("let state = self.state.borrow_mut(cx.vm());\nstate.data.load(cx)", 1),
    ("let state = self.state.borrow_mut(cx.vm());\ndrop(state);\nOk(stored.load(cx))", 0),
    ("let count = self.values.borrow_mut(cx.vm()).len();\nOk(stored.load(cx))", 0),
    ("let state = self.state.borrow();\nif done { drop(state); return; }\nstate.data.load(cx)", 1),
    ("let state = self.state.borrow();\nif done { drop(state); return stored.load(cx); }\nOk(())", 0),
    ("let state = self.state.borrow();\nif done { drop(state); }\ndrop(state);\nOk(stored.load(cx))", 0),
)

# Sources with the coercion methods that the check finds on branded types.
SELF_TEST_COERCIONS = (
    ("impl Value<'_> { pub(crate) fn to_i32(self, vm: &Vm) -> i32 { self.value.to_i32(vm) } }", ["to_i32"]),
    ("impl<T> Object<'_, T> { fn new(object: Gc<T>) -> Self { Self { object } } }", []),
    ("impl<'w> Promise<'w> { fn raw(self) {} fn to_string(self) {} }", ["to_string"]),
    ("impl ToWorldValue for Value<'_> { fn to_world_value(self) {} }", []),
    ("impl<T> Object<'_, T> where T: Copy { fn to_number(self) {} }", ["to_number"]),
)

# Sources with the number of stored values that the check finds a struct keeping on its own in a GcRefCell.
SELF_TEST_CELLS = (
    ("struct Event { detail: GcRefCell<StoredValue> }", 1),
    ("struct Event { detail: GcRefCell<Option<StoredPromise>> }", 1),
    ("struct Event { detail: Cell<StoredValue> }", 0),
    ("struct Event { state: GcRefCell<State> }", 0),
)

# Lists with the number of failures of their form that the check finds.
SELF_TEST_LISTS = (
    ("a.rs # reason\nb.rs # reason\n", 0),
    ("b.rs # reason\n\n# Section\na.rs # reason\n", 0),
    ("b.rs # reason\na.rs # reason\n", 1),
    ("a.rs\nb.rs #\n", 2),
    ("a.rs # reason\n\n# Section\na.rs # reason\n", 1),
)


def self_test():
    """The failures of the check on the sources of SELF_TEST_FIELDS, SELF_TEST_ALIASES, SELF_TEST_LOADS,
    SELF_TEST_CELLS and SELF_TEST_COERCIONS, and on the lists of SELF_TEST_LISTS."""
    failures = []
    for source, expected in SELF_TEST_FIELDS:
        found = [field for _, field in raw_script_value_fields(source)]
        if found != expected:
            failures.append(f"self-test: {source!r} keeps {found}, not {expected}")
    for source, expected in SELF_TEST_ALIASES:
        found = [aliased for _, aliased in raw_script_value_aliases(source)]
        if found != expected:
            failures.append(f"self-test: {source!r} aliases {found}, not {expected}")
    for source, expected in SELF_TEST_LOADS:
        found = len(list(loads_in_borrows(source)))
        if found != expected:
            failures.append(f"self-test: {source!r} loads {found} times within a borrow, not {expected}")
    for source, expected in SELF_TEST_CELLS:
        found = len(list(stored_values_in_gc_ref_cells(source)))
        if found != expected:
            failures.append(f"self-test: {source!r} keeps {found} stored values in a GcRefCell, not {expected}")
    for source, expected in SELF_TEST_COERCIONS:
        found = [method for _, method in coercions_of_branded_types(source)]
        if found != expected:
            failures.append(f"self-test: {source!r} coerces with {found}, not {expected}")
    for text, expected in SELF_TEST_LISTS:
        found = len(parse_list(text)[1])
        if found != expected:
            failures.append(f"self-test: the list {text!r} has {found} failures of its form, not {expected}")
    return failures


def tracked_source_paths():
    output = subprocess.check_output(["git", "ls-files", f"{SOURCE_DIRECTORY}/*.rs"], cwd=REPO_ROOT, text=True)
    return sorted(output.splitlines())


def parse_list(text):
    """The paths of a list given as its text, and the failures of its form. Blank lines and comment lines separate the
    list into sections, whose entries are sorted. Each entry gives its reason after a `#`, and no path is listed
    twice."""
    sections = [[]]
    failures = []
    for number, line in enumerate(text.splitlines(), 1):
        line = line.strip()
        if not line or line.startswith("#"):
            sections.append([])
            continue
        path, _, reason = line.partition("#")
        path = path.strip()
        if not reason.strip():
            failures.append(f"line {number}: `{path}` gives no reason after a `#`.")
        sections[-1].append(path)
    for section in sections:
        if section != sorted(section):
            failures.append(f"the section that starts with `{section[0]}` is not sorted.")
    paths = [path for section in sections for path in section]
    for path in sorted({path for path in paths if paths.count(path) > 1}):
        failures.append(f"`{path}` is listed more than once.")
    return paths, failures


def listed_paths():
    return parse_list(LIST_PATH.read_text(encoding="utf-8"))[0]


def raw_script_values_kept(path, source, text):
    """The failures of a file off the list, given as its path, its source and its text without comments and strings:
    the promises that it settles raw, and the raw script values that its structs, its enums and its aliases keep."""
    for match in RAW_SCRIPT_VALUE_DELIVERY.finditer(text):
        line = text.count("\n", 0, match.start()) + 1
        yield (
            f"{path}:{line}: `{match.group(0)}` hands script a raw value without converting it for the world of "
            "the script. Settle and react to the promise through StoredPromise, from crate::bindings::world."
        )
    for line, field in raw_script_value_fields(source):
        yield (
            f"{path}:{line}: a struct or an enum keeps the raw script value type `{field}`, which "
            "the file could return to script of another wrapper world. Keep a value as StoredValue and a "
            "promise as StoredPromise, from crate::bindings::world, and load() it with the context of the "
            "call that returns it."
        )
    for line, aliased in raw_script_value_aliases(source):
        yield (
            f"{path}:{line}: a type alias names the raw script value type `{aliased}`, which hides it from this "
            "check in the structs and the enums that use the alias. Name StoredValue or StoredPromise instead."
        )


def main():
    failures = self_test()
    if "--self-test" in sys.argv[1:]:
        for failure in failures:
            print(failure)
        return 1 if failures else 0

    listed, list_failures = parse_list(LIST_PATH.read_text(encoding="utf-8"))
    for failure in list_failures:
        failures.append(f"{LIST_PATH.relative_to(REPO_ROOT)}: {failure}")

    paths = tracked_source_paths()
    for path in sorted(set(listed) - set(paths)):
        failures.append(f"{path}: the file is on the list but does not exist; remove it from the list.")

    for path in sorted(BRAND_FILES):
        for line, method in coercions_of_branded_types((REPO_ROOT / path).read_text(encoding="utf-8")):
            failures.append(
                f"{path}:{line}: `{method}` coerces a branded value. Convert a value to its IDL type in the realm "
                "that it comes from, before it crosses, as the typed forms of a callback do."
            )

    for path in paths:
        if path in BRAND_FILES:
            continue
        source = (REPO_ROOT / path).read_text(encoding="utf-8")
        text = without_comments_and_strings(source)
        for match in BRAND_INTERNALS.finditer(text):
            line = text.count("\n", 0, match.start()) + 1
            failures.append(
                f"{path}:{line}: `{match.group(0)}` is internal to crate::bindings::world. Keep a value that outlives "
                "a call as StoredValue or StoredPromise, whose load() converts it for the world of the call."
            )
        if path not in VALUE_OF_OTHER_WORLDS_FILES:
            for match in VALUE_OF_OTHER_WORLDS.finditer(text):
                line = text.count("\n", 0, match.start()) + 1
                failures.append(
                    f"{path}:{line}: `ValueOfOtherWorlds` hands script a value of another world. Only the test hook "
                    "Internals.evaluateInWorld() may, see [ReturnsValuesOfOtherWorlds] in REALM_POLICY.md."
                )
        for line in loads_in_borrows(source):
            failures.append(
                f"{path}:{line}: a stored value loads while a borrow of a cell is held. The load may run script, "
                "which can borrow the cell mutably: copy the stored value out of the borrow, and end the borrow, first."
            )
        for line in stored_values_in_gc_ref_cells(source):
            failures.append(
                f"{path}:{line}: a stored value is kept on its own in a GcRefCell. Keep it in a Cell, whose get() "
                "copies it out, so that no borrow is held when it loads."
            )
        raw_value_failures = list(raw_script_values_kept(path, source, text))
        if path in listed:
            if not raw_value_failures:
                failures.append(
                    f"{path}: the file keeps no raw script value and settles no promise raw any more. Remove it from "
                    f"{LIST_PATH.relative_to(REPO_ROOT)}, so that it cannot start to again."
                )
            continue
        failures.extend(raw_value_failures)

    if failures:
        print("LibWeb's Rust bindings keep or convert raw script values outside of the brand of a wrapper world.")
        print('See Documentation/WrapperArchitecture.md, section "Values of a wrapper world".')
        print()
        for failure in failures:
            print(failure)
        return 1

    return 0


if __name__ == "__main__":
    sys.exit(main())
