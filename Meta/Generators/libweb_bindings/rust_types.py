# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

# The Rust types of IDL values, for the Rust bindings of the interfaces implemented in Rust. They cover the types that
# those interfaces use so far; every other type is an error.

import re

from collections.abc import Iterable
from collections.abc import Iterator
from contextlib import contextmanager
from dataclasses import replace
from functools import lru_cache
from pathlib import Path
from typing import FrozenSet
from typing import List
from typing import Optional
from typing import Set
from typing import Tuple

from Generators.libweb_bindings.context import GenerationContext
from Utils.utils import string_to_cpp_enum_name
from Utils.utils import title_case_to_snake_case
from Utils.webidl_parser import Dictionary
from Utils.webidl_parser import Enumeration
from Utils.webidl_parser import IDLParameterizedType
from Utils.webidl_parser import IDLType
from Utils.webidl_parser import IDLUnionType
from Utils.webidl_parser import Interface
from Utils.webidl_parser import Operation
from Utils.webidl_parser import OperationParameter
from Utils.webidl_parser import Parser
from Utils.webidl_parser import SpecialOperation

# The typed arrays, whose names are the variants of the runtime's TypedArrayKind.
TYPED_ARRAY_NAMES = {
    "Int8Array",
    "Uint8Array",
    "Uint8ClampedArray",
    "Int16Array",
    "Uint16Array",
    "Int32Array",
    "Uint32Array",
    "BigInt64Array",
    "BigUint64Array",
    "Float16Array",
    "Float32Array",
    "Float64Array",
}

# The extended attributes of a type or a parameter that the Rust bindings handle.
SUPPORTED_TYPE_EXTENDED_ATTRIBUTES = {
    "AllowShared",
    "AllowResizable",
    "Clamp",
    "EnforceRange",
    "FlyString",
    "LegacyNullToEmptyString",
}

# The integer types, with the Rust type of their values.
INTEGER_TYPES = {
    "octet": "u8",
    "short": "i16",
    "unsigned short": "u16",
    "long": "i32",
    "unsigned long": "u32",
    "long long": "i64",
    "unsigned long long": "u64",
}

# The floating point types, with the Rust type of their values.
FLOATING_POINT_TYPES = {"float": "f32", "unrestricted float": "f32", "double": "f64", "unrestricted double": "f64"}

# The types whose values are plain data, with the Rust type of their values. None of these Rust types is or holds a
# cell, which holds_cells() relies on.
PLAIN_DATA_TYPES = {
    "ByteString": "ByteString",
    "CSSOMString": "Utf16String",
    "DOMString": "Utf16String",
    "USVString": "UsvString",
    "boolean": "bool",
    "undefined": "()",
    **INTEGER_TYPES,
    **FLOATING_POINT_TYPES,
}

# The unions that the bindings runtime has a type for, by the name of the typedef that names the union.
RUNTIME_UNION_TYPES = {"ArrayBufferView": "ArrayBufferView", "BufferSource": "BufferSource"}

# The unions that no typedef names and more than one interface's IDL uses, whose enums the bindings runtime defines,
# by their type name.
SHARED_UNNAMED_UNIONS = {
    "DOMStringOrDOMStringSequence": "crate::bindings::conversions",
    "NodeOrDOMString": "crate::bindings::dom_node",
    "SetHTMLUnsafeOptionsOrTrustedHTMLParserOptions": "crate::trusted_types::trusted_html_parser_options",
    "TrustedHTMLOrDOMString": "crate::trusted_types::trusted_html",
    "TrustedScriptOrDOMString": "crate::trusted_types::trusted_script",
    "TrustedScriptURLOrUSVString": "crate::trusted_types::trusted_script_url",
}

# The shared unions whose node members the bindings always hold as DomNode handles (see dom_node_handles()). The IDL
# uses each only for parameters, whose nodes the arguments of the call keep alive, so a Vec of them hides no cell from
# the collector that it would otherwise reach only through the Vec.
DOM_NODE_HANDLE_UNIONS = {"NodeOrDOMString"}

DECIMAL_LITERAL = re.compile(r"-?[0-9]+(\.[0-9]+)?([eE][-+]?[0-9]+)?")

# https://webidl.spec.whatwg.org/#prod-integer
INTEGER_LITERAL = re.compile(r"-?([1-9][0-9]*|0[Xx][0-9A-Fa-f]+|0[0-7]*)")


class UnsupportedByRustBindings(Exception):
    pass


def idl_integer_value(literal: Optional[str], idl_type_name: str) -> Optional[int]:
    """The value of an integer token of the IDL, or None if the token is not one or its value is not one of the
    integer type."""
    if literal is None or not INTEGER_LITERAL.fullmatch(literal):
        return None
    digits = literal.removeprefix("-")
    if digits[:2] in ("0x", "0X"):
        magnitude = int(digits, 16)
    elif digits.startswith("0"):
        magnitude = int(digits, 8)
    else:
        magnitude = int(digits, 10)
    integer = -magnitude if literal.startswith("-") else magnitude
    rust_integer_type = INTEGER_TYPES[idl_type_name]
    bits = int(rust_integer_type[1:])
    if rust_integer_type.startswith("u"):
        lowest, highest = 0, 2**bits - 1
    else:
        lowest, highest = -(2 ** (bits - 1)), 2 ** (bits - 1) - 1
    if not lowest <= integer <= highest:
        return None
    return integer


def rust_integer_literal(literal: Optional[str], idl_type_name: str) -> Optional[str]:
    """The Rust literal of the value of an integer token of the IDL, if it is a value of the integer type."""
    integer = idl_integer_value(literal, idl_type_name)
    return None if integer is None else f"{integer}_{INTEGER_TYPES[idl_type_name]}"


def is_implemented_in_rust(interface: Optional[Interface]) -> bool:
    return interface is not None and interface.extended_attributes.get("ImplementedIn") == "Rust"


def is_member_implemented_in_rust(member) -> bool:
    """Whether an attribute or an operation of an interface implemented in C++ is [ImplementedIn=Rust]: its bindings
    and its steps are Rust code, which the C++ bindings call to define it on the interface prototype object. A member
    with [RustBindings] has Rust bindings too, whose steps are C++, see has_cpp_steps()."""
    return member.extended_attributes.get("ImplementedIn") == "Rust" or has_cpp_steps(member)


def without_rust_bindings(interface: Interface, member: str) -> RuntimeError:
    """The error for a member of an interface that has no Rust bindings, which every member that JS can call needs: the
    C++ bindings define the properties of the members, but write no native functions."""
    return RuntimeError(
        f"{interface.path}: {interface.name}.{member} needs Rust bindings, such as those that [RustBindings] gives it"
    )


def has_cpp_steps(member) -> bool:
    """Whether an attribute or an operation of an interface implemented in C++ is [RustBindings], which an interface
    with [RustBindings] gives its members: its bindings are Rust code that checks the this value and converts the
    arguments, and its steps are the C++ method of the implementation, which the Rust bindings call through one
    export per interface, rust_cpp_steps.cpp_steps_export(). The export converts the result to a JS value."""
    return "RustBindings" in member.extended_attributes


