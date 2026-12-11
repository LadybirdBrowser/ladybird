# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

# The members of the interfaces implemented in C++ that are [RustBindings], see has_cpp_steps(). Their Rust bindings
# check the this value and convert the arguments as they do for any member implemented in Rust, then hand the IDL
# values of the arguments to the C++ steps through one export per interface, which the C++ bindings of the interface
# define. The export calls the function of the member with the number, which reads the arguments, calls the C++ method
# of the implementation and hands up its result, see cpp_steps_result_kind().
#
# The IDL values travel in an array of 64-bit slots, which the Rust bindings fill and the export reads, each type in a
# fixed number of slots: one for a boolean, a number, a string (its AK representation, which the Rust bindings lend for
# the call), an enumeration value (its index), an object, the JS value of an any, the object of an interface, the
# WebIDL::CallbackType of a callback function, or the WebIDL::Promise of a promise type; two for a ByteString and for a sequence (the start and the length of its
# elements, which stay where the Rust bindings hold them, if each is one word that C++ reads in place, or else the index
# of the slots of its first element, which follow the slots of the arguments); the slots of its members, in order, for a
# dictionary; and for a union, a slot with the index of the member whose value it is, then as many slots as its member
# with the most take. A nullable value, and that of an optional parameter or dictionary member without a default value,
# has a slot before its own that says whether it is there. The values whose slots point at memory or cells are the Rust
# bindings' own IDL values, which they keep alive until the export returns.

import itertools

from collections.abc import Iterator
from contextlib import contextmanager
from dataclasses import dataclass
from typing import Dict
from typing import List
from typing import Optional
from typing import TextIO
from typing import Tuple
from typing import Union

from Generators.libweb_bindings.attributes import bindings_attribute_getter_call
from Generators.libweb_bindings.attributes import bindings_attribute_setter_call
from Generators.libweb_bindings.attributes import implementation_attribute_getter_call
from Generators.libweb_bindings.attributes import implementation_attribute_setter_call
from Generators.libweb_bindings.attributes import leading_arguments
from Generators.libweb_bindings.constructors import cpp_construction_steps
from Generators.libweb_bindings.context import GenerationContext
from Generators.libweb_bindings.cpp_types import TypeOptionality
from Generators.libweb_bindings.cpp_types import add_header_includes_for_idl_type
from Generators.libweb_bindings.cpp_types import cpp_name
from Generators.libweb_bindings.cpp_types import cpp_type
from Generators.libweb_bindings.cpp_types import cpp_type_details
from Generators.libweb_bindings.cpp_types import cpp_type_for_idl_type
from Generators.libweb_bindings.cpp_types import cpp_type_for_idl_type_details
from Generators.libweb_bindings.cpp_types import cpp_value_type
from Generators.libweb_bindings.cpp_types import fully_qualified_name_for_interface
from Generators.libweb_bindings.cpp_types import idl_identifier_cpp_name
from Generators.libweb_bindings.cpp_types import idl_implementation_cpp_name
from Generators.libweb_bindings.cpp_types import implementation_header_for_interface
from Generators.libweb_bindings.cpp_types import is_optional_without_default
from Generators.libweb_bindings.glue_headers import bindings_glue_header_for_interface
from Generators.libweb_bindings.includes import GeneratedIncludes
from Generators.libweb_bindings.operations import bindings_operation_call
from Generators.libweb_bindings.operations import bindings_wrapper_header_for_operation
from Generators.libweb_bindings.operations import implementation_operation_call
from Generators.libweb_bindings.realms import cpp_steps_settings_object_realm
from Generators.libweb_bindings.rust_names import rust_identifier
from Generators.libweb_bindings.rust_names import rust_local_name
from Generators.libweb_bindings.rust_types import FLOATING_POINT_TYPES
from Generators.libweb_bindings.rust_types import INTEGER_TYPES
from Generators.libweb_bindings.rust_types import UnsupportedByRustBindings
from Generators.libweb_bindings.rust_types import cpp_constructors
from Generators.libweb_bindings.rust_types import cpp_interface
from Generators.libweb_bindings.rust_types import global_scope_event_target_flag
from Generators.libweb_bindings.rust_types import has_cpp_steps
from Generators.libweb_bindings.rust_types import holds_dom_node_handles
from Generators.libweb_bindings.rust_types import inheriting_interfaces
from Generators.libweb_bindings.rust_types import is_constructor_implemented_in_rust
from Generators.libweb_bindings.rust_types import is_sequence_of_cells
from Generators.libweb_bindings.rust_types import is_window_proxy
from Generators.libweb_bindings.rust_types import named_special_operations
from Generators.libweb_bindings.rust_types import node_class_name
from Generators.libweb_bindings.rust_types import range_interface_name
from Generators.libweb_bindings.rust_types import runtime_union_type
from Generators.libweb_bindings.rust_types import rust_any_interface_path
from Generators.libweb_bindings.rust_types import rust_enumeration_path
from Generators.libweb_bindings.rust_types import rust_enumeration_variant
from Generators.libweb_bindings.rust_types import rust_interface
from Generators.libweb_bindings.rust_types import rust_interface_path
from Generators.libweb_bindings.rust_types import rust_union_path
from Generators.libweb_bindings.rust_types import rust_union_variant
from Generators.libweb_bindings.rust_types import special_operation_as_operation
from Generators.libweb_bindings.rust_types import union_member_types
from Utils.utils import title_case_to_snake_case
from Utils.webidl_parser import Attribute
from Utils.webidl_parser import Constructor
from Utils.webidl_parser import Dictionary
from Utils.webidl_parser import DictionaryMember
from Utils.webidl_parser import IDLParameterizedType
from Utils.webidl_parser import IDLType
from Utils.webidl_parser import IDLUnionType
from Utils.webidl_parser import Interface
from Utils.webidl_parser import Operation
from Utils.webidl_parser import OperationParameter

# The string types, whose values are AK strings in both languages.
STRING_TYPES = {"CSSOMString", "DOMString", "USVString"}

# The element types of the sequences whose Rust elements are one word that the export reads in place, with the C++
# type of that word. The elements of other sequences have slots of their own, see SequenceElements.
SEQUENCE_ELEMENT_WORDS = {
    "any": "u64",
    "boolean": "bool",
    "CSSOMString": "FlatPtr",
    "DOMString": "FlatPtr",
    "USVString": "FlatPtr",
    "octet": "u8",
    "short": "i16",
    "unsigned short": "u16",
    "long": "i32",
    "unsigned long": "u32",
    "long long": "i64",
    "unsigned long long": "u64",
    "float": "float",
    "unrestricted float": "float",
    "double": "double",
    "unrestricted double": "double",
}


# An offset into the slots: a number, or an expression that the generated code computes.
Offset = Union[int, str]


def plus(offset: Offset, count: int) -> Offset:
    if isinstance(offset, int):
        return offset + count
    return f"{offset} + {count}" if count else offset


# NB: The variables of the generated code of one member have numbers of their own, which nested ones would shadow
#     otherwise.
_variable_numbers = itertools.count()


def variable(name: str) -> str:
    return f"{name}_{next(_variable_numbers)}"


def cpp_steps_export(interface: Interface) -> str:
    """The export of the C++ bindings of an interface that runs the C++ steps of its [RustBindings] members."""
    return f"web_bindings_{title_case_to_snake_case(interface.name)}_cpp_steps"


# Whether the value whose slots are being written or read is in a dictionary or a union, see in_definition().
_in_definition = False


@contextmanager
def in_definition() -> Iterator[None]:
    """Within this, the slots are those of a value that a dictionary or a union holds, whose Rust types the bindings
    define outside of the bindings of any interface, so that they hold nodes as CppInterface wrappers."""
    global _in_definition
    previous = _in_definition
    _in_definition = True
    try:
        yield
    finally:
        _in_definition = previous


def receives_dom_node_handles(interface: Interface, context: GenerationContext) -> bool:
    """Whether the Rust bindings of the members of the interface hold the nodes of their arguments as DomNode handles,
    see rust_types.dom_node_handles(), which the export then receives for them. A dictionary or a union holds them as
    wrappers, see in_definition()."""
    return not _in_definition and holds_dom_node_handles(interface, context)


MemberKey = Tuple[str, str, Tuple[str, ...]]


def operation_key(operation: Operation, kind: str = "operation") -> MemberKey:
    return (
        kind,
        operation.name,
        tuple(f"{parameter.type}{parameter.optional}" for parameter in operation.parameters),
    )


@dataclass
class CppStepsMember:
    kind: str
    member: Union[Attribute, Operation, Constructor]


def cpp_steps_members(interface: Interface) -> List[CppStepsMember]:
    """The getters, setters, operations, static operations and constructors whose C++ steps the export runs, in the
    order that numbers them."""
    members = []
    for attribute in interface.regular_attributes:
        if not has_cpp_steps(attribute):
            continue
        members.append(CppStepsMember("getter", attribute))
        if not attribute.readonly:
            members.append(CppStepsMember("setter", attribute))
    for operation in interface.regular_operations:
        if has_cpp_steps(operation):
            members.append(CppStepsMember("operation", operation))
    for special_operation in named_special_operations(interface):
        if has_cpp_steps(special_operation):
            members.append(CppStepsMember("operation", special_operation_as_operation(special_operation)))
    for operation in interface.static_operations:
        if has_cpp_steps(operation):
            if "CreatesPromise" in operation.extended_attributes:
                raise UnsupportedByRustBindings(
                    f"The static operation {interface.name}.{operation.name} is [CreatesPromise], which the C++ steps "
                    "of a static operation do not create a promise for yet"
                )
            members.append(CppStepsMember("static operation", operation))
    for constructor in cpp_constructors(interface):
        if not is_constructor_implemented_in_rust(constructor):
            members.append(CppStepsMember("constructor", constructor))
    return members


