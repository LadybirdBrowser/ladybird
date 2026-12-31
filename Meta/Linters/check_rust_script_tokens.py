#!/usr/bin/env python3

# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

"""Keeps script from running where the types of LibWeb's Rust code say that it cannot, see Rust/src/stage.rs.

Code that can run script, or update style or layout, takes a MayRunScript, which code that is changing the tree cannot
get at. The compiler checks that, but for what the types do not see:

- What a function of C++ or of the bindings does. Each block that declares such functions, and each table of them, says
  that they run no script, as does each function that is installed on its own. One that can is declared with
  script_calls!, or is a ScriptHook in its table.
- Where a MayRunScript comes from. Only entry points make one, which are what C++ and the bindings call.
- That no code in the crate calls an entry point that makes one.
"""

import re
import sys

from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SOURCES = ROOT / "Libraries/LibWeb/Rust/src"

QUIET_BLOCK = "None of these runs script, or updates style or layout."
QUIET_TABLE = "Only a ScriptHook can run script, or update style or layout."
QUIET_FUNCTION = "It runs no script, and updates no style or layout."

# Makes a MayRunScript.
MINT = re.compile(
    r"\b(?:may_run_script(?:_and_node)?|enter_to_run_script|script_from(?:_hostless)?_ffi_entry|MayRunScript(?:::<[^>]*>)?::of(?:_host)?)\b"
)
# The type and the functions above are defined in these.
TOKENS = Path("stage.rs")
ENTRY_TYPES = Path("dom/entry_node.rs")
# Callbacks that only the event loop runs, which are unsafe for anything else to call.
EVENT_LOOP_CALLBACKS = {
    (Path("dom/weak_node.rs"), "with_live_for_script"),
    (Path("html/parser.rs"), "run_deferred_resume_check"),
    (Path("html/unloading_check.rs"), "time_out"),
}

TOKEN_PARAMETER = re.compile(r"&(?:'\w+ )?(?:mut )?(?:crate::stage::)?(?:MainThread|MayRunScript|TreeChange)\b")
CONTEXT_PARAMETER = re.compile(r"\bimpl (?:\w+::)*OnMainThread\b")
FUNCTION = re.compile(r"^[ \t]*((?:pub(?:\([^)]*\))? )?(?:const )?(?:unsafe )?(?:extern \"C\" )?)fn (\w+)", re.M)
FUNCTION_POINTER = re.compile(r"(?:unsafe )?(?:extern \"C\" )?\bfn\(")
FUNCTION_POINTER_ALIAS = re.compile(r"^[ \t]*(?:pub(?:\([^)]*\))? )?type (\w+)(?:<[^=]*>)? =\s*([^;]*);", re.M)
COMMENT_OR_STRING = re.compile(r"//[^\n]*|/\*|b?r(#*)\".*?\"\1|\"(?:\\.|[^\"\\])*\"|'(?:\\[^']+|[^\\'])'", re.DOTALL)
BLOCK_COMMENT_EDGE = re.compile(r"/\*|\*/")
INSTALLED_FUNCTION = re.compile(r"^[ \t]*static \w+: (?:\w+::)*OnceLock<([^=]*)> =", re.M)


def blank(text):
    """The text blanked, in which each offset means the same."""
    return re.sub(r"[^\n]", " ", text)


def without_comments_and_strings(text):
    """The text with comments and the insides of strings blanked, in which each offset means the same."""

    blanked = []
    index = 0
    while match := COMMENT_OR_STRING.search(text, index):
        end = match.end()
        if match.group(0) == "/*":
            # Block comments nest.
            depth = 1
            while depth and (edge := BLOCK_COMMENT_EDGE.search(text, end)):
                depth += 1 if edge.group(0) == "/*" else -1
                end = edge.end()
            if depth:
                end = len(text)
        token = text[match.start() : end]
        blanked += [text[index : match.start()], token if token == '"C"' else blank(token)]
        index = end
    return "".join([*blanked, text[index:]])


def end_of(text, start, opening, closing):
    depth = 0
    for index in range(start, len(text)):
        if text[index] == opening:
            depth += 1
        elif text[index] == closing:
            depth -= 1
            if depth == 0:
                return index
    return len(text)


def functions(code):
    """The functions with a body: the start, the end, the name, the parameters, the body, and whether C++ calls it."""
    for match in FUNCTION.finditer(code):
        index = match.end()
        if code[index : index + 1] == "<":
            depth = 0
            while True:
                if code[index] == "<":
                    depth += 1
                elif code[index] == ">" and code[index - 1] != "-":
                    depth -= 1
                    if depth == 0:
                        break
                index += 1
        parameters = code.index("(", index)
        parameters_end = end_of(code, parameters, "(", ")")
        # The semicolon of an array type, as in `-> [u8; 1]`, does not end the declaration, and nor does a brace in one
        # start the body.
        body = parameters_end + 1
        while body < len(code) and code[body] not in "{;":
            body = end_of(code, body, "[", "]") + 1 if code[body] == "[" else body + 1
        if body >= len(code) or code[body] == ";":
            continue
        end = end_of(code, body, "{", "}")
        yield (
            match.start(),
            end,
            match.group(2),
            code[parameters : parameters_end + 1],
            code[body : end + 1],
            'extern "C"' in match.group(1),
        )


