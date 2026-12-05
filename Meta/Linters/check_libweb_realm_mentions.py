#!/usr/bin/env python3

import collections
import pathlib
import re
import subprocess
import sys

REPO_ROOT = pathlib.Path(__file__).resolve().parents[2]
LIBWEB_ROOT = pathlib.Path("Libraries/LibWeb")

REALM_PATTERN = re.compile(r"JS::Realm|LibJS/Runtime/Realm\.h")

# This check is intentionally coarse: component-level counts cannot see an
# intra-component swap, and it counts JS::Realm spellings rather than realm
# reasoning moved into function bodies. The latter is covered by the separate
# conservative lexical audit metric in Documentation/Wrappers/28-...md.

EXCLUDED_PATH_PARTS = {
    "Bindings",
    "WebIDL",
}

EXCLUDED_PREFIXES = (pathlib.Path("Libraries/LibWeb/HTML/Scripting"),)

CHECKED_SUFFIXES = {
    ".cpp",
    ".h",
    ".mm",
}

# Each entry is:
#   component: (allowed file count, allowed mention count, reason)
#
# This is intentionally exact. If a component goes down, tighten the baseline in
# the same change. If it goes up, justify the architecture change here.
ALLOWED_REALM_MENTIONS = {
    "CSS": (
        0,
        0,
        "CSS Typed OM, parser-facing reification, style-value JS materialization, and setlike/maplike glue",
    ),
    "DOM": (
        1,
        1,
        "Node helpers use callback/materialization realms; "
        "the parseHTMLUnsafe() glue of Document creates its result in the realm of the call",
    ),
    "Fetch": (
        10,
        23,
        "Fetch bodies, headers, requests, responses and response views still materialize JS values/streams; "
        "a fetch that script starts, from fetch() or a Cache, keeps the realm of the call, which may be that of "
        "another world than the main one, and creates the response's body streams in it; "
        "BodyStreamPullSource creates body streams and materializes their pulls and errors on the consumer side, "
        "each in its stream's realm; Body.textStream() creates its empty stream or streaming decoder in the receiver's "
        "realm; the Rust XMLHttpRequest extracts bodies in its relevant realm",
    ),
    "FileAPI": (2, 2, "Blob glue still creates streams and buffers in selected realms"),
    "HTML": (
        13,
        21,
        "HTML algorithms still contain structured serialization, including canvas, navigation transfer/reconstruction, worker/worklet, and event realm use; window postMessage glue supplies principal realms and routes remote messages; "
        "WebRTC's C++ entry points of the Rust structured serialization with transfer take a realm; "
        "the C++ glue of the Rust Storage and of the Rust events creates them in a given realm; "
        "and the exports for the Rust bindings of the global scopes wrap objects in the realm of the call",
    ),
    "ServiceWorker": (
        2,
        7,
        "Cache.addAll() fetches in the realm of the call, the C++ glue of the Rust caches creates the requests and "
        "responses that the Hub gives for a cache operation in the realm that asked for it, and that of the Rust "
        "container reads the settings object of a realm's global",
    ),
    "Streams": (2, 2, "the C++ facade of the Rust streams creates streams and promises in caller-selected realms"),
    "WebGL": (4, 6, "WebGL contexts are created in the realm of their canvas, and their events in it"),
    "WebRTC": (
        8,
        11,
        "peer connections resolve promises of operations in their relevant realm, and encoded frames are constructed "
        "and deserialized in the worker's realm",
    ),
    "XHR": (
        1,
        1,
        "XHR/FormData/FileReader-style paths still materialize JS values and events; the Rust XMLHttpRequest creates "
        "its body in its relevant realm",
    ),
}


def is_excluded(path):
    if path.name.endswith("BindingsGlue.h"):
        return True
    if any(path.is_relative_to(prefix) for prefix in EXCLUDED_PREFIXES):
        return True
    relative_parts = path.relative_to(LIBWEB_ROOT).parts
    return any(part in EXCLUDED_PATH_PARTS for part in relative_parts)


def tracked_libweb_paths():
    output = subprocess.check_output(
        ["git", "ls-files", str(LIBWEB_ROOT)],
        cwd=REPO_ROOT,
        text=True,
    )
    for line in output.splitlines():
        path = pathlib.Path(line)
        if path.suffix in CHECKED_SUFFIXES:
            yield path


def main():
    actual = collections.defaultdict(lambda: [0, 0])

    for path in tracked_libweb_paths():
        if is_excluded(path):
            continue
        text = (REPO_ROOT / path).read_text(encoding="utf-8", errors="ignore")
        mention_count = len(REALM_PATTERN.findall(text))
        if mention_count == 0:
            continue

        component = path.relative_to(LIBWEB_ROOT).parts[0]
        actual[component][0] += 1
        actual[component][1] += mention_count

    failures = []

    for component in sorted(set(actual) | set(ALLOWED_REALM_MENTIONS)):
        actual_counts = tuple(actual.get(component, (0, 0)))
        expected_files, expected_mentions, reason = ALLOWED_REALM_MENTIONS.get(component, (0, 0, "not allowlisted"))
        expected_counts = (expected_files, expected_mentions)
        if actual_counts == expected_counts:
            continue
        failures.append((component, actual_counts, expected_counts, reason))

    if failures:
        print("LibWeb implementation-side realm mention baseline changed.")
        print("Excluded: Bindings/, HTML/Scripting/, WebIDL/, and *BindingsGlue.h.")
        print("Checked pattern: JS::Realm or LibJS/Runtime/Realm.h")
        print()
        for component, actual_counts, expected_counts, reason in failures:
            actual_files, actual_mentions = actual_counts
            expected_files, expected_mentions = expected_counts
            print(
                f"{component}: actual {actual_files} files/{actual_mentions} mentions; "
                f"expected {expected_files} files/{expected_mentions} mentions"
            )
            print(f"  allowlist reason: {reason}")
        print()
        print("If counts decreased, tighten ALLOWED_REALM_MENTIONS in this script.")
        print("If counts increased, justify the new realm use in the allowlist reason.")
    if failures:
        return 1

    print("LibWeb implementation-side realm mention baseline is unchanged.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