def cpp_steps_member_numbers(interface: Interface) -> Dict[MemberKey, int]:
    numbers: Dict[MemberKey, int] = {}
    for number, entry in enumerate(cpp_steps_members(interface)):
        numbers[key_of_member(entry.kind, entry.member)] = number
    return numbers


@dataclass
class SlotValue:
    """A value that the slots hold: of the type, behind as many Rust options as `rust_options` says, and with a slot
    that says whether it is there if `has_presence`."""

    idl_type: IDLType
    rust_options: int

    @property
    def core_type(self) -> IDLType:
        return self.idl_type.without_nullable()

    @property
    def has_presence(self) -> bool:
        # NB: A missing value of the type any is undefined in C++ as well.
        return self.rust_options > 0 and self.core_type.name != "any"


def parameter_slot_value(parameter: OperationParameter) -> SlotValue:
    options = (1 if parameter.type.nullable else 0) + (
        1 if parameter.optional and parameter.default_value is None and not parameter.variadic else 0
    )
    return SlotValue(parameter.type, options)


def dictionary_member_slot_value(member: DictionaryMember) -> SlotValue:
    options = (1 if member.type.nullable else 0) + (1 if is_optional_without_default(member) else 0)
    return SlotValue(member.type, options)


def dictionary_members_in_order(dictionary_name: str, context: GenerationContext) -> List[DictionaryMember]:
    """The members of a dictionary and of those it inherits from, which the slots hold in this order."""
    dictionary = context.dictionaries[dictionary_name]
    return [member for inherited in context.dictionary_inheritance_stack(dictionary) for member in inherited.members]


def is_buffer_source(idl_type: IDLType, context: GenerationContext) -> bool:
    return runtime_union_type(idl_type, context) == "BufferSource"


def is_callback_function(idl_type: IDLType, context: GenerationContext) -> bool:
    """Whether the type is a callback function, whose values are a WebIDL::CallbackType in both languages."""
    return context.callback_function(idl_type) is not None


def core_slot_count(idl_type: IDLType, context: GenerationContext, what: str) -> int:
    if is_buffer_source(idl_type, context):
        return 1
    if isinstance(idl_type, IDLUnionType):
        # NB: A union has a slot with the index of its member, then the slots of the value of that member.
        return 1 + max(
            core_slot_count(member_type, context, what) for member_type in union_member_types(idl_type, context)
        )
    if isinstance(idl_type, IDLParameterizedType):
        if idl_type.name == "Promise":
            return 1
        if idl_type.name == "sequence":
            if not is_sequence_of_words(idl_type):
                # NB: This checks that the export reads the elements.
                element_slot_count(idl_type, context, what)
            return 2
        raise UnsupportedByRustBindings(f"{what} has the type {idl_type}, which the C++ steps do not read yet")
    if idl_type.name == "ByteString":
        return 2
    if context.dictionary(idl_type) is not None:
        return sum(
            slot_count(dictionary_member_slot_value(member), context, f"{what}.{member.name}")
            for member in dictionary_members_in_order(idl_type.name, context)
        )
    return 1


def slot_count(value: SlotValue, context: GenerationContext, what: str) -> int:
    return (1 if value.has_presence else 0) + core_slot_count(value.core_type, context, what)


def is_sequence_of_words(idl_type: IDLParameterizedType) -> bool:
    """Whether the elements of a sequence are one word each that the export reads where the Rust bindings hold them."""
    element_type = idl_type.parameters[0]
    return not element_type.nullable and element_type.name in SEQUENCE_ELEMENT_WORDS


def element_value(idl_type: IDLParameterizedType) -> SlotValue:
    element_type = idl_type.parameters[0]
    return SlotValue(element_type, 1 if element_type.nullable else 0)


def element_slot_count(idl_type: IDLParameterizedType, context: GenerationContext, what: str) -> int:
    """The number of slots of each element of a sequence that is not one of words."""
    return slot_count(element_value(idl_type), context, f"an element of {what}")


def appends_slots(idl_type: IDLType, context: GenerationContext) -> bool:
    """Whether the slots of a value of the type are followed by those of the elements of a sequence that it holds."""
    if is_buffer_source(idl_type, context):
        return False
    if isinstance(idl_type, IDLUnionType):
        return any(appends_slots(member_type, context) for member_type in union_member_types(idl_type, context))
    if isinstance(idl_type, IDLParameterizedType):
        return idl_type.name == "sequence" and not is_sequence_of_words(idl_type)
    if context.dictionary(idl_type) is not None:
        return any(
            appends_slots(member.type, context) for member in dictionary_members_in_order(idl_type.name, context)
        )
    return False


# The Rust side.


def rust_slot_writes(
    value: SlotValue,
    expression: str,
    offset: Offset,
    interface: Interface,
    context: GenerationContext,
    what: str,
    is_parameter: bool,
) -> List[str]:
    """The statements that write the slots of a value from a Rust expression that is a reference to it."""
    if value.rust_options == 0:
        return rust_core_slot_writes(value.core_type, expression, offset, interface, context, what, is_parameter)
    binding = variable("value")
    pattern = binding
    for _ in range(value.rust_options):
        pattern = f"Some({pattern})"
    if not value.has_presence:
        # NB: See SlotValue.has_presence.
        return [
            f"slots[{offset}] = if let {pattern} = {expression} {{ {binding}.to_raw() }} else {{ Value::UNDEFINED.to_raw() }};"
        ]
    inner = rust_core_slot_writes(value.core_type, binding, plus(offset, 1), interface, context, what, False)
    return [f"if let {pattern} = {expression} {{", f"    slots[{offset}] = 1;", *(f"    {line}" for line in inner), "}"]


def rust_core_slot_writes(
    idl_type: IDLType,
    expression: str,
    offset: Offset,
    interface: Interface,
    context: GenerationContext,
    what: str,
    is_parameter: bool,
) -> List[str]:
    name = idl_type.name
    # NB: The expression is a reference, which a match takes as it is and other uses take in parentheses.
    scrutinee = expression
    expression = f"({expression})"
    if is_buffer_source(idl_type, context):
        # NB: The slot holds the object, whose kind C++ finds again.
        return [
            f"slots[{offset}] = match {scrutinee} {{ BufferSource::ArrayBuffer(object) => object.as_ptr() as u64, "
            "BufferSource::DataView(object) => object.as_ptr() as u64, BufferSource::TypedArray(object) => object.as_ptr() as u64 };"
        ]
    if isinstance(idl_type, IDLUnionType):
        path = rust_union_path(idl_type, context, what)
        arms = []
        for index, member_type in enumerate(union_member_types(idl_type, context)):
            binding = variable("member")
            with in_definition():
                inner = rust_core_slot_writes(
                    member_type, binding, plus(offset, 1), interface, context, what, is_parameter
                )
            body = " ".join([f"slots[{offset}] = {index};", *inner])
            arms.append(f"    {path}::{rust_union_variant(member_type, context)}({binding}) => {{ {body} }}")
        return [f"match {scrutinee} {{", *arms, "}"]
    if isinstance(idl_type, IDLParameterizedType) and idl_type.name == "Promise":
        # NB: The slot holds the WebIDL::Promise.
        return [f"slots[{offset}] = {expression}.as_ptr() as u64;"]
    if isinstance(idl_type, IDLParameterizedType):
        core_slot_count(idl_type, context, what)
        assert isinstance(idl_type, IDLParameterizedType)
        if not is_sequence_of_words(idl_type):
            return rust_sequence_element_slot_writes(idl_type, expression, offset, interface, context, what)
        if is_parameter and is_sequence_of_cells(idl_type, context):
            # NB: The values stay borrowed until the end of the block that calls the export.
            values = variable("values")
            return [
                f"let {values} = {expression}.values();",
                f"slots[{offset}] = {values}.as_ptr() as u64;",
                f"slots[{plus(offset, 1)}] = {values}.len() as u64;",
            ]
        if is_sequence_of_cells(idl_type, context):
            raise UnsupportedByRustBindings(
                f"{what} has the type {idl_type}, which the C++ steps only read in a parameter"
            )
        return [
            f"slots[{offset}] = {expression}.as_ptr() as u64;",
            f"slots[{plus(offset, 1)}] = {expression}.len() as u64;",
        ]
    if name == "boolean":
        return [f"slots[{offset}] = u64::from(*{expression});"]
    if name in INTEGER_TYPES:
        return [f"slots[{offset}] = *{expression} as u64;"]
    if name in FLOATING_POINT_TYPES:
        if FLOATING_POINT_TYPES[name] == "f32":
            return [f"slots[{offset}] = f64::from(*{expression}).to_bits();"]
        return [f"slots[{offset}] = {expression}.to_bits();"]
    if name in ("CSSOMString", "DOMString"):
        return [f"slots[{offset}] = {expression}.raw_identity() as u64;"]
    if name == "USVString":
        return [f"slots[{offset}] = {expression}.as_utf16_string().raw_identity() as u64;"]
    if name == "ByteString":
        return [
            f"slots[{offset}] = {expression}.as_bytes().as_ptr() as u64;",
            f"slots[{plus(offset, 1)}] = {expression}.as_bytes().len() as u64;",
        ]
    if name == "any":
        return [f"slots[{offset}] = {expression}.to_raw();"]
    if name == "object":
        return [f"slots[{offset}] = {expression}.as_ptr() as u64;"]
    if is_callback_function(idl_type, context):
        return [f"slots[{offset}] = {expression}.as_ptr() as u64;"]
    enumeration = context.enumeration(idl_type)
    if enumeration is not None:
        path = rust_enumeration_path(enumeration, context)
        arms = " ".join(
            f"{path}::{rust_enumeration_variant(enumeration_value, enumeration)} => {index},"
            for index, enumeration_value in enumerate(enumeration.values)
        )
        return [f"slots[{offset}] = match {scrutinee} {{ {arms} }};"]
    if context.dictionary(idl_type) is not None:
        lines = []
        member_offset = offset
        dictionary = context.dictionaries[name]
        for depth, inherited in enumerate(context.dictionary_inheritance_stack(dictionary)):
            # NB: The struct of a dictionary holds that of the dictionary it inherits from in the field `parent`, and
            #     the inheritance stack starts with the dictionary itself.
            prefix = expression + ".parent" * depth
            for member in inherited.members:
                member_value = dictionary_member_slot_value(member)
                member_what = f"{what}.{member.name}"
                with in_definition():
                    member_lines = rust_slot_writes(
                        member_value,
                        f"&{prefix}.{rust_identifier(member.name)}",
                        member_offset,
                        interface,
                        context,
                        member_what,
                        False,
                    )
                lines.extend(member_lines)
                member_offset = plus(member_offset, slot_count(member_value, context, member_what))
        return lines
    if is_window_proxy(idl_type):
        # NB: The slot holds the HTML::WindowProxy whose exotic object the value is.
        return [f"slots[{offset}] = window_proxy_cell({expression}) as u64;"]
    named_interface = cpp_interface(idl_type, context)
    if named_interface is not None:
        if receives_dom_node_handles(interface, context) and node_class_name(named_interface, context) is not None:
            return [f"slots[{offset}] = {expression}.as_ptr() as u64;"]
        if receives_dom_node_handles(interface, context) and range_interface_name(named_interface, context) is not None:
            raise UnsupportedByRustBindings(
                f"{what} has the range type {idl_type}, which the C++ steps do not read yet"
            )
        # NB: The slot holds the Bindings::Wrappable that the wrapper wraps.
        return [f"slots[{offset}] = {expression}.cell_ptr().as_ptr() as u64;"]
    named_rust_interface = rust_interface(idl_type, context)
    if named_rust_interface is not None:
        inheriting = inheriting_interfaces(named_rust_interface, context)
        if not inheriting:
            return [f"slots[{offset}] = {expression}.as_ptr() as u64;"]
        # NB: The value is an object of the interface or of one that inherits from it, whose cell C++ holds as one of
        #     the interface.
        path = rust_any_interface_path(named_rust_interface)
        arms = " ".join(
            f"{path}::{variant.name}(object) => object.as_ptr() as u64,"
            for variant in [named_rust_interface, *inheriting]
        )
        return [f"slots[{offset}] = match {scrutinee} {{ {arms} }};"]
    raise UnsupportedByRustBindings(f"{what} has the type {idl_type}, which the C++ steps do not read yet")