# The interfaces of the global objects, and of WorkerGlobalScope that the worker global objects inherit from, whose
# members can be [ImplementedIn=Rust], with the flag of the C++ EventTarget core that tells their objects apart. The
# Rust bindings hold the object such a member runs on as a DomEventTarget.
GLOBAL_SCOPE_EVENT_TARGET_FLAGS = {
    "Window": "EVENT_TARGET_IS_WINDOW",
    "WorkerGlobalScope": "EVENT_TARGET_IS_WORKER_GLOBAL_SCOPE",
    "DedicatedWorkerGlobalScope": "EVENT_TARGET_IS_DEDICATED_WORKER_GLOBAL_SCOPE",
    "SharedWorkerGlobalScope": "EVENT_TARGET_IS_SHARED_WORKER_GLOBAL_SCOPE",
    "ServiceWorkerGlobalScope": "EVENT_TARGET_IS_SERVICE_WORKER_GLOBAL_SCOPE",
}


def global_scope_event_target_flag(interface: Optional[Interface]) -> Optional[str]:
    """The flag of the C++ EventTarget core of the objects of a global interface, or of WorkerGlobalScope, whose members
    the Rust bindings can implement."""
    if interface is None:
        return None
    return GLOBAL_SCOPE_EVENT_TARGET_FLAGS.get(interface.name)


def is_stringifier_implemented_in_rust(interface: Interface) -> bool:
    """Whether the stringifier of an interface implemented in C++ is implemented in Rust: one that is no attribute where
    it is [ImplementedIn=Rust], and one that is an attribute where the attribute is. The Rust bindings define its
    toString()."""
    stringifier = interface.stringifier
    if stringifier is None:
        return False
    if stringifier.attribute is not None:
        return is_member_implemented_in_rust(stringifier.attribute)
    return is_member_implemented_in_rust(stringifier)


def is_cpp_getter(attribute) -> bool:
    """Whether an [ImplementedIn=Rust] attribute of an interface implemented in C++ is [CppGetter]: its getter returns
    the object that the C++ getter of the attribute returns, through an export that the C++ bindings generate, so its
    Rust bindings need no Rust implementation."""
    return "CppGetter" in attribute.extended_attributes


def cpp_getter_export(interface: Interface) -> str:
    """The export of the C++ bindings of an interface through which the Rust bindings of its [CppGetter] attributes
    get their objects, by the number of the attribute among them."""
    return f"web_bindings_{title_case_to_snake_case(interface.name)}_cpp_getter"


def cpp_getter_attributes(interface: Interface) -> List:
    """The [CppGetter] attributes of an interface implemented in C++, in the order that numbers them."""
    return [
        attribute
        for attribute in interface.regular_attributes
        if is_member_implemented_in_rust(attribute) and is_cpp_getter(attribute)
    ]


def rust_member_definition_entry_point(interface: Interface, member) -> str:
    """The function of the Rust module of an interface implemented in C++ that defines an [ImplementedIn=Rust] member
    of the interface on its interface prototype object."""
    # NB: A stringifier that is no attribute defines toString().
    name = getattr(member, "name", "toString")
    return f"define_member_{title_case_to_snake_case(name)}"


def cpp_constructors(interface: Optional[Interface]) -> List:
    """The constructors of an interface implemented in C++ whose Rust bindings convert the arguments and call the C++
    steps through the export of the interface, see rust_cpp_steps.cpp_steps_export(). An [HTMLConstructor] takes no
    arguments, and its C++ bindings run its steps."""
    if interface is None or is_implemented_in_rust(interface) or interface.is_namespace:
        return []
    if interface.is_callback_interface:
        return []
    return [
        constructor
        for constructor in interface.constructors
        if "HTMLConstructor" not in constructor.extended_attributes
    ]


def is_constructor_implemented_in_rust(constructor) -> bool:
    """Whether the constructor of an interface implemented in C++ is [ImplementedIn=Rust]: its steps are Rust code that
    creates the C++ object, whose wrapper the Rust bindings then create, see write_rust_cpp_constructors()."""
    return constructor.extended_attributes.get("ImplementedIn") == "Rust"


def legacy_factory_function(interface: Optional[Interface]) -> Optional[Tuple[str, List[OperationParameter]]]:
    """The name and the parameters of the [LegacyFactoryFunction] of an interface implemented in C++, whose Rust
    bindings convert the arguments and create the wrapper of the object that the Rust steps create, see
    write_rust_legacy_factory_function(). https://webidl.spec.whatwg.org/#LegacyFactoryFunction"""
    if interface is None or is_implemented_in_rust(interface):
        return None
    legacy_factory_function = interface.extended_attributes.get("LegacyFactoryFunction")
    if not legacy_factory_function:
        return None
    name, opening_parenthesis, rest_of_argument_list = legacy_factory_function.partition("(")
    parameters = []
    if opening_parenthesis:
        argument_list = opening_parenthesis + rest_of_argument_list
        parameters = Parser(interface.path, argument_list).parse_parenthesized_parameters()
    return name.strip(), parameters


def rust_legacy_factory_function_entry_point(name: str) -> str:
    """The entry point of the Rust bindings that the legacy factory function with the name runs when it is
    constructed."""
    return f"web_rust_{title_case_to_snake_case(name)}_legacy_factory_function_construct"


def has_rust_bindings_module(interface: Optional[Interface]) -> bool:
    """Whether the Rust bindings have a module for an interface implemented in C++: for its [ImplementedIn=Rust] and
    [RustBindings] members, its constructor, see cpp_constructors(), or its legacy factory function, see
    legacy_factory_function()."""
    return (
        rust_implemented_members(interface) is not None
        or bool(cpp_constructors(interface))
        or legacy_factory_function(interface) is not None
    )


def rust_cpp_constructor_entry_point(interface: Interface) -> str:
    """The entry point of the Rust bindings that constructs an object of an interface implemented in C++, which the
    construct() of the C++ bindings of the interface object calls."""
    return f"web_rust_{title_case_to_snake_case(interface.name)}_construct"


def rust_static_operation_definition_entry_point(interface: Interface, operation) -> str:
    """The function of the Rust module of an interface implemented in C++ that defines a [RustBindings] static operation
    of the interface on its interface object."""
    return f"define_static_member_{title_case_to_snake_case(operation.name)}"


def cpp_defines_rust_attribute(attribute) -> bool:
    """Whether the C++ bindings define an attribute of an interface implemented in C++ that the Rust bindings implement,
    with the functions that rust_attribute_function() names: an unforgeable one, which every object of the interface
    has, without calling into Rust for each, and a [DirectGetter] one whose steps are C++, whose getter the engine
    skips by reading the C++ object at an offset that only C++ knows."""
    return "LegacyUnforgeable" in attribute.extended_attributes or (
        "DirectGetter" in attribute.extended_attributes and has_cpp_steps(attribute)
    )


def rust_attribute_function(interface: Interface, attribute, kind: str) -> str:
    """The static of the Rust module of an interface that holds the getter or the setter, as `kind` says, of an
    attribute that the interface objects define by it, see cpp_defines_rust_attribute()."""
    return f"{title_case_to_snake_case(attribute.name)}_{kind}".upper()


