# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

from typing import Literal
from typing import Optional

from Utils.webidl_parser import Interface

SecurityCheckType = Literal["method", "getter", "setter"]


# https://html.spec.whatwg.org/multipage/nav-history-apis.html#crossoriginproperties-(-o-)
# CrossOriginProperties(O) for a Window object O, as [[NeedsGet]] and [[NeedsSet]], or None for an operation.
CROSS_ORIGIN_WINDOW_PROPERTIES: dict[str, Optional[tuple[bool, bool]]] = {
    "window": (True, False),
    "self": (True, False),
    "location": (True, True),
    "close": None,
    "closed": (True, False),
    "focus": None,
    "blur": None,
    "frames": (True, False),
    "length": (True, False),
    "top": (True, False),
    "opener": (True, False),
    "parent": (True, False),
    "postMessage": None,
}


def window_member_is_cross_origin_accessible(interface: Interface, identifier: str, type_: SecurityCheckType) -> bool:
    if interface.name != "Window" or identifier not in CROSS_ORIGIN_WINDOW_PROPERTIES:
        return False
    entry = CROSS_ORIGIN_WINDOW_PROPERTIES[identifier]
    if type_ == "method":
        return entry is None
    if type_ == "getter":
        return entry is not None and entry[0]
    return entry is not None and entry[1]


# https://html.spec.whatwg.org/multipage/nav-history-apis.html#crossoriginproperties-(-o-)
# CrossOriginProperties(O) for a Location object O, likewise.
CROSS_ORIGIN_LOCATION_PROPERTIES: dict[str, Optional[tuple[bool, bool]]] = {
    "href": (False, True),
    "replace": None,
}


def cross_origin_functions(interface_name: str) -> list[tuple[str, str]]:
    """The functions of the cross-origin properties of a Window or a Location, as the identifier of each with "getter",
    "setter" or "method", which the Rust bindings implement and LibWeb's C++ names by their numbers in this list, its
    WindowCrossOriginFunction or LocationCrossOriginFunction."""
    properties = CROSS_ORIGIN_WINDOW_PROPERTIES if interface_name == "Window" else CROSS_ORIGIN_LOCATION_PROPERTIES
    functions = []
    for identifier, entry in properties.items():
        if entry is None:
            functions.append((identifier, "method"))
            continue
        if entry[0]:
            functions.append((identifier, "getter"))
        if entry[1]:
            functions.append((identifier, "setter"))
    return functions


def cross_origin_function_enumerator(identifier: str, kind: str) -> str:
    """The enumerator that names a function of a cross-origin property."""
    name = identifier[0].upper() + identifier[1:]
    return name if kind == "method" else f"{name}{kind.capitalize()}"


def write_cross_origin_function_declarations(out, interface_name: str) -> None:
    """The functions of the cross-origin properties of a Window or a Location, which the Rust bindings implement, as
    LibWeb's C++ names them."""
    enumerators = "".join(
        f"    {cross_origin_function_enumerator(identifier, kind)},\n"
        for identifier, kind in cross_origin_functions(interface_name)
    )
    out.write(
        f"""enum class {interface_name}CrossOriginFunction : u8 {{
{enumerators}}};

// NB: The runtime calls a raw native function of either language the same way, see native_function_to_abi().
extern "C" JS::NativeFunctionPointer web_rust_{interface_name.lower()}_cross_origin_function({interface_name}CrossOriginFunction);

"""
    )


def on_the_window(call: str) -> str:
    return f"HTML::invoke_on_window(idl_object, remote_window.ptr(), [&](auto& window) {{ return {call}; }})"