def rust_sequence_element_slot_writes(
    idl_type: IDLParameterizedType,
    expression: str,
    offset: Offset,
    interface: Interface,
    context: GenerationContext,
    what: str,
) -> List[str]:
    """The statements that append the slots of the elements of a sequence that is not one of words to the slots, and
    write the index of the first and their number to the slots of the sequence."""
    value = element_value(idl_type)
    count = element_slot_count(idl_type, context, what)
    elements = variable("elements")
    start = variable("start")
    index = variable("index")
    element = variable("element")
    base = variable("base")
    # NB: The elements of a sequence of values that are or can hold cells are in a MarkedVec, which lends them.
    source = f"{expression}.values()" if is_sequence_of_cells(idl_type, context) else f"&{expression}[..]"
    inner = rust_slot_writes(value, element, base, interface, context, f"an element of {what}", False)
    return [
        f"let {elements} = {source};",
        f"let {start} = slots.append({elements}.len() * {count});",
        f"slots[{offset}] = {start} as u64;",
        f"slots[{plus(offset, 1)}] = {elements}.len() as u64;",
        f"for ({index}, {element}) in {elements}.iter().enumerate() {{",
        f"    let {base} = {start} + {index} * {count};",
        *(f"    {line}" for line in inner),
        "}",
    ]


def rust_cpp_steps_call(
    interface: Interface,
    context: GenerationContext,
    key: MemberKey,
    values: List[Tuple[SlotValue, str, bool]],
    what: str,
) -> str:
    """The expression of a WebIdlResult<u64> that runs the C++ steps of a member, given the values of its arguments
    with the Rust expressions of references to them, and whether each is a parameter: the word of the result, which
    rust_cpp_steps_result() converts. For a constructor, it is a WebIdlResult<ConstructedCppCell> of the new object,
    whose wrapper the bindings create."""
    number = cpp_steps_member_numbers(interface)[key]
    # NB: A static operation and a constructor run on no object.
    receiver = (
        "core::ptr::null_mut()"
        if key[0] in ("static operation", "constructor")
        else "implementation_pointer(&implementation)"
    )
    cpp_steps = "cpp_construction_steps" if key[0] == "constructor" else "cpp_steps"
    entry = next(entry for entry in cpp_steps_members(interface) if key_of_member(entry.kind, entry.member) == key)
    settings_object_realm = cpp_steps_settings_object_realm(entry.member, interface=interface, kind=entry.kind)
    # NB: The settings object of a realm is that of its principal realm, which the realm keeps alive.
    settings_object = (
        "core::ptr::null_mut()"
        if settings_object_realm is None
        else f"crate::bindings::environment_settings_object::settings_object_of_realm(cx.vm(), {settings_object_realm}).as_ptr()"
    )
    receiver = f"{receiver}, {settings_object}"
    lines: List[str] = []
    offset = 0
    for value, expression, is_parameter in values:
        count = slot_count(value, context, what)
        if count == 0:
            # NB: A dictionary without members has no slots, and C++ creates it from nothing.
            lines.append(f"let _ = {expression};")
            continue
        lines.extend(rust_slot_writes(value, expression, offset, interface, context, what, is_parameter))
        offset += count
    if offset == 0 and not lines:
        return f"{cpp_steps}({receiver}, &cx, {number}, &[])"
    body = "".join(f"            {line}\n" for line in lines)
    slots = f"[0_u64; {offset}]"
    if offset == 0:
        return f"""{{
{body}            {cpp_steps}({receiver}, &cx, {number}, &[])
        }}"""
    if any(appends_slots(value.core_type, context) for value, _, _ in values):
        slots = f"crate::bindings::cpp_steps::SlotBuffer::new({offset})"
    return f"""{{
            let mut slots = {slots};
{body}            {cpp_steps}({receiver}, &cx, {number}, &slots)
        }}"""


def write_rust_cpp_steps_export_declaration(out: TextIO, interface: Interface, this_type: Optional[str]) -> None:
    """The declaration of the export, and the functions through which the bindings of the members call it. The type of
    the object that the members run on is None if only constructors call the export."""
    export = cpp_steps_export(interface)
    # NB: The export receives a node, a range, an event target or an event as the start of its cell, and any other
    #     object as the Bindings::Wrappable that its wrapper wraps, see cpp_receiver().
    if this_type is None:
        pointer = None
    elif this_type in ("DomNode", "DomEvent"):
        pointer = "implementation.as_ptr()"
    elif this_type in ("DomRange", "DomEventTarget"):
        pointer = "core::ptr::from_ref(implementation.cell()).cast_mut().cast()"
    elif this_type == "CppInterface":
        pointer = "implementation.cell_ptr().as_ptr()"
    else:
        raise UnsupportedByRustBindings(
            f"{interface.path}: {interface.name} has [RustBindings] members, whose C++ steps do not run on a "
            f"{this_type} yet"
        )
    implementation_pointer = (
        ""
        if pointer is None
        else f"""
    /// What the C++ steps of a member receive as the object it runs on.
    #[inline(always)]
    fn implementation_pointer(implementation: &{this_type}) -> *mut c_void {{
        {pointer}
    }}
"""
    )
    kinds = {member.kind for member in cpp_steps_members(interface)}
    steps_functions = ""
    if kinds - {"constructor"}:
        steps_functions += """
    /// Runs the C++ steps of the member with the number, with the IDL values of its arguments in the slots, and returns
    /// the word of their result, see rust_cpp_steps_result() in Meta/Generators/libweb_bindings/rust_cpp_steps.py.
    #[inline(always)]
    fn cpp_steps(
        receiver: *mut c_void,
        settings_object: *mut c_void,
        cx: &CallContext,
        member: u16,
        slots: &[u64],
    ) -> WebIdlResult<u64> {
        run_cpp_steps(receiver, settings_object, cx, member, slots)
    }
"""
    if "constructor" in kinds:
        steps_functions += """
    /// Runs the C++ steps of the constructor with the number, with the IDL values of its arguments in the slots, and
    /// returns the new object that they create.
    #[inline(always)]
    fn cpp_construction_steps(
        receiver: *mut c_void,
        settings_object: *mut c_void,
        cx: &CallContext,
        member: u16,
        slots: &[u64],
    ) -> WebIdlResult<crate::bindings::interface::ConstructedCppCell> {
        let result = run_cpp_steps(receiver, settings_object, cx, member, slots)?;
        let object = core::ptr::NonNull::new(result as *mut c_void).expect("the C++ steps of a constructor create an object");
        Ok(crate::bindings::interface::ConstructedCppCell(object))
    }
"""
    out.write(
        f"""
    unsafe extern "C" {{
        fn {export}(
            receiver: *mut c_void,
            settings_object: *mut c_void,
            member: u16,
            slots: *const u64,
            exception: &mut libweb_rust::dom::hooks::HookException,
        ) -> u64;
    }}
{implementation_pointer}
    /// Runs the C++ steps of the member with the number, with the settings object that they take, or null if they take
    /// none, and the IDL values of its arguments in the slots, and returns their result as a word: that of the result of
    /// a member, or the new object of a constructor. What the steps threw is thrown in the current realm.
    #[inline(always)]
    fn run_cpp_steps(
        receiver: *mut c_void,
        settings_object: *mut c_void,
        cx: &CallContext,
        member: u16,
        slots: &[u64],
    ) -> WebIdlResult<u64> {{
        let mut exception = libweb_rust::dom::hooks::HookException::new();
        // SAFETY: The receiver is a live object of the interface, or null for a static operation or a constructor, the
        //         settings object is live or null, and the slots hold the arguments that the C++ steps of the member
        //         read, which the caller keeps alive for the call.
        let result = unsafe {{ {export}(receiver, settings_object, member, slots.as_ptr(), &mut exception) }};
        if exception.holds_exception() {{
            return Err(crate::bindings::dom_node::hook_exception(cx.vm(), &mut exception));
        }}
        Ok(result)
    }}
{steps_functions}"""
    )