def named_special_operations(interface: Interface) -> List[SpecialOperation]:
    """The special operations of an interface that have an identifier, for each of which the interface prototype object
    has a regular operation too, https://webidl.spec.whatwg.org/#idl-special-operations"""
    return [
        special_operation
        for special_operation in (
            interface.indexed_property_getter,
            interface.named_property_getter,
            interface.named_property_setter,
            interface.named_property_deleter,
        )
        if special_operation is not None and special_operation.name
    ]


def special_operation_as_operation(special_operation: SpecialOperation) -> Operation:
    """The regular operation of a special operation with an identifier."""
    return Operation(
        special_operation.name,
        special_operation.return_type,
        special_operation.parameters,
        special_operation.extended_attributes,
    )


def rust_implemented_members(interface: Optional[Interface]) -> Optional[Interface]:
    """The interface implemented in C++ with only its members that are [ImplementedIn=Rust], without that extended
    attribute, which is what the Rust bindings write bindings for. None if it has no such member."""
    if interface is None or is_implemented_in_rust(interface):
        return None
    attributes = [attribute for attribute in interface.regular_attributes if is_member_implemented_in_rust(attribute)]
    operations = [operation for operation in interface.regular_operations if is_member_implemented_in_rust(operation)]
    # NB: The Rust bindings write the regular operation of a special operation with an identifier as any other.
    operations.extend(
        special_operation_as_operation(special_operation)
        for special_operation in named_special_operations(interface)
        if is_member_implemented_in_rust(special_operation)
    )
    static_operations = [
        operation for operation in interface.static_operations if is_member_implemented_in_rust(operation)
    ]
    stringifier = interface.stringifier if is_stringifier_implemented_in_rust(interface) else None
    if not attributes and not operations and not static_operations and stringifier is None:
        return None

    def without_implemented_in(member):
        extended_attributes = dict(member.extended_attributes)
        # NB: A stringifier that is an attribute is implemented where the attribute is, which carries the extended
        #     attribute.
        extended_attributes.pop("ImplementedIn", None)
        return replace(member, extended_attributes=extended_attributes)

    return replace(
        interface,
        extended_attributes={},
        parent_name="",
        constants=[],
        regular_attributes=[without_implemented_in(attribute) for attribute in attributes],
        static_attributes=[],
        regular_operations=[without_implemented_in(operation) for operation in operations],
        static_operations=[without_implemented_in(operation) for operation in static_operations],
        constructors=[],
        stringifier=without_implemented_in(stringifier) if stringifier is not None else None,
        iterable=None,
        async_iterable=None,
        named_property_getter=None,
        indexed_property_getter=None,
        named_property_setter=None,
        named_property_deleter=None,
        indexed_property_setter=None,
        maplike=None,
        setlike=None,
    )


# The interfaces implemented in C++ that an interface implemented in Rust can inherit from
# (Libraries/LibWeb/Bindings/RustEventTarget.h).
CPP_PARENT_INTERFACES = ("EventTarget", "Event", "UIEvent")


def cpp_ancestor(interface: Interface, context: GenerationContext) -> Optional[Interface]:
    """The interface implemented in C++ that the interface inherits from, through any number of interfaces
    implemented in Rust, if any."""
    ancestor = context.interfaces.get(interface.parent_name)
    while ancestor is not None and is_implemented_in_rust(ancestor):
        ancestor = context.interfaces.get(ancestor.parent_name)
    return ancestor


# The interfaces implemented in C++, other than those of nodes, ranges and event targets, whose Rust bindings hold the
# nodes they receive and return as DomNode handles, see dom_node_handles(): the maps and collections of nodes, and the
# internals of an element.
NODE_HANDLE_INTERFACES = {"ElementInternals", "HTMLCollection", "NamedNodeMap"}


def holds_dom_node_handles(interface: Interface, context: GenerationContext) -> bool:
    """Whether the Rust bindings of the members of an interface implemented in C++ hold the nodes they receive and
    return as DomNode handles, and its ranges as DomRange handles, see dom_node_handles()."""
    return (
        node_class_name(interface, context) is not None
        or range_interface_name(interface, context) is not None
        or interface.name == "EventTarget"
        or global_scope_event_target_flag(interface) is not None
        or interface.name in NODE_HANDLE_INTERFACES
    )


def wrapper_host_class_checks_this(interface: Interface, context: GenerationContext) -> bool:
    """Whether the Rust bindings of the members of an interface implemented in C++ that are [ImplementedIn=Rust] check
    their this value against the host class of the interface's wrappers, without calling into C++: only a wrapper of an
    object of the interface has that host class or one that derives from it, the host class of the wrappers of an
    interface that inherits from it, and its object is no global object or node or range, whose members check their
    this value as they do on every interface of their kind."""
    return (
        not is_implemented_in_rust(interface)
        and rust_implemented_members(interface) is not None
        and "Global" not in interface.extended_attributes
        and global_scope_event_target_flag(interface) is None
        and interface.name != "EventTarget"
        and node_class_name(interface, context) is None
        and range_interface_name(interface, context) is None
    )


def node_class_name(interface: Optional[Interface], context: GenerationContext) -> Optional[str]:
    """The name of the DOM::NodeClassId of the nodes of the interface, if it is Node or inherits from it: the C++
    class of an interface's nodes has the interface's name (DOM/NodeClasses.json)."""
    ancestor = interface
    while ancestor is not None:
        if ancestor.name == "Node":
            assert interface is not None
            return interface.name
        ancestor = context.interfaces.get(ancestor.parent_name)
    return None


def range_interface_name(interface: Optional[Interface], context: GenerationContext) -> Optional[str]:
    """The name of the libweb_rust RangeInterface that the ranges of the interface implement, if it is AbstractRange or
    inherits from it."""
    ancestor = interface
    while ancestor is not None:
        if ancestor.name == "AbstractRange":
            assert interface is not None
            return interface.name
        ancestor = context.interfaces.get(ancestor.parent_name)
    return None


# Whether the bindings being written hold the nodes of the node interfaces as DomNode handles, and the ranges of the
# range interfaces as DomRange handles, which they do in the bindings of the members of a node, range or event target
# interface that are implemented in Rust (see dom_node_handles()).
_holds_dom_node_handles = False


@contextmanager
def dom_node_handles() -> Iterator[None]:
    """While the bindings of the members of a node, range or event target interface are written, the values of a
    node interface are DomNode handles, the nodes themselves, and those of a range interface DomRange handles, the
    ranges themselves, rather than wrappers that only C++ can look behind. The values of a callback interface are
    CallbackInterfaceObjects, which make a WebIDL::CallbackType only where the implementation keeps one."""
    global _holds_dom_node_handles
    previous = _holds_dom_node_handles
    _holds_dom_node_handles = True
    try:
        yield
    finally:
        _holds_dom_node_handles = previous


def callback_interface_rust_type() -> str:
    """The Rust type of the values of a callback interface that an implementation receives."""
    return "CallbackInterfaceObject" if _holds_dom_node_handles else "CallbackInterface"