def comment_above(text, start):
    lines = text[:start].splitlines()
    comment = []
    while lines and re.match(r"\s*(//|#\[)", lines[-1]):
        comment.append(lines.pop())
    return " ".join(re.sub(r"^\s*/+!?\s?", "", line) for line in reversed(comment))


def script_entry_points_of(text):
    """The entry points that make a MayRunScript."""
    code = without_comments_and_strings(text)
    for start, _, name, _, body, is_entry_point in functions(code):
        # The attributes of a function start where the item before it ends.
        attributes = code[max(code.rfind(end, 0, start) for end in "{};") + 1 : start]
        if is_entry_point and MINT.search(body) and "no_mangle" in attributes:
            yield name


def check(path, text, script_entry_points):
    file = path.relative_to(SOURCES)
    code = without_comments_and_strings(text)
    for tests in re.finditer(r"^#\[cfg\(test\)\]\n(?:pub(?:\([^)]*\))? )?mod \w+ \{", code, re.M):
        end = end_of(code, tests.end() - 1, "{", "}") + 1
        code = code[: tests.start()] + blank(code[tests.start() : end]) + code[end:]

    def line(offset):
        return text.count("\n", 0, offset) + 1

    for match in re.finditer(r"extern \"C\" \{", code):
        if file == TOKENS:
            break
        block = text[match.end() : end_of(code, match.end() - 1, "{", "}")]
        if QUIET_BLOCK not in re.sub(r"\s+(//\s*)?", " ", block):
            yield line(match.start()), f'Declare what can run script with script_calls!, and say "{QUIET_BLOCK}" here'

    aliases = {match.group(1): match for match in FUNCTION_POINTER_ALIAS.finditer(code)}

    def is_quiet_callback(field):
        names = [name for name in re.findall(r"\w+", field.partition(":")[2]) if name in aliases]
        return "ScriptHook<" not in field and any(
            FUNCTION_POINTER.search(function) and not TOKEN_PARAMETER.search(function)
            for function in [field, *(aliases[name].group(2) for name in names)]
        )

    for match in re.finditer(r"\bstruct \w+(?:<[^>{]*>)? \{", code):
        body = code[match.end() : end_of(code, match.end() - 1, "{", "}")]
        quiet = any(is_quiet_callback(field) for field in re.split(r",\n", body))
        start = code.rfind("\n", 0, match.start()) + 1
        if quiet and QUIET_TABLE not in comment_above(text, start):
            yield line(match.start()), f'Make what can run script a ScriptHook, and say "{QUIET_TABLE}" here'

    for match in INSTALLED_FUNCTION.finditer(code):
        alias = aliases.get(match.group(1))
        declaration = alias or match
        function = alias.group(2) if alias else match.group(1)
        if (
            FUNCTION_POINTER.match(function)
            and "ScriptHook<" not in function
            and not TOKEN_PARAMETER.search(function)
            and QUIET_FUNCTION not in comment_above(text, declaration.start())
        ):
            yield line(declaration.start()), f'Make what can run script a ScriptHook, or say "{QUIET_FUNCTION}" here'

    if file in (TOKENS, ENTRY_TYPES):
        return

    # What names a function without calling it can still get it called, but an import can't.
    code = re.sub(r"^[ \t]*(?:pub(?:\([^)]*\))? )?use [^;]*;", lambda match: blank(match.group(0)), code, flags=re.M)
    found = list(functions(code))
    for match in re.finditer(r"(?<!fn )\b(\w+)\b", code):
        if match.group(1) in script_entry_points:
            yield line(match.start()), f"{match.group(1)}() is for C++ to call. Call the function that it calls"

    for match in MINT.finditer(code):
        around = [function for function in found if function[0] <= match.start() <= function[1]]
        if not around:
            continue
        _, _, name, parameters, body, is_entry_point = max(around)
        if (file, name) in EVENT_LOOP_CALLBACKS:
            continue
        if not is_entry_point and not CONTEXT_PARAMETER.search(parameters):
            yield line(match.start()), f"{name}() is no entry point, so it takes the MayRunScript of its caller"
        elif TOKEN_PARAMETER.search(parameters):
            yield line(match.start()), f"{name}() has a token already"

    for _, _, name, parameters, body, is_entry_point in found:
        if "change_tree(" in body and (is_entry_point or CONTEXT_PARAMETER.search(parameters) or MINT.search(body)):
            yield (
                line(code.index(f"fn {name}")),
                f"{name}() can make another MayRunScript while it changes the tree. Change it in a function of its own",
            )


def main():
    failed = False
    script_entry_points = {name for path in SOURCES.rglob("*.rs") for name in script_entry_points_of(path.read_text())}
    paths = [Path(argument).resolve() for argument in sys.argv[1:]] or sorted(SOURCES.rglob("*.rs"))
    for path in paths:
        if path.suffix != ".rs" or SOURCES not in path.parents or path.name in ("tests.rs", "test_tree.rs"):
            continue
        for line, message in check(path, path.read_text(), script_entry_points):
            print(f"{path.relative_to(ROOT)}:{line}: {message}.")
            failed = True
    if failed:
        sys.exit(1)


if __name__ == "__main__":
    main()