# The C++ side.


def cpp_raw_value(idl_type: IDLType, raw: str, context: GenerationContext, what: str) -> str:
    """The C++ IDL value of a type whose value is one word, from that word."""
    name = idl_type.name
    if name == "boolean":
        return f"({raw} != 0)"
    if name in INTEGER_TYPES:
        return f"static_cast<{cpp_type_for_idl_type(idl_type, context)}>({raw})"
    if name in STRING_TYPES:
        if "FlyString" in idl_type.extended_attributes:
            return f"Utf16FlyString {{ Utf16String::from_raw({raw}) }}"
        return f"Utf16String::from_raw({raw})"
    if name == "any":
        return f"JS::HostABI::value_from_abi({raw})"
    raise UnsupportedByRustBindings(f"{what} has the type {idl_type}, which the C++ steps do not read yet")


def holds_buffer_source_copy(idl_type: IDLType, context: GenerationContext) -> bool:
    """Whether the C++ steps receive a value of the type as a copy of the bytes held by a buffer source, if it is
    one."""
    if is_buffer_source(idl_type, context):
        return True
    return isinstance(idl_type, IDLUnionType) and any(
        is_buffer_source(member_type, context) for member_type in union_member_types(idl_type, context)
    )


def cpp_steps_arguments(parameters: List[OperationParameter], context: GenerationContext) -> str:
    """The arguments that the C++ steps are called with, the variables named after the parameters. NB: A copy of the
    bytes held by a buffer source moves into the steps, which keep it."""
    return ", ".join(
        f"move({idl_identifier_cpp_name(parameter)})"
        if holds_buffer_source_copy(parameter.type, context)
        else idl_identifier_cpp_name(parameter)
        for parameter in parameters
    )


def cpp_steps_union_type(idl_type: IDLUnionType, context: GenerationContext) -> str:
    """The C++ type of a union that the C++ steps receive, in which a buffer source is a copy of its bytes, or the
    error of getting it."""
    member_types = union_member_types(idl_type, context)
    if not any(is_buffer_source(member_type, context) for member_type in member_types):
        return cpp_type_for_idl_type(idl_type, context)
    cpp_types = [
        "ErrorOr<ByteBuffer>" if is_buffer_source(member_type, context) else cpp_type_for_idl_type(member_type, context)
        for member_type in member_types
    ]
    if idl_type.includes_undefined() or idl_type.includes_nullable_type():
        cpp_types.append("Empty")
    return f"Variant<{', '.join(cpp_types)}>"


def cpp_core_slot_value(
    idl_type: IDLType,
    offset: Offset,
    interface: Interface,
    context: GenerationContext,
    includes: GeneratedIncludes,
    what: str,
) -> str:
    """The C++ IDL value of a type that is not nullable, from its slots."""
    name = idl_type.name
    slot = f"slots[{offset}]"
    if is_buffer_source(idl_type, context):
        # NB: The C++ steps receive a copy of the bytes held by the buffer source, which they get before any script
        #     can change the bytes, or the error of getting it, as there may not be enough memory for it.
        includes.add("LibWeb/WebIDL/AbstractOperations.h")
        return f"WebIDL::get_buffer_source_copy(reinterpret_cast<void*>({slot}))"
    if isinstance(idl_type, IDLUnionType):
        union_cpp_type = cpp_steps_union_type(idl_type, context)
        with in_definition():
            cases = "".join(
                f"""
                case {index}:
                    return {union_cpp_type} {{ {cpp_core_slot_value(member_type, plus(offset, 1), interface, context, includes, what)} }};"""
                for index, member_type in enumerate(union_member_types(idl_type, context))
            )
        return f"""[&]() -> {union_cpp_type} {{
                switch ({slot}) {{{cases}
                }}
                VERIFY_NOT_REACHED();
            }}()"""
    if isinstance(idl_type, IDLParameterizedType) and idl_type.name == "Promise":
        includes.add("LibWeb/WebIDL/Promise.h")
        return f"GC::Ref {{ *reinterpret_cast<WebIDL::Promise*>({slot}) }}"
    if isinstance(idl_type, IDLParameterizedType):
        core_slot_count(idl_type, context, what)
        assert isinstance(idl_type, IDLParameterizedType)
        element_type = idl_type.parameters[0]
        sequence = variable("sequence")
        index = variable("i")
        length = f"slots[{plus(offset, 1)}]"
        if not is_sequence_of_words(idl_type):
            base = variable("base")
            value = element_value(idl_type)
            element = cpp_core_slot_value(
                element_type.without_nullable(),
                plus(base, 1 if value.has_presence else 0),
                interface,
                context,
                includes,
                f"an element of {what}",
            )
            if value.has_presence:
                element_cpp_type = cpp_type_for_idl_type(element_type, context)
                element = f"({base_slot(base)} ? {element_cpp_type} {{ {element} }} : {element_cpp_type} {{}})"
            return f"""[&] {{
                {cpp_type_for_idl_type(idl_type, context)} {sequence};
                {sequence}.ensure_capacity({length});
                for (size_t {index} = 0; {index} < {length}; ++{index}) {{
                    auto {base} = {slot} + {index} * {element_slot_count(idl_type, context, what)};
                    {sequence}.unchecked_append({element});
                }}
                return {sequence};
            }}()"""
        word = SEQUENCE_ELEMENT_WORDS[element_type.name]
        elements = variable("elements")
        # NB: The elements of a sequence of booleans or numbers are the C++ values themselves.
        element = f"{elements}[{index}]"
        if element_type.name in STRING_TYPES or element_type.name == "any":
            element = cpp_raw_value(element_type, element, context, what)
        return f"""[&] {{
                {cpp_type_for_idl_type(idl_type, context)} {sequence};
                auto const* {elements} = reinterpret_cast<{word} const*>({slot});
                {sequence}.ensure_capacity({length});
                for (size_t {index} = 0; {index} < {length}; ++{index})
                    {sequence}.unchecked_append({element});
                return {sequence};
            }}()"""
    if name == "boolean" or name in INTEGER_TYPES or name in STRING_TYPES or name == "any":
        return cpp_raw_value(idl_type, slot, context, what)
    if name in FLOATING_POINT_TYPES:
        double = f"bit_cast<double>({slot})"
        return f"static_cast<float>({double})" if FLOATING_POINT_TYPES[name] == "f32" else double
    if name == "ByteString":
        includes.add("AK/StringBuilder.h")
        # NB: An IDL ByteString is a String of the code points of its bytes in C++.
        return f"""[&] {{
                StringBuilder builder;
                for (auto byte : ReadonlyBytes {{ reinterpret_cast<u8 const*>({slot}), static_cast<size_t>(slots[{plus(offset, 1)}]) }})
                    builder.append_code_point(byte);
                return builder.to_string_without_validation();
            }}()"""
    if name == "object":
        includes.add("LibJS/HostClassBuilder.h")
        return f"GC::Ref {{ *JS::HostABI::object_from_abi(reinterpret_cast<JSObject*>({slot})) }}"
    if is_callback_function(idl_type, context):
        includes.add("LibWeb/WebIDL/CallbackType.h")
        return f"GC::Ref {{ *reinterpret_cast<WebIDL::CallbackType*>({slot}) }}"
    enumeration = context.enumeration(idl_type)
    if enumeration is not None:
        return f"static_cast<{cpp_type_for_idl_type(idl_type, context)}>({slot})"
    dictionary = context.dictionary(idl_type)
    if dictionary is not None:
        # NB: The slots hold the members of the dictionary before those of the dictionaries it inherits from, and the
        #     C++ struct of a dictionary derives from that of the dictionary it inherits from. Some members have no
        #     default value in C++, so the struct is initialized as an aggregate, with its members in their order.
        member_offsets: Dict[int, Offset] = {}
        member_offset: Offset = offset
        for member in dictionary_members_in_order(name, context):
            member_offsets[id(member)] = member_offset
            member_offset = plus(member_offset, slot_count(dictionary_member_slot_value(member), context, what))

        def aggregate(dictionary: Dictionary) -> str:
            values = []
            parent = context.dictionary_parent(dictionary)
            if parent is not None:
                values.append(aggregate(parent))
            for member in dictionary.members:
                with in_definition():
                    values.append(
                        cpp_slot_expression(
                            dictionary_member_slot_value(member),
                            cpp_type(member, context),
                            member_offsets[id(member)],
                            interface,
                            context,
                            includes,
                            f"{what}.{member.name}",
                        )
                    )
            if not values:
                return f"{dictionary.name} {{}}"
            separator = ",\n                    "
            return f"""{dictionary.name} {{
                    {separator.join(values)},
                }}"""

        return aggregate(dictionary)
    if is_window_proxy(idl_type):
        includes.add("LibWeb/HTML/WindowProxy.h")
        return f"GC::Ref {{ *reinterpret_cast<HTML::WindowProxy*>({slot}) }}"
    named_interface = cpp_interface(idl_type, context)
    if named_interface is not None:
        includes.add(implementation_header_for_interface(named_interface))
        cpp_class = fully_qualified_name_for_interface(named_interface)
        if receives_dom_node_handles(interface, context) and node_class_name(named_interface, context) is not None:
            return f"GC::Ref {{ static_cast<{cpp_class}&>(*reinterpret_cast<DOM::Node*>({slot})) }}"
        includes.add("LibWeb/Bindings/Wrappable.h")
        # NB: The Rust bindings have checked that the wrapper is one of an object of the interface, and hand over the
        #     Bindings::Wrappable that it wraps.
        return f"GC::Ref {{ static_cast<{cpp_class}&>(*static_cast<Bindings::Wrappable*>(reinterpret_cast<GC::Cell*>({slot}))) }}"
    named_rust_interface = rust_interface(idl_type, context)
    if named_rust_interface is not None:
        # NB: The slot holds the cell of the object, as the C++ class of the interface names it, which is that of an
        #     object of an interface that inherits from it too.
        includes.add(implementation_header_for_interface(named_rust_interface))
        cpp_class = fully_qualified_name_for_interface(named_rust_interface)
        return f"GC::Ref {{ *GC::static_cell_cast<{cpp_class}>(reinterpret_cast<GC::Cell*>({slot})) }}"
    raise UnsupportedByRustBindings(f"{what} has the type {idl_type}, which the C++ steps do not read yet")