def dom_node_interface(idl_type: IDLType, context: GenerationContext) -> Optional[Interface]:
    """The node interface that the type names, if the bindings being written hold its nodes as DomNode handles."""
    if not _holds_dom_node_handles:
        return None
    interface = cpp_interface(idl_type, context)
    if interface is None or node_class_name(interface, context) is None:
        return None
    return interface


def dom_range_interface(idl_type: IDLType, context: GenerationContext) -> Optional[Interface]:
    """The range interface that the type names, if the bindings being written hold its ranges as DomRange handles."""
    if not _holds_dom_node_handles:
        return None
    interface = cpp_interface(idl_type, context)
    if interface is None or range_interface_name(interface, context) is None:
        return None
    return interface


def is_dom_node_handle_union(idl_type: IDLType, context: GenerationContext) -> bool:
    """Whether the type is one of DOM_NODE_HANDLE_UNIONS."""
    return (
        isinstance(idl_type, IDLUnionType)
        and not union_typedef_names(idl_type, context)
        and idl_type_name(idl_type.without_nullable(), str(idl_type), context) in DOM_NODE_HANDLE_UNIONS
    )


def resolved_dictionary(idl_type: IDLType, context: GenerationContext) -> Optional[Dictionary]:
    return context.dictionaries.get(idl_type.name)


def rust_interface(idl_type: IDLType, context: GenerationContext) -> Optional[Interface]:
    """The interface that the type names, if it is implemented in Rust."""
    if isinstance(idl_type, (IDLParameterizedType, IDLUnionType)):
        return None
    interface = context.interfaces.get(idl_type.name)
    return interface if is_implemented_in_rust(interface) else None


# NB: The modules of the IDL files whose names title_case_to_snake_case() cannot split into their words.
RUST_MODULE_NAMES = {
    "HTMLIFrameElement": "html_iframe_element",
}


def rust_module_path(idl_path: Path) -> str:
    """The Rust module of the hand-written definitions of an IDL file, which follows from its path:
    Encoding/TextEncoder.idl names crate::encoding::text_encoder."""
    parts = idl_path.parts
    namespace = parts[parts.index("LibWeb") + 1]
    module = "webidl" if namespace == "WebIDL" else title_case_to_snake_case(namespace)
    stem = RUST_MODULE_NAMES.get(idl_path.stem, title_case_to_snake_case(idl_path.stem))
    return f"crate::{module}::{stem}"


# The files of the Rust bindings crate that still take, keep and return script values without the brand of a wrapper
# world, see Libraries/LibWeb/Bindings/Rust/src/bindings/world.rs. Meta/Linters/check_libweb_raw_script_values.py
# keeps the list from growing.
RAW_SCRIPT_VALUE_DEFINITIONS_PATH = Path(__file__).resolve().parent / "raw_script_value_definitions.txt"


@lru_cache(maxsize=None)
def raw_script_value_definitions() -> FrozenSet[str]:
    lines = RAW_SCRIPT_VALUE_DEFINITIONS_PATH.read_text(encoding="utf-8").splitlines()
    return frozenset(line.strip() for line in lines if line.strip() and not line.startswith("#"))


# The definitions on the list of RAW_SCRIPT_VALUE_DEFINITIONS_PATH that take, return or hold a script value, which
# check_raw_script_value_definitions() requires of each.
_raw_script_value_definitions_in_use: Set[str] = set()


def brands_script_values(definition_name: str, idl_types: Iterable[IDLType]) -> bool:
    """Whether the hand-written implementation of the interface or the dictionary takes, returns and holds the script
    values of the types with the brand of the wrapper world of the call, which those of every definition do that is
    not on the list of RAW_SCRIPT_VALUE_DEFINITIONS_PATH."""
    if definition_name not in raw_script_value_definitions():
        return True
    if any(is_branded_type(idl_type) or holds_branded_type(idl_type) for idl_type in idl_types):
        _raw_script_value_definitions_in_use.add(definition_name)
    return False


def check_raw_script_value_definitions() -> None:
    """Raises if a definition on the list of RAW_SCRIPT_VALUE_DEFINITIONS_PATH takes, returns and holds no script value
    any more, and could leave it, once all the bindings are written."""
    unused = sorted(raw_script_value_definitions() - _raw_script_value_definitions_in_use)
    if unused:
        raise UnsupportedByRustBindings(
            f"{', '.join(unused)} take, return and hold no script values of the types any, object or a promise type "
            f"in Rust; remove them from {RAW_SCRIPT_VALUE_DEFINITIONS_PATH.name}"
        )


def is_branded_type(idl_type: IDLType) -> bool:
    """Whether a value of the type is a script value that a definition that brands_script_values() takes or returns
    with the brand of a wrapper world: any, object, or a promise type."""
    return idl_type.name in ("any", "object") or is_promise_type(idl_type)


def is_stored_collection_type(idl_type: IDLType) -> bool:
    """Whether the type is a sequence or a frozen array of the type any or object, or a record of promises, whose
    elements the bindings of a member that brands its script values pass as StoredValue or StoredPromise, see
    stored_script_values(): a value of any world, which loads for the world of a call."""
    if not isinstance(idl_type, IDLParameterizedType) or idl_type.nullable:
        return False
    if idl_type.name == "record":
        return is_promise_type(idl_type.parameters[1])
    return (
        idl_type.name in ("sequence", "FrozenArray")
        and not isinstance(idl_type.parameters[0], (IDLParameterizedType, IDLUnionType))
        and idl_type.parameters[0].name in ("any", "object")
    )


def holds_branded_type(idl_type: IDLType) -> bool:
    """Whether a value of the type holds a script value of a branded type deeper than the bindings brand it so far: in a
    sequence, a record or a union."""
    # NB: The type of the value of a promise is not one of the values that the implementation takes or returns.
    if is_promise_type(idl_type):
        return False
    if isinstance(idl_type, IDLUnionType):
        # NB: The member object of a union holds the object as a StoredValue, see write_union_from_js().
        return any(
            (is_branded_type(member_type) and member_type.name != "object") or holds_branded_type(member_type)
            for member_type in idl_type.flattened_member_types()
        )
    return any(is_branded_type(child) or holds_branded_type(child) for child in idl_type.child_types())


def holds_raw_script_value(
    idl_type: IDLType, context: Optional[GenerationContext], enclosing_dictionary_names: FrozenSet[str] = frozenset()
) -> bool:
    """Whether a value of the type holds a script value that reaches the implementation raw, deeper than the bindings
    brand it so far: see holds_branded_type(), or in a member of a dictionary on the list of
    RAW_SCRIPT_VALUE_DEFINITIONS_PATH, also through a sequence, a record, a union or a nullable type, and through the
    members and the inherited dictionaries of any dictionary. A dictionary that is not on the list holds its own members
    of a branded type as StoredValue, see stored_script_values(), and so does a sequence of them, see
    is_stored_collection_type()."""
    if holds_branded_type(idl_type) and not is_stored_collection_type(idl_type):
        return True
    if context is None or is_promise_type(idl_type):
        return False
    for nested_type in idl_type.nested_types():
        dictionary = context.dictionary(nested_type)
        if dictionary is None or dictionary.name in enclosing_dictionary_names:
            continue
        names = enclosing_dictionary_names | {dictionary.name}
        for inherited in context.dictionary_inheritance_stack(dictionary):
            is_listed = inherited.name in raw_script_value_definitions()
            for member in inherited.members:
                if is_listed and is_branded_type(member.type):
                    return True
                if holds_raw_script_value(member.type, context, names):
                    return True
    return False