def base_slot(offset: Offset) -> str:
    return f"slots[{offset}]"


def cpp_slot_assignment(
    value: SlotValue,
    target: str,
    offset: Offset,
    interface: Interface,
    context: GenerationContext,
    includes: GeneratedIncludes,
    what: str,
) -> str:
    """The statement that assigns a value from its slots to a C++ variable of its type."""
    if not value.has_presence:
        return f"{target} = {cpp_core_slot_value(value.core_type, offset, interface, context, includes, what)};"
    inner = cpp_core_slot_value(value.core_type, plus(offset, 1), interface, context, includes, what)
    return f"if (slots[{offset}]) {target} = {inner};"


def cpp_slot_expression(
    value: SlotValue,
    declared_type: str,
    offset: Offset,
    interface: Interface,
    context: GenerationContext,
    includes: GeneratedIncludes,
    what: str,
) -> str:
    """The C++ value of the declared type that the slots hold."""
    if not value.has_presence:
        return cpp_core_slot_value(value.core_type, offset, interface, context, includes, what)
    inner = cpp_core_slot_value(value.core_type, plus(offset, 1), interface, context, includes, what)
    return f"(slots[{offset}] ? {declared_type} {{ {inner} }} : {declared_type} {{}})"


def cpp_slot_declaration(
    value: SlotValue,
    name: str,
    declared_type: str,
    offset: int,
    interface: Interface,
    context: GenerationContext,
    includes: GeneratedIncludes,
    what: str,
) -> str:
    """The declaration of a C++ variable that holds a value read from its slots."""
    if not value.has_presence:
        return f"auto {name} = {cpp_core_slot_value(value.core_type, offset, interface, context, includes, what)};"
    return f"{declared_type} {name} {{}};\n            {cpp_slot_assignment(value, name, offset, interface, context, includes, what)}"


def operation_parameter_cpp_type(parameter: OperationParameter, context: GenerationContext) -> str:
    """The C++ type of the variable that holds the IDL value of a parameter, which the C++ steps receive."""
    if parameter.variadic:
        cpp_type = cpp_type_for_idl_type_details(
            parameter.type,
            context,
            extended_attributes=parameter.extended_attributes,
        )
        storage_type_name = cpp_type.contained_storage_type.value
        return f"{storage_type_name}<{cpp_type.name}>"

    if parameter.optional:
        return cpp_type_for_idl_type(
            parameter.type,
            context,
            optionality=TypeOptionality.OptionalArgument,
            extended_attributes=parameter.extended_attributes,
        )

    return cpp_value_type(parameter, context)


def cpp_receiver(interface: Interface, context: GenerationContext, includes: GeneratedIncludes) -> str:
    """The C++ object that the export runs the steps on, from what the Rust bindings hand it, see
    write_rust_cpp_steps_export_declaration()."""
    cpp_class = fully_qualified_name_for_interface(interface)
    if node_class_name(interface, context) is not None:
        base = "DOM::Node"
    elif range_interface_name(interface, context) is not None:
        includes.add("LibWeb/DOM/AbstractRange.h")
        base = "DOM::AbstractRange"
    elif interface.name == "EventTarget" or global_scope_event_target_flag(interface) is not None:
        base = "DOM::EventTarget"
    elif interface.name == "Event":
        base = "DOM::Event"
    else:
        includes.add("LibWeb/Bindings/Wrappable.h")
        # NB: The Rust bindings have checked that the wrapper is one of an object of the interface, and hand over the
        #     Bindings::Wrappable that it wraps.
        return f"&static_cast<{cpp_class}&>(*static_cast<Bindings::Wrappable*>(static_cast<GC::Cell*>(receiver)))"
    return f"&static_cast<{cpp_class}&>(*static_cast<{base}*>(receiver))"


def static_operation_call(
    interface: Interface,
    operation: Operation,
    arguments: str,
    settings_object: Optional[str],
    includes: GeneratedIncludes,
) -> str:
    """The call of the C++ steps of a static operation."""
    if "ImplementedInBindings" in operation.extended_attributes:
        includes.add(bindings_glue_header_for_interface(interface))
        return bindings_operation_call(operation, arguments, has_this_object=False, settings_object=settings_object)
    callee = fully_qualified_name_for_interface(interface)
    method = idl_implementation_cpp_name(operation)
    return f"{callee}::{method}({leading_arguments(settings_object, arguments)})"