def check_branded_types_are_supported(
    idl_types: Iterable[IDLType], what: str, context: Optional[GenerationContext] = None
) -> None:
    """Raises if one of the types holds a script value deeper than the bindings brand it so far, see
    holds_raw_script_value(). A dictionary that is not on the list holds its script values as StoredValue, see
    stored_script_values()."""
    for idl_type in idl_types:
        if holds_raw_script_value(idl_type, context):
            raise UnsupportedByRustBindings(
                f"{what} has the type {idl_type}, which holds script values of a wrapper world that the Rust bindings "
                "do not brand yet"
            )


# Whether the bindings being written are those of a dictionary that brands_script_values(), whose members of the types
# any and object hold StoredValues, see stored_script_values().
_stores_script_values = False


@contextmanager
def stored_script_values(enabled: bool = True) -> Iterator[None]:
    """Within this, the Rust type of the IDL values of the types any and object is StoredValue: the dictionaries that
    brands_script_values() keep the script values of their members as StoredValue, which needs no brand, as other code
    than the bindings creates them too, and as the objects that take them keep them."""
    global _stores_script_values
    previous = _stores_script_values
    _stores_script_values = enabled
    try:
        yield
    finally:
        _stores_script_values = previous


def stores_script_values() -> bool:
    return _stores_script_values


def dictionary_stores_script_values(dictionary: Dictionary, context: GenerationContext) -> bool:
    """Whether the struct of the dictionary keeps the script values of its members as StoredValue, which it does unless
    the dictionary is on the list of brands_script_values()."""
    if rust_definition_is_generated():
        return False
    member_types = [member.type for member in dictionary.members]
    if not brands_script_values(dictionary.name, member_types):
        return False
    check_branded_types_are_supported(member_types, f"the dictionary {dictionary.name}", context)
    return True


def cpp_interface(idl_type: IDLType, context: GenerationContext) -> Optional[Interface]:
    """The interface that the type names, if LibWeb implements it in C++."""
    if isinstance(idl_type, (IDLParameterizedType, IDLUnionType)):
        return None
    interface = context.interfaces.get(idl_type.name)
    if interface is None or is_implemented_in_rust(interface):
        return None
    if interface.is_namespace or interface.is_callback_interface:
        return None
    return interface


def is_window_proxy(idl_type: IDLType) -> bool:
    """Whether the type is WindowProxy, which no IDL file defines. Rust holds its values as the objects that scripts
    see."""
    return not isinstance(idl_type, (IDLParameterizedType, IDLUnionType)) and idl_type.name == "WindowProxy"


def typed_callback_return_type(idl_type: IDLType, context: GenerationContext) -> Optional[IDLType]:
    """The return type of the callback function, or of the operation of the callback interface, that the type names, if
    its values are plain data. The implementation gets such a callback as a TypedCallbackFunction or a
    TypedCallbackInterface, which converts the result to the return type in the realm of the callback, before it
    crosses into the world of the caller, and has no method that returns a script value."""
    if isinstance(idl_type, (IDLParameterizedType, IDLUnionType)):
        return None
    callback_function = context.callback_function(idl_type)
    if callback_function is not None:
        return_type = callback_function.return_type
    elif is_callback_interface(idl_type, context):
        operations = context.interfaces[idl_type.name].regular_operations
        if len(operations) != 1:
            return None
        return_type = operations[0].return_type
    else:
        return None
    if isinstance(return_type, (IDLParameterizedType, IDLUnionType)) or return_type.name == "undefined":
        return None
    return return_type if return_type.name in PLAIN_DATA_TYPES else None


def is_callback_interface(idl_type: IDLType, context: GenerationContext) -> bool:
    """Whether the type names a callback interface."""
    if isinstance(idl_type, (IDLParameterizedType, IDLUnionType)):
        return False
    interface = context.interfaces.get(idl_type.name)
    return interface is not None and interface.is_callback_interface


def cpp_interface_name_constant(interface: Interface) -> str:
    """The constant of the generated Rust bindings that is the Web::Bindings::InterfaceName of an interface that
    LibWeb implements in C++."""
    return f"super::cpp_interface_names::{title_case_to_snake_case(interface.name).upper()}"


def is_union_of_cpp_interfaces(idl_type: IDLType, context: GenerationContext) -> bool:
    return isinstance(idl_type, IDLUnionType) and all(
        cpp_interface(member_type, context) is not None for member_type in idl_type.flattened_member_types()
    )


def inheriting_interfaces(interface: Interface, context: GenerationContext) -> List[Interface]:
    """The interfaces that inherit from the interface, through any number of interfaces between them."""
    inheriting = []
    for other in context.interfaces.values():
        ancestor = context.interfaces.get(other.parent_name)
        while ancestor is not None and ancestor.name != interface.name:
            ancestor = context.interfaces.get(ancestor.parent_name)
        if ancestor is not None:
            inheriting.append(other)
    return inheriting


def rust_interface_path(interface: Interface) -> str:
    """The Rust path of the implementation of an interface: crate::encoding::text_encoder::TextEncoder for
    Encoding/TextEncoder.idl."""
    return f"{rust_module_path(interface.path)}::{interface.name}"


def rust_any_interface_path(interface: Interface) -> str:
    """The Rust path of the enum of an object of an interface that others inherit from, which is an object of the
    interface or of any of those, with a variant for each that is named after its interface:
    crate::file_api::blob::AnyBlob for FileAPI/Blob.idl."""
    return f"{rust_module_path(interface.path)}::Any{interface.name}"


# The module of the generated Rust bindings that defines the types of the enumerations, the dictionaries and the unions
# that rust_definition_is_generated() says the bindings define themselves.
GENERATED_DEFINITIONS_MODULE = "crate::bindings::generated::definitions"


# Whether the bindings being written are those of a member whose steps are C++, see cpp_steps_types().
_holds_cpp_steps_types = False


@contextmanager
def cpp_steps_types() -> Iterator[None]:
    """Within this, the Rust types of enumerations, dictionaries and unions are those that the bindings define
    themselves, in GENERATED_DEFINITIONS_MODULE, which the bindings of the members whose steps are C++ convert the
    arguments to: no other Rust code uses them, and they follow the IDL exactly, as the slots that hand their values to
    the C++ steps do, see rust_cpp_steps.py."""
    global _holds_cpp_steps_types
    previous = _holds_cpp_steps_types
    _holds_cpp_steps_types = True
    try:
        yield
    finally:
        _holds_cpp_steps_types = previous


def rust_definition_is_generated() -> bool:
    """Whether the Rust bindings define the types of enumerations, dictionaries and unions themselves, see
    cpp_steps_types()."""
    return _holds_cpp_steps_types


def rust_dictionary_path(dictionary: Dictionary, context: GenerationContext) -> str:
    """The Rust path of the struct of a dictionary, which is in the module of the IDL file that defines the
    dictionary: crate::encoding::text_encoder::TextEncoderEncodeIntoResult."""
    if rust_definition_is_generated():
        return f"{GENERATED_DEFINITIONS_MODULE}::{dictionary.name}"
    for module in context.modules:
        if any(defined.name == dictionary.name for defined in module.dictionaries):
            return f"{rust_module_path(module.path)}::{dictionary.name}"
    raise RuntimeError(f"No module defines the dictionary {dictionary.name}")


def union_typedef_names(idl_type: IDLUnionType, context: GenerationContext) -> List[str]:
    return sorted(
        name
        for name, typedef in context.typedefs.items()
        if typedef.type.without_nullable() == idl_type.without_nullable()
    )


def is_unnamed_union_of_cpp_interfaces(idl_type: IDLType, context: GenerationContext) -> bool:
    """Whether the IDL values of the union are objects of interfaces that LibWeb implements in C++ and nothing says
    which. Their Rust type is that of such an object, which is all an implementation can do with one: hand it on."""
    return (
        isinstance(idl_type, IDLUnionType)
        and is_union_of_cpp_interfaces(idl_type, context)
        and not union_typedef_names(idl_type, context)
    )


def idl_type_name(idl_type: IDLType, what: str, context: Optional[GenerationContext] = None) -> str:
    """The name the Rust bindings give the type: Path2DOrDOMString for (Path2D or DOMString),
    UnrestrictedDoubleSequence for sequence<unrestricted double>. Given the context, a member union that one typedef
    names has the typedef's name: DocumentOrXMLHttpRequestBodyInit for (Document or XMLHttpRequestBodyInit)."""
    if isinstance(idl_type, IDLUnionType):
        if context is not None:
            names = union_typedef_names(idl_type, context)
            if len(names) == 1:
                return f"{names[0]}OrNull" if idl_type.nullable else names[0]
        name = "Or".join(idl_type_name(member_type, what, context) for member_type in idl_type.member_types)
    elif isinstance(idl_type, IDLParameterizedType) and idl_type.name == "record":
        key_type, value_type = idl_type.parameters
        name = f"{idl_type_name(key_type, what, context)}{idl_type_name(value_type, what, context)}Record"
    elif isinstance(idl_type, IDLParameterizedType):
        if idl_type.name != "sequence":
            raise UnsupportedByRustBindings(f"{what} has the type {idl_type}, which the Rust bindings have no name for")
        name = f"{idl_type_name(idl_type.parameters[0], what, context)}Sequence"
    else:
        name = "".join(word[:1].upper() + word[1:] for word in idl_type.name.split(" "))
    return f"{name}OrNull" if idl_type.nullable else name


def member_types_of_interface(interface: Interface) -> List[IDLType]:
    """The types that the attributes, operations and constructors of an interface or a mixin name."""
    types = [attribute.type for attribute in interface.regular_attributes + interface.static_attributes]
    for operation in interface.regular_operations + interface.static_operations:
        types.append(operation.return_type)
        types.extend(parameter.type for parameter in operation.parameters)
    for constructor in interface.constructors:
        types.extend(parameter.type for parameter in constructor.parameters)
    return types


def unnamed_union_idl_path(idl_type: IDLUnionType, context: GenerationContext, what: str) -> Path:
    """The IDL file of a union that no typedef names: the file of the mixin, or else of the interface or the
    dictionary, whose members name it. An interface has the members of the mixins that it includes, so a union that
    a mixin names is the mixin's."""
    union_type = idl_type.without_nullable()

    def name_the_union(types: Iterable[IDLType]) -> bool:
        return any(
            nested_type.without_nullable() == union_type
            for named_type in types
            for nested_type in named_type.nested_types()
        )

    paths = {mixin.path for mixin in context.mixins.values() if name_the_union(member_types_of_interface(mixin))}
    if not paths:
        interfaces = []
        for module in context.modules:
            if module.interface is not None and name_the_union(member_types_of_interface(module.interface)):
                paths.add(module.path)
                interfaces.append(module.interface)
            if any(name_the_union(member.type for member in dictionary.members) for dictionary in module.dictionaries):
                paths.add(module.path)
        # NB: A union that an interface and the interfaces that inherit from it name, as the constructors of
        #     DOMMatrixReadOnly and DOMMatrix do, is the union of the interface that the others inherit from.
        roots = [
            interface
            for interface in interfaces
            if all(other is interface or other in inheriting_interfaces(interface, context) for other in interfaces)
        ]
        if len(roots) == 1 and len(paths) == len(interfaces):
            paths = {roots[0].path}
    if len(paths) != 1:
        raise UnsupportedByRustBindings(
            f"{what} has the union type {idl_type}, which no typedef names and which the IDL files "
            f"{sorted(str(path) for path in paths)} name, so that no one module defines its enum"
        )
    return paths.pop()


def runtime_union_type(idl_type: IDLType, context: GenerationContext) -> Optional[str]:
    """The type of the bindings runtime for the union, if it has one."""
    if not isinstance(idl_type, IDLUnionType):
        return None
    for name, runtime_type in RUNTIME_UNION_TYPES.items():
        typedef = context.typedefs.get(name)
        if typedef is not None and typedef.type.without_nullable() == idl_type.without_nullable():
            return runtime_type
    return None


def union_member_types(idl_type: IDLUnionType, context: GenerationContext) -> List[IDLType]:
    """The flattened member types of the union, except that a union the bindings runtime has a type for is one
    member, as BufferSource is in (BufferSource or Blob or USVString)."""
    member_types: List[IDLType] = []
    for member_type in idl_type.member_types:
        if isinstance(member_type, IDLUnionType) and runtime_union_type(member_type, context) is None:
            member_types.extend(union_member_types(member_type, context))
        else:
            member_types.append(member_type)
    return member_types


def member_other_than_undefined(idl_type: IDLType) -> Optional[IDLType]:
    """The other member of a union of a type and undefined, whose IDL values are those of the type or nothing."""
    if not isinstance(idl_type, IDLUnionType) or idl_type.nullable or len(idl_type.member_types) != 2:
        return None
    others = [member for member in idl_type.member_types if member.name != "undefined"]
    return others[0] if len(others) == 1 else None


def is_named_union(idl_type: IDLType, context: GenerationContext) -> bool:
    """Whether the Rust type of the union is an enum that the module of an IDL file defines, rust_union_path()."""
    return (
        isinstance(idl_type, IDLUnionType)
        and runtime_union_type(idl_type, context) is None
        and member_other_than_undefined(idl_type) is None
        and not is_unnamed_union_of_cpp_interfaces(idl_type, context)
    )


def rust_union_variant(member_type: IDLType, context: Optional[GenerationContext] = None) -> str:
    """The variant of a member of a union in the enum of the union, which has the type name of the member, such as
    DOMString or UnrestrictedDouble. A union has at most one sequence type and one record type, whose variants are
    Sequence and Record. Given the context, a member union that the bindings runtime has a type for has the name of
    that type, BufferSource, as the conversion of the union names it."""
    if context is not None:
        runtime_type = runtime_union_type(member_type, context)
        if runtime_type is not None:
            return runtime_type
    if isinstance(member_type, IDLParameterizedType) and member_type.name == "sequence":
        return "Sequence"
    if isinstance(member_type, IDLParameterizedType) and member_type.name == "record":
        return "Record"
    return idl_type_name(member_type, f"the union member {member_type}")