def write_cpp_steps_export(
    out: TextIO, context: GenerationContext, includes: GeneratedIncludes, interface: Interface
) -> None:
    """The export through which the Rust bindings of the [RustBindings] members of an interface run their C++ steps."""
    members = cpp_steps_members(interface)
    if not members:
        return
    includes.add("LibWeb/DOM/Node.h")
    includes.add("LibWeb/HTML/Scripting/Environments.h")
    includes.add("LibWeb/WebIDL/ExceptionOr.h")
    receiver = cpp_receiver(interface, context, includes)

    export = cpp_steps_export(interface)
    functions = []
    for number, entry in enumerate(members):
        member = entry.member
        is_static = entry.kind == "static operation"
        is_constructor = entry.kind == "constructor"
        # NB: The steps hand the settings object to the implementation of a member that takes it, see
        #     cpp_construction_steps() for a constructor.
        settings_object = (
            "*settings_object"
            if not is_constructor
            and cpp_steps_settings_object_realm(entry.member, interface=interface, kind=entry.kind) is not None
            else None
        )
        # NB: A static operation runs on no object, and the Rust bindings pass it none. A constructor receives the
        #     prototype of the new object instead.
        lines = [] if is_static or is_constructor else [f"[[maybe_unused]] auto* idl_object = {receiver};"]
        if entry.kind == "getter":
            assert isinstance(member, Attribute)
            call = implementation_attribute_getter_call(member, settings_object)
            if "ImplementedInBindings" in member.extended_attributes:
                includes.add(bindings_glue_header_for_interface(interface))
                call = bindings_attribute_getter_call(member, settings_object)
            result = (
                "JS::HostABI::value_to_abi(R)"
                if "ReturnsJSValue" in member.extended_attributes
                else cpp_steps_result_word(member.type, member.extended_attributes, "R", includes, context)
            )
            lines.append(f"[[maybe_unused]] auto R = TRY(WebIDL::exception_or_of([&] {{ return {call}; }}));")
            lines.append(f"return {result};")
        elif entry.kind == "setter":
            assert isinstance(member, Attribute)
            what = f"{interface.name}.{member.name}"
            value = SlotValue(member.type, 1 if member.type.nullable else 0)
            add_header_includes_for_idl_type(member.type, includes, context)
            lines.append(
                cpp_slot_declaration(
                    value, "idl_value", cpp_type(member, context), 0, interface, context, includes, what
                )
            )
            call = implementation_attribute_setter_call(context, interface, member, settings_object)
            if "ImplementedInBindings" in member.extended_attributes:
                includes.add(bindings_glue_header_for_interface(interface))
                call = bindings_attribute_setter_call(context, member, settings_object)
            lines.append(f"TRY(WebIDL::exception_or_of([&] {{ return {call}; }}));")
            lines.append("return 0;")
        else:
            assert isinstance(member, (Operation, Constructor))
            what = (
                f"the constructor of {interface.name}"
                if isinstance(member, Constructor)
                else f"{interface.name}.{member.name}()"
            )
            offset = 0
            for parameter in member.parameters:
                if parameter.variadic:
                    raise UnsupportedByRustBindings(f"{what} is variadic, which the C++ steps do not read yet")
                value = parameter_slot_value(parameter)
                add_header_includes_for_idl_type(parameter.type, includes, context)
                declared_type = operation_parameter_cpp_type(parameter, context)
                lines.append(
                    cpp_slot_declaration(
                        value,
                        idl_identifier_cpp_name(parameter),
                        declared_type,
                        offset,
                        interface,
                        context,
                        includes,
                        f"the parameter {parameter.name} of {what}",
                    )
                )
                offset += slot_count(value, context, what)
            arguments = cpp_steps_arguments(member.parameters, context)
            if is_constructor:
                assert isinstance(member, Constructor)
                lines.extend(cpp_construction_steps(includes, interface, member, arguments))
            elif is_static:
                assert isinstance(member, Operation)
                call = static_operation_call(interface, member, arguments, settings_object, includes)
                lines.append(f"[[maybe_unused]] auto R = TRY(WebIDL::exception_or_of([&] {{ return {call}; }}));")
                lines.append(
                    f"return {cpp_steps_result_word(member.return_type, member.extended_attributes, 'R', includes, context)};"
                )
            elif "CreatesPromise" in member.extended_attributes:
                assert isinstance(member, Operation)
                includes.add("LibWeb/WebIDL/Promise.h")
                call = implementation_operation_call(member, arguments, settings_object, extra_argument="promise")
                # NB: The Rust bindings create the promise in the realm of the call, and hand it over in the slot after
                #     those of the arguments.
                promise = cpp_core_slot_value(member.return_type, offset, interface, context, includes, what)
                lines.append(f"auto promise = {promise};")
                lines.append(f"TRY(WebIDL::exception_or_of([&] {{ return {call}; }}));")
                lines.append("return 0;")
            else:
                assert isinstance(member, Operation)
                call = implementation_operation_call(member, arguments, settings_object)
                if "ImplementedInBindings" in member.extended_attributes:
                    includes.add(bindings_wrapper_header_for_operation(context, interface, member))
                    call = bindings_operation_call(
                        member, arguments, has_this_object=True, settings_object=settings_object
                    )
                lines.append(f"[[maybe_unused]] auto R = TRY(WebIDL::exception_or_of([&] {{ return {call}; }}));")
                lines.append(
                    f"return {cpp_steps_result_word(member.return_type, member.extended_attributes, 'R', includes, context)};"
                )
        body = "".join(f"        {line}\n" for line in lines)
        function = f"{export}_{number}"
        functions.append(function)
        # NB: The steps of a constructor return the new object, whose wrapper the Rust bindings create, and those of
        #     any other member the word of their result, see cpp_steps_result_word().
        out.write(
            f"""static u64 {function}([[maybe_unused]] void* receiver, [[maybe_unused]] HTML::EnvironmentSettingsObject* settings_object, [[maybe_unused]] u64 const* slots, DOM::RustFFI::HookException& exception)
{{
    auto steps = [&]() -> WebIDL::ExceptionOr<u64> {{
{body}    }};
    auto result = steps();
    if (!DOM::completed_normally(exception, result))
        return 0;
    return result.release_value();
}}

"""
        )

    table = "".join(f"    {function},\n" for function in functions)
    out.write(
        f"""// NB: The Rust bindings of the [RustBindings] members of {interface.name} run their C++ steps here, by the number of
//     the member, with the IDL values of their arguments in slots, see Meta/Generators/libweb_bindings/rust_cpp_steps.py.
//     The steps of each member are a function of their own, which the export calls through a table, so that the stack
//     frame of a call holds only the values of that member: the garbage collector scans the stack conservatively, and
//     a frame that all members shared would keep the stale values of earlier calls, and so the cells they point to,
//     alive. The steps of a member whose implementation takes the settings object of the realm of the call receive it,
//     and those of any other member null, see Meta/Generators/libweb_bindings/realms.py. What the steps throw goes into
//     the slot of the exception, for the Rust bindings to throw.
extern "C" WEB_API u64 {export}(void* receiver, HTML::EnvironmentSettingsObject* settings_object, u16 member, u64 const* slots, DOM::RustFFI::HookException* exception);
u64 {export}(void* receiver, HTML::EnvironmentSettingsObject* settings_object, u16 member, u64 const* slots, DOM::RustFFI::HookException* exception)
{{
    static constexpr u64 (*steps[])(void*, HTML::EnvironmentSettingsObject*, u64 const*, DOM::RustFFI::HookException&) = {{
{table}    }};
    VERIFY(member < array_size(steps));
    return steps[member](receiver, settings_object, slots, *exception);
}}

"""
    )


# The results of the C++ steps. The steps of a member return their result as one word, which the Rust bindings convert
# to a JS value in the realm of the call: nothing for undefined, a boolean, an integer (sign-extended for a signed type),
# the bits of a double for a floating point type, the index of an enumeration value, a string (its AK::Utf16String,
# whose reference the Rust bindings take over, or 0 for null), an object of an interface (the start of its cell, or 0
# for null), the WebIDL::Promise of a promise type, or, for a sequence of elements that are each such words but point to
# no cell, a sequence of the words of its elements (which the Rust bindings create for the steps to fill and take back,
# see Bindings::cpp_steps_sequence_word(), or 0 for null), or, for a union whose member types are each such words or an
# object, a sequence of the index of the member type of its value and the word of that value (see
# Bindings::cpp_steps_union_word(), or 0 for null), or, for a nullable boolean, number, enumeration value or dictionary,
# which leaves no word over for null, a sequence of the word of its value (see Bindings::cpp_steps_nullable_word(), or 0
# for null), or, for a dictionary whose members are each such words but point to no cell, or sequences of objects, a
# sequence of two words for each of its members in the order of their conversion, whether the member is present and the
# word of its value. An object of the object type is the start of its cell. A sequence of objects is a
# Bindings::CppStepsObjectSequence, which keeps them rooted while the Rust bindings wrap them one after another (see
# Bindings::cpp_steps_object_sequence_word(), or 0 for null).


# The kinds of the results that the C++ steps hand up as words that point to no cell, see cpp_steps_result_kind(), which
# the elements of a sequence and the members of a dictionary can be, as can the member types of a union among them. An
# object is not among them: those words live on the heap, where the garbage collector would not see the cells that
# they point to.
CELL_FREE_RESULT_KINDS = {
    "boolean",
    "integer",
    "floating point",
    "enumeration",
    "string",
    "dictionary",
    "sequence",
    "nullable",
}


def is_cell_free_result(idl_type: IDLType, context: GenerationContext) -> bool:
    """Whether the C++ steps hand up a result of the type as words that point to no cell, see above."""
    kind = cpp_steps_result_kind(idl_type, {}, context)
    if kind == "union":
        union_type = idl_type.without_nullable()
        assert isinstance(union_type, IDLUnionType)
        return all(
            is_cell_free_result(member_type.clone_with_nullable(False), context)
            for member_type in union_type.flattened_member_types()
        )
    return kind in CELL_FREE_RESULT_KINDS


# The kinds of the member types of a union that the C++ steps hand up as the index of its member type and the word of
# its value, which the Rust bindings read out of their buffer before they allocate anything, so that an object among
# them stays where the garbage collector sees it.
UNION_MEMBER_RESULT_KINDS = CELL_FREE_RESULT_KINDS | {"cpp object", "rust object"}

# The kinds of the elements of a sequence that the C++ steps hand up as a Bindings::CppStepsObjectSequence.
OBJECT_SEQUENCE_ELEMENT_KINDS = {"object", "cpp object", "rust object"}

# The kinds of the inner types of nullable types that the C++ steps hand up as a sequence of the word of their value, or
# no sequence for null, as no word is left over for null.
NULLABLE_RESULT_KINDS = {"boolean", "integer", "floating point", "enumeration", "dictionary"}


def is_nullable_union(idl_type: IDLType) -> bool:
    """Whether a union type, whose C++ value is a Variant, can be null, which the Variant holds as Empty."""
    union_type = idl_type.without_nullable()
    assert isinstance(union_type, IDLUnionType)
    return idl_type.nullable or union_type.includes_nullable_type()


def dictionary_result_members(
    dictionary: Dictionary, value: str, context: GenerationContext
) -> List[Tuple[DictionaryMember, str, str, IDLType]]:
    """The members of a dictionary that the C++ steps return, in the order of their conversion to a JS value: each with
    the C++ expression of whether it is present (empty if it always is), of its value, and the type of that value, see
    https://webidl.spec.whatwg.org/#js-dictionary"""
    members = []
    # 2. Let dictionaries be a list consisting of D and all of D's inherited dictionaries, in order from least to most
    #    derived.
    # 3. For each dictionary dictionary in dictionaries, in order:
    for dictionary_in_stack in reversed(context.dictionary_inheritance_stack(dictionary)):
        # 1. For each dictionary member member declared on dictionary, in lexicographical order:
        for member in dictionary_in_stack.members:
            member_value = f"{value}.{cpp_name(member)}"
            member_type = member.type
            member_exists = ""
            if is_optional_without_default(member):
                details = cpp_type_details(member, context)
                if details.gc_ref_target_type and not member.type.nullable:
                    member_exists = member_value
                else:
                    member_exists = f"{member_value}.has_value()"
                    member_value = f"{member_value}.value()"
                    if (
                        member.type.nullable
                        and not isinstance(member.type, IDLUnionType)
                        and not details.is_optional_presence
                    ):
                        member_type = member.type.without_nullable()
            members.append((member, member_exists, member_value, member_type))
    return members