def rust_enumeration_path(enumeration: Enumeration, context: GenerationContext) -> str:
    """The Rust path of the enum of an enumeration, which is in the module of the IDL file that defines the
    enumeration: crate::web_gl::web_gl_rendering_context::WebGLPowerPreference."""
    if rust_definition_is_generated():
        return f"{GENERATED_DEFINITIONS_MODULE}::{enumeration.name}"
    return f"{rust_module_path(enumeration.path)}::{enumeration.name}"


def rust_enumeration_variant(value: str, enumeration: Enumeration) -> str:
    """The variant of a value of an enumeration in the enum of the enumeration, which the C++ bindings name the same
    way."""
    variant = string_to_cpp_enum_name(value)
    is_plain = value.isascii() and value.isprintable() and '"' not in value and "\\" not in value
    if (
        not is_plain
        or not re.fullmatch(r"(?:[A-Z]|_[0-9])[A-Za-z0-9]*(?:_[A-Z0-9][A-Za-z0-9]*)*", variant)
        or variant == "Self"
    ):
        raise UnsupportedByRustBindings(
            f"The value {value!r} of the enumeration {enumeration.name} has no name that the Rust bindings can give "
            "its variant"
        )
    return variant


def rust_union_path(idl_type: IDLUnionType, context: GenerationContext, what: str) -> str:
    """The Rust path of the enum of a union, which is in the module of the IDL file whose typedef names the union:
    crate::url_pattern::url_pattern::URLPatternInput. The generator resolves typedefs before it converts types, so
    the typedef is found again by its type. A union that no typedef names has its type name, in the module of the
    IDL file that names it: crate::html::path2d::Path2DOrDOMString."""
    names = union_typedef_names(idl_type, context)
    if len(names) > 1:
        raise UnsupportedByRustBindings(f"{what} has the union type {idl_type}, which the typedefs {names} all name")
    if not names:
        type_name = idl_type_name(idl_type.without_nullable(), what, context)
        if rust_definition_is_generated():
            return f"{GENERATED_DEFINITIONS_MODULE}::{type_name}"
        if type_name in SHARED_UNNAMED_UNIONS:
            return f"{SHARED_UNNAMED_UNIONS[type_name]}::{type_name}"
        idl_path = unnamed_union_idl_path(idl_type, context, what)
        return f"{rust_module_path(idl_path)}::{type_name}"
    name = names[0]
    if rust_definition_is_generated():
        return f"{GENERATED_DEFINITIONS_MODULE}::{name}"
    for module in context.modules:
        if any(typedef.name == name for typedef in module.typedefs):
            return f"{rust_module_path(module.path)}::{name}"
    raise RuntimeError(f"No module defines the typedef {name}")


def rust_type(idl_type: IDLType, context: GenerationContext, what: str, is_result: bool = False) -> str:
    """The Rust type of the IDL values of the type. A result is a value that the implementation returns, which it
    creates, so that it knows the interface of an object it returns."""
    unsupported_attributes = set(idl_type.extended_attributes) - SUPPORTED_TYPE_EXTENDED_ATTRIBUTES
    if unsupported_attributes:
        raise UnsupportedByRustBindings(f"{what} has extended attributes {sorted(unsupported_attributes)}")
    if idl_type.nullable:
        return f"Option<{rust_type(idl_type.without_nullable(), context, what, is_result)}>"
    name = idl_type.name
    if isinstance(idl_type, IDLParameterizedType):
        if name in ("sequence", "FrozenArray"):
            element_type = idl_type.parameters[0]
            element = rust_type(element_type, context, what, is_result)
            # NB: A Vec would hide cells that the implementation returns from the collector until they are converted.
            if is_result and holds_cells(element_type, context):
                return f"MarkedVec<'_, {element}>"
            return f"Vec<{element}>"
        if name == "Promise":
            return "crate::bindings::world::StoredPromise" if stores_script_values() else "WebIdlPromise"
        if name == "record":
            key_type, value_type = idl_type.parameters
            if key_type.name not in ("ByteString", "DOMString", "USVString"):
                raise UnsupportedByRustBindings(f"{what} has a record with keys of the type {key_type}")
            return f"Vec<({rust_type(key_type, context, what)}, {rust_type(value_type, context, what)})>"
        raise UnsupportedByRustBindings(f"{what} has the type {idl_type}, which the Rust bindings do not convert yet")
    if "FlyString" in idl_type.extended_attributes:
        if name != "DOMString":
            raise UnsupportedByRustBindings(f"{what} is [FlyString], which only a DOMString may be")
        # NB: A [FlyString] string that the implementation returns converts through the VM's cache of JS strings for
        #     interned strings, as in the C++ bindings. One that it receives is a string like any other, which C++
        #     interns where it keeps it.
        return "Utf16FlyString" if is_result else "Utf16String"
    if name in PLAIN_DATA_TYPES:
        return PLAIN_DATA_TYPES[name]
    if name in ("any", "object") and stores_script_values():
        return "StoredValue"
    if name == "any":
        return "Value"
    if name == "object":
        return "Gc<Object>"
    if name in TYPED_ARRAY_NAMES:
        return "Gc<TypedArrayBase>"
    if name in ("ArrayBuffer", "SharedArrayBuffer"):
        return "Gc<ArrayBuffer>"
    callback_function = context.callback_function(idl_type)
    if callback_function is not None:
        # NB: A callback function value that the implementation receives keeps its callback context, and one that it
        #     returns is a function that it created.
        if is_result:
            return "Gc<FunctionObject>"
        return_type = typed_callback_return_type(idl_type, context)
        if return_type is not None:
            return f"crate::bindings::callback::TypedCallbackFunction<{rust_type(return_type, context, what)}>"
        return "PromiseCallbackFunction" if is_promise_type(callback_function.return_type) else "CallbackFunction"
    if is_callback_interface(idl_type, context):
        # NB: A callback interface value that the implementation returns is the object that it represents.
        if is_result:
            return "Gc<Object>"
        return_type = typed_callback_return_type(idl_type, context)
        if return_type is not None and not _holds_dom_node_handles:
            return f"crate::bindings::callback::TypedCallbackInterface<{rust_type(return_type, context, what)}>"
        return callback_interface_rust_type()
    interface = rust_interface(idl_type, context)
    if interface is not None:
        if inheriting_interfaces(interface, context) and not is_result:
            # NB: An object of such a type is a cell of any of several classes, which Ref<T> cannot express. An object
            #     that an implementation returns is one of exactly the interface, whose cell it created.
            return rust_any_interface_path(interface)
        return f"Ref<{rust_interface_path(interface)}>"
    if dom_node_interface(idl_type, context) is not None:
        return "DomNode"
    if dom_range_interface(idl_type, context) is not None:
        return "DomRange"
    if (
        is_window_proxy(idl_type)
        or cpp_interface(idl_type, context) is not None
        or is_unnamed_union_of_cpp_interfaces(idl_type, context)
    ):
        return "CppInterface"
    dictionary = resolved_dictionary(idl_type, context)
    if dictionary is not None:
        return rust_dictionary_type(dictionary, context)
    enumeration = context.enumeration(idl_type)
    if enumeration is not None:
        return rust_enumeration_path(enumeration, context)
    runtime_type = runtime_union_type(idl_type, context)
    if runtime_type is not None:
        return runtime_type
    optional_member = member_other_than_undefined(idl_type)
    if optional_member is not None:
        return f"Option<{rust_type(optional_member, context, what)}>"
    if isinstance(idl_type, IDLUnionType):
        for member_type in union_member_types(idl_type, context):
            rust_type(member_type, context, what, is_result)
        return rust_union_path(idl_type, context, what)
    raise UnsupportedByRustBindings(f"{what} has the type {idl_type}, which the Rust bindings do not convert yet")


def is_promise_type(idl_type: IDLType) -> bool:
    return isinstance(idl_type, IDLParameterizedType) and idl_type.name == "Promise"


def holds_cells(
    idl_type: IDLType, context: GenerationContext, enclosing_dictionary_names: FrozenSet[str] = frozenset()
) -> bool:
    """Whether the Rust type of the IDL values of the type is or can hold a cell, which a Vec would hide from the
    collector. Only plain data, and what is made of nothing but plain data, holds none: a type that this function
    does not know holds one."""

    def any_holds_cells(idl_types: Iterable[IDLType]) -> bool:
        return any(holds_cells(inner_type, context, enclosing_dictionary_names) for inner_type in idl_types)

    if isinstance(idl_type, IDLUnionType):
        if runtime_union_type(idl_type, context) is not None:
            # NB: The bindings runtime defines the types of its unions by hand, so nothing checks them against the
            #     members of the unions.
            return True
        if is_dom_node_handle_union(idl_type, context):
            # NB: See DOM_NODE_HANDLE_UNIONS.
            return False
        return any_holds_cells(idl_type.flattened_member_types())
    if isinstance(idl_type, IDLParameterizedType):
        if idl_type.name in ("sequence", "FrozenArray", "record"):
            return any_holds_cells(idl_type.parameters)
        return True
    if idl_type.name in PLAIN_DATA_TYPES or context.enumeration(idl_type) is not None:
        return False
    dictionary = resolved_dictionary(idl_type, context)
    if dictionary is None:
        return True
    if dictionary.name in enclosing_dictionary_names:
        # NB: A dictionary that names itself, as it can through a sequence, holds a cell only if a member outside of
        #     that cycle does.
        return False
    return any(
        holds_cells(member.type, context, enclosing_dictionary_names | {dictionary.name})
        for inherited_dictionary in context.dictionary_inheritance_stack(dictionary)
        for member in inherited_dictionary.members
    )


def is_sequence_of_cells(idl_type: IDLType, context: GenerationContext) -> bool:
    """Whether the type is a sequence, or a frozen array, whose elements are or can hold cells, which the bindings
    gather in a MarkedVec for a parameter or the value of an attribute setter."""
    return (
        isinstance(idl_type, IDLParameterizedType)
        and idl_type.name in ("sequence", "FrozenArray")
        and not idl_type.nullable
        and holds_cells(idl_type.parameters[0], context)
    )


def is_record_of_cells(idl_type: IDLType, context: GenerationContext) -> bool:
    """Whether the type is a record whose values are or can hold cells, which the bindings gather in a MarkedVec for a
    parameter."""
    return (
        isinstance(idl_type, IDLParameterizedType)
        and idl_type.name == "record"
        and not idl_type.nullable
        and holds_cells(idl_type.parameters[1], context)
    )


def union_holds_sequence_of_cells(idl_type: IDLType, context: GenerationContext) -> bool:
    """Whether the type is a union with a member that is a sequence of values that are or can hold cells, which the
    enum of the union keeps alive in a MarkedVec, for as long as the reference to the VM that it was converted with
    lives."""
    return isinstance(idl_type, IDLUnionType) and any(
        is_sequence_of_cells(member_type, context) for member_type in idl_type.flattened_member_types()
    )


def dictionary_holds_sequence_of_cells(
    dictionary: Dictionary, context: GenerationContext, enclosing_dictionary_names: FrozenSet[str] = frozenset()
) -> bool:
    """Whether a member of the dictionary is a sequence of values that are or can hold cells, a union with such a
    member, or a dictionary with such a member, which the struct of the dictionary keeps alive in a MarkedVec, for as
    long as the reference to the VM that it was converted with lives."""

    def member_dictionary_holds_sequence_of_cells(idl_type: IDLType) -> bool:
        if isinstance(idl_type, (IDLUnionType, IDLParameterizedType)) or idl_type.nullable:
            return False
        member_dictionary = resolved_dictionary(idl_type, context)
        if member_dictionary is None or member_dictionary.name in enclosing_dictionary_names | {dictionary.name}:
            return False
        return dictionary_holds_sequence_of_cells(
            member_dictionary, context, enclosing_dictionary_names | {dictionary.name}
        )

    # NB: The struct of a dictionary holds that of the dictionary it inherits from, with its lifetime.
    parent = context.dictionaries.get(dictionary.parent_name) if dictionary.parent_name else None
    if parent is not None and dictionary_holds_sequence_of_cells(parent, context, enclosing_dictionary_names):
        return True
    return any(
        is_sequence_of_cells(member.type, context)
        or union_holds_sequence_of_cells(member.type, context)
        or member_dictionary_holds_sequence_of_cells(member.type)
        for member in dictionary.members
    )


def rust_dictionary_type(dictionary: Dictionary, context: GenerationContext) -> str:
    """The Rust type of the struct of a dictionary: its path, with the lifetime of the reference to the VM when the
    dictionary holds a sequence of values that are or can hold cells."""
    path = rust_dictionary_path(dictionary, context)
    if dictionary_holds_sequence_of_cells(dictionary, context):
        return f"{path}<'_>"
    return path


def rust_parameter_type(parameter: OperationParameter, context: GenerationContext, what: str) -> str:
    """The Rust type the implementation receives for the parameter."""
    if parameter.variadic:
        element_type = rust_type(parameter.type, context, what)
        if holds_cells(parameter.type, context):
            return f"MarkedVec<'_, {element_type}>"
        return f"Vec<{element_type}>"
    if is_sequence_of_cells(parameter.type, context):
        assert isinstance(parameter.type, IDLParameterizedType)
        value_type = f"MarkedVec<'_, {rust_type(parameter.type.parameters[0], context, what)}>"
    elif is_record_of_cells(parameter.type, context):
        assert isinstance(parameter.type, IDLParameterizedType)
        key_type, record_value_type = (rust_type(type, context, what) for type in parameter.type.parameters)
        value_type = f"MarkedVec<'_, ({key_type}, {record_value_type})>"
    else:
        value_type = rust_type(parameter.type, context, what)
    if parameter.optional and parameter.default_value is None:
        return f"Option<{value_type}>"
    return value_type