def cpp_steps_result_kind(idl_type: IDLType, extended_attributes: Dict[str, str], context: GenerationContext) -> str:
    """How the C++ steps hand up a result of the type, see above: "value" for a JS value that they convert it to."""
    if "ReturnsJSValue" in extended_attributes:
        return "value"
    core_type = idl_type.without_nullable()
    name = core_type.name
    if isinstance(core_type, IDLUnionType):
        if core_type.includes_undefined():
            return "value"
        if all(
            cpp_steps_result_kind(member_type.clone_with_nullable(False), {}, context) in UNION_MEMBER_RESULT_KINDS
            for member_type in core_type.flattened_member_types()
        ):
            return "union"
        return "value"
    if isinstance(core_type, IDLParameterizedType):
        if name == "Promise":
            return "value" if idl_type.nullable else "promise"
        if name == "sequence" and is_cell_free_result(core_type.parameters[0], context):
            return "sequence"
        if (
            name == "sequence"
            and cpp_steps_result_kind(core_type.parameters[0], {}, context) in OBJECT_SEQUENCE_ELEMENT_KINDS
        ):
            return "object sequence"
        return "value"
    if idl_type.nullable and cpp_steps_result_kind(core_type, {}, context) in NULLABLE_RESULT_KINDS:
        return "nullable"
    if not idl_type.nullable:
        if name == "undefined":
            return "undefined"
        if name == "boolean":
            return "boolean"
        if name in INTEGER_TYPES:
            return "integer"
        if name in FLOATING_POINT_TYPES:
            return "floating point"
        if context.enumeration(core_type) is not None:
            return "enumeration"
    if name in STRING_TYPES:
        return "string"
    if not idl_type.nullable and name == "object":
        return "object"
    if is_window_proxy(core_type) or name == "EventTarget":
        # NB: Only the Rust bindings find the exotic object of a WindowProxy, which C++ does not convert to.
        return "value"
    if cpp_interface(core_type, context) is not None:
        return "cpp object"
    if rust_interface(core_type, context) is not None:
        return "rust object"
    dictionary = context.dictionary(core_type)
    if (
        not idl_type.nullable
        and dictionary is not None
        and all(
            is_cell_free_result(member_type, context)
            or cpp_steps_result_kind(member_type, {}, context) == "object sequence"
            for _, _, _, member_type in dictionary_result_members(dictionary, "value", context)
        )
    ):
        return "dictionary"
    return "value"


def cpp_steps_result_word(
    idl_type: IDLType,
    extended_attributes: Dict[str, str],
    value: str,
    includes: GeneratedIncludes,
    context: GenerationContext,
) -> str:
    """The C++ expression of the word that hands up the result of the C++ steps, see above."""
    kind = cpp_steps_result_kind(idl_type, extended_attributes, context)
    if kind == "undefined":
        return "0"
    if kind == "boolean":
        return f"static_cast<u64>({value} ? 1 : 0)"
    if kind == "integer":
        if INTEGER_TYPES[idl_type.name].startswith("i"):
            return f"bit_cast<u64>(static_cast<i64>({value}))"
        return f"static_cast<u64>({value})"
    if kind == "floating point":
        return f"bit_cast<u64>(static_cast<double>({value}))"
    if kind == "enumeration":
        return f"static_cast<u64>(to_underlying({value}))"
    if kind == "promise":
        includes.add("LibWeb/WebIDL/Promise.h")
        return f"static_cast<u64>(reinterpret_cast<FlatPtr>({value}.ptr()))"
    if kind == "string":
        includes.add("LibWeb/Bindings/RustInterface.h")
        return f"Bindings::cpp_steps_string_word(move({value}))"
    if kind in ("cpp object", "rust object"):
        core_type = idl_type.without_nullable()
        named_interface = cpp_interface(core_type, context) or rust_interface(core_type, context)
        assert named_interface is not None
        includes.add(implementation_header_for_interface(named_interface))
        includes.add("LibWeb/Bindings/RustInterface.h")
        includes.add("LibWeb/Bindings/Wrappable.h")
        return f"Bindings::cpp_steps_object_word({value})"
    if kind == "nullable":
        inner_word = cpp_steps_result_word(idl_type.without_nullable(), {}, "inner_value", includes, context)
        includes.add("LibWeb/Bindings/RustInterface.h")
        return f"Bindings::cpp_steps_nullable_word({value}, [&](auto& inner_value) -> u64 {{ return {inner_word}; }})"
    if kind == "union":
        union_type = idl_type.without_nullable()
        assert isinstance(union_type, IDLUnionType)
        includes.add("AK/Variant.h")
        includes.add("LibWeb/Bindings/RustInterface.h")
        visitors = []
        for index, member_type in enumerate(union_type.flattened_member_types()):
            member_type = member_type.clone_with_nullable(False)
            member_word = cpp_steps_result_word(member_type, {}, "member", includes, context)
            visitors.append(
                f"[&]({cpp_type_for_idl_type(member_type, context)}& member) -> u64 {{ "
                f"return Bindings::cpp_steps_union_word({index}, {member_word}); }}"
            )
        if is_nullable_union(idl_type):
            visitors.append("[](Empty) -> u64 { return 0; }")
        return f"{value}.visit({', '.join(visitors)})"
    if kind == "sequence":
        sequence_type = idl_type.without_nullable()
        assert isinstance(sequence_type, IDLParameterizedType)
        element_type = sequence_type.parameters[0]
        element_word = cpp_steps_result_word(element_type, {}, "element", includes, context)
        includes.add("LibWeb/Bindings/RustInterface.h")
        return f"Bindings::cpp_steps_sequence_word({value}, [&](auto& element) -> u64 {{ return {element_word}; }})"
    if kind == "object":
        return f"static_cast<u64>(reinterpret_cast<FlatPtr>(&*{value}))"
    if kind == "object sequence":
        sequence_type = idl_type.without_nullable()
        assert isinstance(sequence_type, IDLParameterizedType)
        element_word = cpp_steps_result_word(sequence_type.parameters[0], {}, "element", includes, context)
        includes.add("LibWeb/Bindings/RustInterface.h")
        return (
            f"Bindings::cpp_steps_object_sequence_word({value}, [&](auto& element) -> u64 {{ return {element_word}; }})"
        )
    if kind == "dictionary":
        dictionary = context.dictionary(idl_type)
        assert dictionary is not None
        add_header_includes_for_idl_type(idl_type, includes, context)
        includes.add("LibWeb/Bindings/RustInterface.h")
        members = dictionary_result_members(dictionary, "dictionary", context)
        lines = [
            f"u64* words = nullptr; auto* words_of_dictionary = web_bindings_create_cpp_steps_sequence({2 * len(members)}, &words);"
        ]
        for index, (_, member_exists, member_value, member_type) in enumerate(members):
            member_word = cpp_steps_result_word(member_type, {}, member_value, includes, context)
            if member_exists:
                lines.append(
                    f"if ({member_exists}) {{ words[{2 * index}] = 1; words[{2 * index + 1}] = {member_word}; }}"
                )
            else:
                lines.append(f"words[{2 * index}] = 1; words[{2 * index + 1}] = {member_word};")
        lines.append("return static_cast<u64>(reinterpret_cast<FlatPtr>(words_of_dictionary));")
        body = " ".join(lines)
        return f"[&](auto& dictionary) -> u64 {{ {body} }}({value})"
    raise RuntimeError(f"The C++ steps cannot hand up a result of the type '{idl_type}'")


def rust_cpp_steps_result(
    idl_type: IDLType,
    extended_attributes: Dict[str, str],
    result: str,
    context: GenerationContext,
    caller_realm: bool = False,
    is_attribute: bool = False,
    in_dictionary: bool = False,
) -> str:
    """The Rust expression of type ThrowCompletionOr<Value> that converts the word of the result of the C++ steps, see
    above, in the realm of the call: the realm of the object that the member runs on, or the current realm if
    `caller_realm` says that the steps run in that. `in_dictionary` says that the value is in a dictionary, whose
    arrays are created in the realm of the dictionary, as the C++ steps would have converted them."""
    kind = cpp_steps_result_kind(idl_type, extended_attributes, context)
    realm = 'vm.current_realm().expect("a native function runs in a realm")' if caller_realm else "cx.realm()"
    if kind == "undefined":
        return f"{{ let _ = {result}; Ok(Value::UNDEFINED) }}"
    if kind == "boolean":
        return f"Ok(Value::from_bool({result} != 0))"
    if kind == "integer":
        return f"cx.with_brand(|cx| ({result} as {INTEGER_TYPES[idl_type.name]}).to_js(cx))"
    if kind == "floating point":
        return f"cx.with_brand(|cx| f64::from_bits({result}).to_js(cx))"
    if kind == "enumeration":
        enumeration = context.enumeration(idl_type)
        assert enumeration is not None
        arms = "".join(
            f'            {index} => const {{ crate::bindings::conversions::EnumerationValue::new("{enumeration_value}") }},\n'
            for index, enumeration_value in enumerate(enumeration.values)
        )
        return f"""Ok(cx.with_brand(|cx| crate::bindings::conversions::enumeration_value_to_js(cx, match {result} {{
{arms}            _ => unreachable!("the C++ steps return a value of the enumeration"),
        }})))"""
    if kind == "promise":
        # SAFETY: The C++ steps return a live promise.
        promise = f"unsafe {{ crate::bindings::promise::promise_from_abi({result} as *mut c_void) }}"
        if is_attribute:
            # NB: A promise that C++ keeps is of the realm of the main world, which script of another world gets a
            #     promise of its own realm in place of, see crate::bindings::world::StoredPromise.
            return (
                "Ok(Value::from_object(cx.with_brand(|cx| "
                f"crate::bindings::world::StoredPromise::from({promise}).load(cx).raw())))"
            )
        # NB: A promise that the C++ steps of an operation create is for the call alone, so script of the main world
        #     never sees it, see crate::bindings::world::BrandedCallContext::operation_promise().
        return f"Ok(Value::from_object(cx.with_brand(|cx| cx.operation_promise(crate::bindings::promise::promise_object({promise})).raw())))"
    if kind == "string":
        # SAFETY: The C++ steps hand over a reference to the string.
        string = "cx.with_brand(|cx| unsafe { ak::Utf16String::from_raw_owned(raw as usize) }.to_js(cx))"
        null_arm = "0 => Ok(Value::NULL), " if idl_type.nullable else ""
        return f"match {result} {{ {null_arm}raw => {string} }}"
    if kind == "cpp object":
        # SAFETY: The C++ steps return a live Bindings::Wrappable.
        return f"""match core::ptr::NonNull::new({result} as *mut c_void) {{
            Some(wrappable) => Ok(Value::from_object(unsafe {{ crate::bindings::wrapper::wrap_wrappable_in_realm(cx.vm(), {realm}, wrappable) }})),
            None => Ok(Value::NULL),
        }}"""
    if kind == "rust object":
        interface = rust_interface(idl_type.without_nullable(), context)
        assert interface is not None
        # NB: C++ names an object of an interface that others inherit from by that interface, whichever of them the
        #     object is.
        choices = "".join(
            f"""                // SAFETY: The C++ steps return a live cell.
                if let Some(object) = unsafe {{ crate::bindings::interface::cell_if_abi::<{rust_interface_path(candidate)}>(cell) }} {{
                    break 'wrapper cx.with_brand(|cx| crate::bindings::interface::wrap(cx, object));
                }}
"""
            for candidate in [interface] + inheriting_interfaces(interface, context)
        )
        wrapper_context = f"let cx = CallContext::new(cx.vm(), {realm});\n                " if caller_realm else ""
        return f"""match {result} as *mut c_void {{
            cell if cell.is_null() => Ok(Value::NULL),
            cell => Ok(Value::from_object('wrapper: {{
                {wrapper_context}{choices.lstrip()}                unreachable!("the C++ steps return an object of the interface or of one that inherits from it")
            }})),
        }}"""
    if kind == "nullable":
        inner_value = rust_cpp_steps_result(
            idl_type.without_nullable(), {}, "word", context, caller_realm, in_dictionary=in_dictionary
        )
        return f"""{{
        let words_of_value = {result} as *mut c_void;
        if words_of_value.is_null() {{
            Ok(Value::NULL)
        }} else {{
            // SAFETY: The C++ steps hand over a sequence of the word of the value that they created to return.
            let word = unsafe {{ crate::bindings::cpp_steps::CppStepsSequence::take(words_of_value) }}[0];
            {inner_value}
        }}
    }}"""
    if kind == "union":
        union_type = idl_type.without_nullable()
        assert isinstance(union_type, IDLUnionType)
        arms = "".join(
            f"            {index} => {rust_cpp_steps_result(member_type.clone_with_nullable(False), {}, 'word', context, caller_realm, in_dictionary=in_dictionary)},\n"
            for index, member_type in enumerate(union_type.flattened_member_types())
        )
        nullable = is_nullable_union(idl_type)
        label = "'union_value: " if nullable else ""
        null_check = (
            "\n        if words_of_union.is_null() {\n            break 'union_value Ok(Value::NULL);\n        }"
            if nullable
            else ""
        )
        return f"""{label}{{
        let words_of_union = {result} as *mut c_void;{null_check}
        // SAFETY: The C++ steps hand over the index of the member type of the union and the word of its value, which
        //         are read out of their buffer before anything is allocated.
        let words = unsafe {{ crate::bindings::cpp_steps::CppStepsSequence::take(words_of_union) }};
        let (index, word) = (words[0], words[1]);
        drop(words);
        match index {{
{arms}            _ => unreachable!("the C++ steps return a value of a member type of the union"),
        }}
    }}"""
    if kind == "sequence":
        sequence_type = idl_type.without_nullable()
        assert isinstance(sequence_type, IDLParameterizedType)
        element_value = rust_cpp_steps_result(
            sequence_type.parameters[0], {}, "word", context, caller_realm, in_dictionary=in_dictionary
        )
        array_realm = (
            "// NB: The array is created in the realm of the dictionary, as the C++ steps would have converted the sequence.\n"
            "            let array_realm = dictionary_realm;"
            if in_dictionary
            else "// NB: The array is created in the realm of the call, as the C++ steps would have converted the sequence.\n"
            f"            let array_realm = {realm};"
        )
        array = f"""{{
            {array_realm}
            // SAFETY: The C++ steps hand over a sequence that they created to return.
            let words = unsafe {{ crate::bindings::cpp_steps::CppStepsSequence::take(sequence) }};
            let values = libjs_rust::api::MarkedVec::new(cx.vm());
            for word in words {{
                values.push({element_value}?);
            }}
            Ok(Value::from_object(
                libjs_rust::api::Array::create_from_list(cx.vm(), array_realm, &values).upcast::<libjs_rust::api::Object>(),
            ))
        }}"""
        if idl_type.nullable:
            array = f"if sequence.is_null() {{ Ok(Value::NULL) }} else {array}"
        return f"""{{
        let sequence = {result} as *mut c_void;
        {array}
    }}"""
    if kind == "object":
        # SAFETY: The C++ steps return a live object.
        return f"Ok(Value::from_object(unsafe {{ libjs_rust::api::object_from_abi({result} as *mut libjs_rust::api::JSObject) }}))"
    if kind == "object sequence":
        sequence_type = idl_type.without_nullable()
        assert isinstance(sequence_type, IDLParameterizedType)
        element_value = rust_cpp_steps_result(
            sequence_type.parameters[0], {}, "word", context, caller_realm, in_dictionary=in_dictionary
        )
        array_realm = (
            "// NB: The array is created in the realm of the dictionary, as the C++ steps would have converted the sequence.\n"
            "            let array_realm = dictionary_realm;"
            if in_dictionary
            else "// NB: The array is created in the realm of the call, as the C++ steps would have converted the sequence.\n"
            f"            let array_realm = {realm};"
        )
        array = f"""{{
            {array_realm}
            // SAFETY: The C++ steps hand over a sequence that they created to return, which keeps its objects rooted
            //         until it is dropped, as wrapping them allocates.
            let objects = unsafe {{ crate::bindings::cpp_steps::CppStepsObjectSequence::take(sequence) }};
            let values = libjs_rust::api::MarkedVec::new(cx.vm());
            for index in 0..objects.length() {{
                let word = objects.word(index);
                values.push({element_value}?);
            }}
            drop(objects);
            Ok(Value::from_object(
                libjs_rust::api::Array::create_from_list(cx.vm(), array_realm, &values).upcast::<libjs_rust::api::Object>(),
            ))
        }}"""
        if idl_type.nullable:
            array = f"if sequence.is_null() {{ Ok(Value::NULL) }} else {array}"
        return f"""{{
        let sequence = {result} as *mut c_void;
        {array}
    }}"""
    if kind == "dictionary":
        dictionary = context.dictionary(idl_type)
        assert dictionary is not None
        member_conversions = ""
        for index, (member, _, _, member_type) in enumerate(dictionary_result_members(dictionary, "value", context)):
            member_value = rust_cpp_steps_result(member_type, {}, "word", context, caller_realm, in_dictionary=True)
            member_conversions += f"""
            if words[{2 * index}] != 0 {{
                let word = words[{2 * index + 1}];
                let value = {member_value}?;
                dictionary_object.create_data_property(cx.vm(), &libjs_rust::api::PropertyKey::from_utf8("{member.name}"), value, None, None)?;
            }}"""
        return f"""{{
        // SAFETY: The C++ steps hand over a sequence of whether each member of the dictionary is present and the word
        //         of its value, none of which is a cell: a sequence of objects keeps them rooted.
        let words = unsafe {{ crate::bindings::cpp_steps::CppStepsSequence::take({result} as *mut c_void) }};
        // 1. Let O be OrdinaryObjectCreate(%Object.prototype%).
        let dictionary_realm = {realm};
        let dictionary_object = libjs_rust::api::Object::create(
            cx.vm(),
            dictionary_realm,
            Some(dictionary_realm.intrinsics().object_prototype(cx.vm())),
        );{member_conversions}
        Ok(Value::from_object(dictionary_object))
    }}"""
    # SAFETY: The C++ steps return a live value.
    return f"Ok(unsafe {{ Value::from_raw({result}) }})"


def key_of_member(kind: str, member: Union[Attribute, Operation, Constructor]) -> MemberKey:
    if kind in ("operation", "static operation"):
        assert isinstance(member, Operation)
        return operation_key(member, kind)
    if kind == "constructor":
        assert isinstance(member, Constructor)
        return (kind, "", tuple(f"{parameter.type}{parameter.optional}" for parameter in member.parameters))
    assert isinstance(member, (Attribute, Operation))
    return (kind, member.name, ())


def rust_parameter_values(operation: Union[Operation, Constructor]) -> List[Tuple[SlotValue, str, bool]]:
    """The values of the parameters of an operation or a constructor, as rust_cpp_steps_call() takes them."""
    return [
        (parameter_slot_value(parameter), f"&{rust_local_name(parameter.name)}", True)
        for parameter in operation.parameters
    ]
