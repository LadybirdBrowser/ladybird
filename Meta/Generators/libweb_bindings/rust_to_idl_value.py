# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

# The Rust expressions that convert JS values to IDL values, https://webidl.spec.whatwg.org/#js-type-mapping, for the
# Rust bindings, which convert the JS values of every interface, whether it is implemented in Rust or in C++.

from dataclasses import dataclass
from dataclasses import field
from typing import List
from typing import Optional
from typing import TextIO
from typing import Union

from Generators.libweb_bindings.context import GenerationContext
from Generators.libweb_bindings.property_keys import rust_property_key
from Generators.libweb_bindings.rust_names import rust_identifier
from Generators.libweb_bindings.rust_names import rust_local_name
from Generators.libweb_bindings.rust_types import DECIMAL_LITERAL
from Generators.libweb_bindings.rust_types import FLOATING_POINT_TYPES
from Generators.libweb_bindings.rust_types import INTEGER_TYPES
from Generators.libweb_bindings.rust_types import TYPED_ARRAY_NAMES
from Generators.libweb_bindings.rust_types import UnsupportedByRustBindings
from Generators.libweb_bindings.rust_types import callback_interface_rust_type
from Generators.libweb_bindings.rust_types import cpp_interface
from Generators.libweb_bindings.rust_types import cpp_interface_name_constant
from Generators.libweb_bindings.rust_types import dictionary_holds_sequence_of_cells
from Generators.libweb_bindings.rust_types import dom_node_interface
from Generators.libweb_bindings.rust_types import holds_cells
from Generators.libweb_bindings.rust_types import inheriting_interfaces
from Generators.libweb_bindings.rust_types import is_callback_interface
from Generators.libweb_bindings.rust_types import is_event_interface
from Generators.libweb_bindings.rust_types import is_named_union
from Generators.libweb_bindings.rust_types import is_promise_type
from Generators.libweb_bindings.rust_types import is_record_of_cells
from Generators.libweb_bindings.rust_types import is_sequence_of_cells
from Generators.libweb_bindings.rust_types import is_unnamed_union_of_cpp_interfaces
from Generators.libweb_bindings.rust_types import is_window_proxy
from Generators.libweb_bindings.rust_types import member_other_than_undefined
from Generators.libweb_bindings.rust_types import node_class_name
from Generators.libweb_bindings.rust_types import resolved_dictionary
from Generators.libweb_bindings.rust_types import runtime_union_type
from Generators.libweb_bindings.rust_types import rust_any_interface_path
from Generators.libweb_bindings.rust_types import rust_dictionary_path
from Generators.libweb_bindings.rust_types import rust_enumeration_path
from Generators.libweb_bindings.rust_types import rust_enumeration_variant
from Generators.libweb_bindings.rust_types import rust_integer_literal
from Generators.libweb_bindings.rust_types import rust_interface
from Generators.libweb_bindings.rust_types import rust_interface_path
from Generators.libweb_bindings.rust_types import rust_type
from Generators.libweb_bindings.rust_types import rust_union_path
from Generators.libweb_bindings.rust_types import rust_union_variant
from Generators.libweb_bindings.rust_types import stores_script_values
from Generators.libweb_bindings.rust_types import typed_callback_return_type
from Generators.libweb_bindings.rust_types import union_holds_sequence_of_cells
from Generators.libweb_bindings.rust_types import union_member_types
from Utils.webidl_parser import Dictionary
from Utils.webidl_parser import DictionaryMember
from Utils.webidl_parser import Enumeration
from Utils.webidl_parser import IDLParameterizedType
from Utils.webidl_parser import IDLType
from Utils.webidl_parser import IDLUnionType
from Utils.webidl_parser import Interface
from Utils.webidl_parser import OperationParameter

# NB: CSSOMString is a string type that an implementation chooses, https://drafts.csswg.org/cssom/#cssomstring-type,
#     and it is a DOMString here, as it is in the C++ bindings.
DOM_STRING_TYPES = ("CSSOMString", "DOMString")
STRING_TYPES = ("ByteString", *DOM_STRING_TYPES, "USVString")


def buffer_source_rules(idl_type: IDLType, parameter_attributes: dict[str, str]) -> str:
    attributes = {**idl_type.extended_attributes, **parameter_attributes}
    allow_shared = "true" if "AllowShared" in attributes else "false"
    allow_resizable = "true" if "AllowResizable" in attributes else "false"
    return f"&BufferSourceRules {{ allow_shared: {allow_shared}, allow_resizable: {allow_resizable} }}"


def optional_buffer_source_rules(idl_type: Optional[IDLType]) -> str:
    return f"Some({buffer_source_rules(idl_type, {})})" if idl_type is not None else "None"


def rust_to_idl_value(
    idl_type: IDLType,
    parameter_attributes: dict[str, str],
    value: str,
    identifier: str,
    context: GenerationContext,
    what: str,
    keeps_cells_alive: bool = False,
) -> str:
    """An expression of type ThrowCompletionOr<T> that converts the JS value to the IDL value. The identifier is the
    name of the parameter or member that the value is of, which the errors of some conversions name. The value can be
    a sequence of values that are or can hold cells, or a dictionary that holds one, when what receives it keeps the
    sequence alive in a MarkedVec for as long as the reference to the VM lives: a parameter, rust_parameter_type(), or
    a member of such a dictionary, dictionary_holds_sequence_of_cells()."""
    rust_type(idl_type, context, what)
    name = idl_type.name
    attributes = {**idl_type.extended_attributes, **parameter_attributes}
    for integer_attribute in ("Clamp", "EnforceRange"):
        if integer_attribute in attributes and name not in INTEGER_TYPES:
            raise UnsupportedByRustBindings(
                f"{what} has the type {idl_type} with [{integer_attribute}], which the Rust bindings only handle on "
                "integer types"
            )
    if "LegacyNullToEmptyString" in attributes and isinstance(idl_type, IDLUnionType) and not idl_type.nullable:
        # NB: The IDL puts [LegacyNullToEmptyString] on a union for its DOMString member, as in
        #     (TrustedHTML or [LegacyNullToEmptyString] DOMString). A union that includes no nullable type or
        #     dictionary converts null to that member, https://webidl.spec.whatwg.org/#js-union
        string_members = [
            member_type
            for member_type in union_member_types(idl_type, context)
            if member_type.name in DOM_STRING_TYPES and not member_type.nullable
        ]
        if len(string_members) == 1 and not any(
            member_type.nullable or context.dictionary(member_type) is not None
            for member_type in union_member_types(idl_type, context)
        ):

            def without_legacy_null_to_empty_string(extended_attributes: dict[str, str]) -> dict[str, str]:
                return {
                    attribute: argument
                    for attribute, argument in extended_attributes.items()
                    if attribute != "LegacyNullToEmptyString"
                }

            union_type = IDLUnionType(
                idl_type.member_types,
                extended_attributes=without_legacy_null_to_empty_string(idl_type.extended_attributes),
            )
            conversion = rust_to_idl_value(
                union_type,
                without_legacy_null_to_empty_string(parameter_attributes),
                value,
                identifier,
                context,
                what,
            )
            variant = f"{rust_union_path(idl_type, context, what)}::{rust_union_variant(string_members[0])}"
            # 1. If V is null and the conversion is to an IDL type associated with the [LegacyNullToEmptyString]
            #    extended attribute, then return the DOMString value that represents the empty string.
            return f"if {value}.is_null() {{ Ok({variant}(Utf16String::default())) }} else {{ {conversion} }}"
    if "LegacyNullToEmptyString" in attributes and (idl_type.nullable or name not in DOM_STRING_TYPES):
        raise UnsupportedByRustBindings(
            f"{what} has the type {idl_type} with [LegacyNullToEmptyString], which applies to DOMString only"
        )
    # https://webidl.spec.whatwg.org/#js-nullable-type
    if idl_type.nullable:
        inner_type = idl_type.without_nullable()
        if member_other_than_undefined(inner_type) is not None:
            raise UnsupportedByRustBindings(
                f"{what} has the type {idl_type}, whose inner type includes undefined, which the Rust bindings do "
                "not convert to yet"
            )
        inner = rust_to_idl_value(inner_type, parameter_attributes, value, identifier, context, what)
        return f"if {value}.is_nullish() {{ Ok(None) }} else {{ {inner}.map(Some) }}"
    # NB: A frozen array converts as a sequence does, https://webidl.spec.whatwg.org/#js-frozen-array, and the
    #     implementation gets the values instead of the array.
    if isinstance(idl_type, IDLParameterizedType) and idl_type.name in ("sequence", "FrozenArray"):
        if keeps_cells_alive and is_sequence_of_cells(idl_type, context):
            element = rust_to_idl_value(idl_type.parameters[0], {}, "value", identifier, context, what)
            return f"sequence_from_js(vm, {value}, MarkedVec::new(vm), |value| {element})"
        element = rust_sequence_element_to_idl_value(idl_type, identifier, context, what)
        return f"sequence_from_js(vm, {value}, Vec::new(), |value| {element})"
    if isinstance(idl_type, IDLParameterizedType) and idl_type.name == "record":
        if keeps_cells_alive and is_record_of_cells(idl_type, context):
            key = rust_to_idl_value(idl_type.parameters[0], {}, "key", identifier, context, what)
            record_value = rust_to_idl_value(idl_type.parameters[1], {}, "value", identifier, context, what)
            return f"record_from_js(vm, {value}, MarkedVec::new(vm), |key| {key}, |value| {record_value})"
        return rust_record_to_idl_value(idl_type, value, identifier, context, what)
    if isinstance(idl_type, IDLParameterizedType) and idl_type.name == "Promise":
        if stores_script_values():
            return f"to_promise(vm, {value}).map(crate::bindings::world::StoredPromise::from)"
        return f"to_promise(vm, {value})"
    if isinstance(idl_type, IDLParameterizedType):
        raise UnsupportedByRustBindings(
            f"{what} has the type {idl_type}, which the Rust bindings do not convert to yet"
        )
    if name in DOM_STRING_TYPES:
        if "LegacyNullToEmptyString" in attributes:
            return f"to_dom_string_treating_null_as_empty(vm, {value})"
        return f"to_dom_string(vm, {value})"
    if name == "USVString":
        return f"to_usv_string(vm, {value})"
    if name == "ByteString":
        return f"to_byte_string(vm, {value})"
    if name == "boolean":
        return f"to_boolean({value})"
    if name == "any" and stores_script_values():
        return f"ThrowCompletionOr::<Value>::Ok({value}).map(crate::bindings::world::StoredValue::from)"
    if name == "object" and stores_script_values():
        return f"to_object(vm, {value}).map(|object| crate::bindings::world::StoredValue::from(Value::from_object(object)))"
    if name == "any":
        return f"ThrowCompletionOr::<Value>::Ok({value})"
    if name == "object":
        return f"to_object(vm, {value})"
    if name in INTEGER_TYPES:
        if "EnforceRange" in attributes:
            return f"to_{name.replace(' ', '_')}_enforcing_range(vm, {value})"
        if "Clamp" in attributes:
            return f"to_{name.replace(' ', '_')}_clamping(vm, {value})"
        return f"to_{name.replace(' ', '_')}(vm, {value})"
    if name == "float":
        return f'to_float(vm, {value}, "{identifier}")'
    if name == "unrestricted float":
        return f"to_unrestricted_float(vm, {value})"
    if name == "double":
        return f'to_double(vm, {value}, "{identifier}")'
    if name == "unrestricted double":
        return f"to_unrestricted_double(vm, {value})"
    if name == "ArrayBuffer":
        if "AllowShared" in attributes:
            raise UnsupportedByRustBindings(f"{what} has [AllowShared] ArrayBuffer, which Rust does not convert yet")
        return f"crate::bindings::conversions::to_array_buffer(vm, {value}, {buffer_source_rules(idl_type, parameter_attributes)})"
    if name == "SharedArrayBuffer":
        return f"to_shared_array_buffer(vm, {value}, {buffer_source_rules(idl_type, parameter_attributes)})"
    if name in TYPED_ARRAY_NAMES:
        rules = buffer_source_rules(idl_type, parameter_attributes)
        return f'to_typed_array(vm, {value}, TypedArrayKind::{name}, "{name}", {rules})'
    if runtime_union_type(idl_type, context) == "BufferSource":
        return f"to_buffer_source(vm, {value}, {buffer_source_rules(idl_type, parameter_attributes)})"
    if runtime_union_type(idl_type, context) == "ArrayBufferView":
        return f"to_array_buffer_view(vm, {value}, {buffer_source_rules(idl_type, parameter_attributes)})"
    enumeration = context.enumeration(idl_type)
    if enumeration is not None:
        return f"<{rust_enumeration_path(enumeration, context)}>::from_js(vm, {value})"
    return_type = typed_callback_return_type(idl_type, context)
    if return_type is not None and rust_type(idl_type, context, what).startswith("crate::bindings::callback::Typed"):
        # NB: The callback converts its result with the conversion to its return type, in the realm of the callback.
        convert = f"|vm, value| {rust_to_idl_value(return_type, {}, 'value', 'value', context, what)}"
        if context.callback_function(idl_type) is not None:
            return f"crate::bindings::callback::TypedCallbackFunction::from_js(vm, {value}, {convert})"
        operation = context.interfaces[idl_type.name].regular_operations[0]
        return f'crate::bindings::callback::TypedCallbackInterface::from_js(vm, {value}, "{operation.name}", {convert})'
    callback_function = context.callback_function(idl_type)
    if callback_function is not None:
        if is_promise_type(callback_function.return_type):
            return f"PromiseCallbackFunction::from_js(vm, {value})"
        return f"CallbackFunction::from_js(vm, {value})"
    if is_callback_interface(idl_type, context):
        return f"{callback_interface_rust_type()}::from_js(vm, {value})"
    interface = rust_interface(idl_type, context)
    if interface is not None:
        if inheriting_interfaces(interface, context):
            return f"<{rust_any_interface_path(interface)}>::from_js(vm, {value})"
        return f"to_interface::<{rust_interface_path(interface)}>(vm, {value})"
    if is_window_proxy(idl_type):
        return f"to_window_proxy(vm, {value})"
    interface = dom_node_interface(idl_type, context)
    if interface is not None:
        return f'to_dom_node(vm, {value}, NodeClassId::{node_class_name(interface, context)}, "{interface.name}")'
    interface = cpp_interface(idl_type, context)
    if interface is not None:
        return f'to_cpp_interface(vm, {value}, {cpp_interface_name_constant(interface)}, "{interface.name}")'
    if is_unnamed_union_of_cpp_interfaces(idl_type, context):
        interface_names = ", ".join(
            cpp_interface_name_constant(context.interfaces[member_type.name])
            for member_type in idl_type.flattened_member_types()
        )
        return f"to_cpp_interface_in_union(vm, {value}, &[{interface_names}])"
    dictionary = resolved_dictionary(idl_type, context)
    if dictionary is not None:
        if dictionary_holds_sequence_of_cells(dictionary, context) and not keeps_cells_alive:
            raise UnsupportedByRustBindings(
                f"{what} has the type {idl_type}, a dictionary that holds a sequence of values that are or can hold "
                "cells, which the Rust bindings only convert to as a parameter yet"
            )
        return f"<{rust_dictionary_path(dictionary, context)}>::from_js(vm, {value})"
    if isinstance(idl_type, IDLUnionType) and is_named_union(idl_type, context):
        members = union_members_by_kind(idl_type, context, what)
        # NB: The conversion of a named union is written once, for every parameter of its type.
        allowances = sorted(set(parameter_attributes) & {"AllowShared", "AllowResizable"})
        if allowances:
            raise UnsupportedByRustBindings(
                f"{what} has the extended attributes {allowances} on the union type {idl_type}, which the Rust "
                "bindings only handle on the members of the union"
            )
        path = rust_union_path(idl_type, context, what)
        if members.names_numeric_argument:
            return f'<{path}>::from_js_with_identifier(vm, {value}, "{identifier}")'
        return f"<{path}>::from_js(vm, {value})"
    raise UnsupportedByRustBindings(f"{what} has the type {idl_type}, which the Rust bindings do not convert to yet")


def rust_sequence_element_to_idl_value(
    sequence_type: IDLParameterizedType, identifier: str, context: GenerationContext, what: str
) -> str:
    """The conversion of the JS value `value` to an element of the sequence type."""
    element_type = sequence_type.parameters[0]
    if holds_cells(element_type, context):
        # NB: The elements are gathered in a Vec, which hides cells from the collector while the rest are converted.
        raise UnsupportedByRustBindings(
            f"{what} has the type {sequence_type}, a sequence of values that are or can hold cells, which the Rust "
            "bindings do not convert to yet"
        )
    return rust_to_idl_value(element_type, {}, "value", identifier, context, what)


def rust_record_to_idl_value(
    record_type: IDLParameterizedType, value: str, identifier: str, context: GenerationContext, what: str
) -> str:
    """The conversion of the JS value to the record type."""
    key_type, value_type = record_type.parameters
    if holds_cells(value_type, context):
        # NB: The entries are gathered in a Vec, which hides cells from the collector while the rest are converted.
        raise UnsupportedByRustBindings(
            f"{what} has the type {record_type}, a record of values that are or can hold cells, which the Rust "
            "bindings do not convert to yet"
        )
    key = rust_to_idl_value(key_type, {}, "key", identifier, context, what)
    record_value = rust_to_idl_value(value_type, {}, "value", identifier, context, what)
    return f"record_from_js(vm, {value}, Vec::new(), |key| {key}, |value| {record_value})"


@dataclass
class UnionMembers:
    """The members of a union by the kinds that the Rust bindings distinguish between when they convert a JS value to
    the union."""

    object_type: Optional[IDLType] = None
    dictionary_type: Optional[IDLType] = None
    string_type: Optional[IDLType] = None
    numeric_type: Optional[IDLType] = None
    boolean_type: Optional[IDLType] = None
    sequence_type: Optional[IDLParameterizedType] = None
    record_type: Optional[IDLParameterizedType] = None
    buffer_source_type: Optional[IDLType] = None
    array_buffer_type: Optional[IDLType] = None
    shared_array_buffer_type: Optional[IDLType] = None
    array_buffer_view_type: Optional[IDLType] = None
    typed_array_types: List[IDLType] = field(default_factory=list)
    enumeration_types: List[IDLType] = field(default_factory=list)
    # The interfaces, implemented in either language, in the order of the union.
    interface_types: List[IDLType] = field(default_factory=list)
    callback_function_type: Optional[IDLType] = None

    @property
    def names_numeric_argument(self) -> bool:
        return (
            bool(self.enumeration_types)
            and self.numeric_type is not None
            and self.numeric_type.name
            in (
                "float",
                "double",
            )
        )


def union_members_by_kind(union_type: IDLUnionType, context: GenerationContext, what: str) -> UnionMembers:
    members = UnionMembers()
    for member_type in union_member_types(union_type, context):
        if runtime_union_type(member_type, context) == "BufferSource" and members.buffer_source_type is None:
            members.buffer_source_type = member_type
        elif runtime_union_type(member_type, context) == "ArrayBufferView":
            members.array_buffer_view_type = member_type
        elif member_type.name == "ArrayBuffer":
            members.array_buffer_type = member_type
        elif member_type.name == "SharedArrayBuffer":
            members.shared_array_buffer_type = member_type
        elif member_type.name == "object" and members.object_type is None:
            members.object_type = member_type
        elif resolved_dictionary(member_type, context) is not None and members.dictionary_type is None:
            members.dictionary_type = member_type
        elif member_type.name in STRING_TYPES and members.string_type is None:
            members.string_type = member_type
        elif (
            member_type.name in INTEGER_TYPES or member_type.name in FLOATING_POINT_TYPES
        ) and members.numeric_type is None:
            members.numeric_type = member_type
        elif member_type.name == "boolean" and members.boolean_type is None:
            members.boolean_type = member_type
        elif context.enumeration(member_type) is not None:
            members.enumeration_types.append(member_type)
        elif member_type.name in TYPED_ARRAY_NAMES:
            members.typed_array_types.append(member_type)
        elif (
            is_window_proxy(member_type)
            or cpp_interface(member_type, context) is not None
            or rust_interface(member_type, context) is not None
        ):
            members.interface_types.append(member_type)
        elif context.callback_function(member_type) is not None and members.callback_function_type is None:
            members.callback_function_type = member_type
        elif (
            isinstance(member_type, IDLParameterizedType)
            and member_type.name == "sequence"
            and members.sequence_type is None
        ):
            members.sequence_type = member_type
        elif (
            isinstance(member_type, IDLParameterizedType)
            and member_type.name == "record"
            and members.record_type is None
        ):
            members.record_type = member_type
        else:
            raise UnsupportedByRustBindings(
                f"{what} has the union type {union_type}, and the Rust bindings do not convert a JS value to a "
                f"union with the member {member_type} yet"
            )
    return members


def rust_numeric_literal(literal: Optional[str], idl_type_name: str) -> Optional[str]:
    """The Rust literal of a number of the IDL, if it is a value of the numeric type."""
    if idl_type_name in FLOATING_POINT_TYPES and literal is not None and DECIMAL_LITERAL.fullmatch(literal):
        return f"{literal}_{FLOATING_POINT_TYPES[idl_type_name]}"
    if idl_type_name in INTEGER_TYPES:
        return rust_integer_literal(literal, idl_type_name)
    return None


def rust_string_literal(default_value: Optional[str], idl_type_name: str, what: str) -> Optional[str]:
    """The Rust expression of a string of the IDL, if the default value is one, as a value of the string type."""
    if idl_type_name not in STRING_TYPES:
        return None
    if default_value is None or not default_value.startswith('"'):
        return None
    string = default_value[1:-1]
    if not string.isascii() or "\\" in string:
        raise UnsupportedByRustBindings(f"{what} has the default value {default_value}")
    if idl_type_name == "USVString":
        return f'UsvString::from_ascii(b"{string}")'
    if idl_type_name == "ByteString":
        return f'ByteString::from_bytes(b"{string}".to_vec())'
    return f'Utf16String::from_ascii(b"{string}")'


def rust_default_value(
    member: Union[OperationParameter, DictionaryMember], context: GenerationContext, what: str
) -> str:
    """An expression of the default value of the parameter or of the dictionary member."""
    name = member.type.name
    default_value = member.default_value
    if member.type.nullable and default_value == "null":
        return "None"

    # NB: A nullable type with another default value has that value, not null.
    def value(literal: str) -> str:
        return f"Some({literal})" if member.type.nullable else literal

    string_literal = rust_string_literal(default_value, name, what)
    if string_literal is not None:
        return value(string_literal)
    if name == "boolean" and default_value in ("true", "false"):
        return value(default_value)
    numeric_literal = rust_numeric_literal(default_value, name)
    if numeric_literal is not None:
        return value(numeric_literal)
    if member.type.nullable and default_value == "null":
        return "None"
    if name == "any" and default_value in ("null", "undefined"):
        constant = "NULL" if default_value == "null" else "UNDEFINED"
        if stores_script_values():
            return f"crate::bindings::world::StoredValue::{constant}"
        return f"Value::{constant}"
    if isinstance(member.type, IDLParameterizedType) and name == "sequence" and default_value == "[]":
        if is_sequence_of_cells(member.type, context):
            return "MarkedVec::new(vm)"
        return "Vec::new()"
    dictionary = resolved_dictionary(member.type, context)
    if dictionary is not None and default_value == "{}":
        # NB: The C++ bindings do not run the conversion for a missing argument either, so the members of the default
        #     value are not read from a JS object.
        if dictionary_holds_sequence_of_cells(dictionary, context):
            return f"<{rust_dictionary_path(dictionary, context)}>::empty(vm)"
        return f"<{rust_dictionary_path(dictionary, context)}>::empty()"
    enumeration = context.enumeration(member.type)
    if enumeration is not None and default_value is not None and default_value[1:-1] in enumeration.values:
        variant = rust_enumeration_variant(default_value[1:-1], enumeration)
        return f"{rust_enumeration_path(enumeration, context)}::{variant}"
    if isinstance(member.type, IDLUnionType) and is_named_union(member.type, context):
        union_members = union_members_by_kind(member.type, context, what)
        union_path = rust_union_path(member.type, context, what)
        dictionary_type = union_members.dictionary_type
        if dictionary_type is not None and default_value == "{}":
            dictionary = context.dictionaries[dictionary_type.name]
            return (
                f"{union_path}::{rust_union_variant(dictionary_type)}"
                f"(<{rust_dictionary_path(dictionary, context)}>::empty())"
            )
        string_type = union_members.string_type
        string_literal = None if string_type is None else rust_string_literal(default_value, string_type.name, what)
        if string_type is not None and string_literal is not None:
            return f"{union_path}::{rust_union_variant(string_type)}({string_literal})"
        for enumeration_type in union_members.enumeration_types:
            enumeration = context.enumeration(enumeration_type)
            assert enumeration is not None
            if default_value is not None and default_value[1:-1] in enumeration.values:
                variant = rust_enumeration_variant(default_value[1:-1], enumeration)
                return (
                    f"{union_path}::{rust_union_variant(enumeration_type)}"
                    f"({rust_enumeration_path(enumeration, context)}::{variant})"
                )
        boolean_type = union_members.boolean_type
        if boolean_type is not None and default_value in ("true", "false"):
            return f"{union_path}::{rust_union_variant(boolean_type)}({default_value})"
        # NB: A number is a value of the numeric member that the conversion to the union takes, as the C++ bindings
        #     take the default value of such a union to be.
        numeric_type = union_members.numeric_type
        numeric_literal = None if numeric_type is None else rust_numeric_literal(default_value, numeric_type.name)
        if numeric_type is not None and numeric_literal is not None:
            return f"{union_path}::{rust_union_variant(numeric_type)}({numeric_literal})"
    raise UnsupportedByRustBindings(
        f"{what} has the default value {default_value}, which the Rust bindings do not have"
    )


def dictionary_can_be_empty(context: GenerationContext, dictionary: Dictionary) -> bool:
    """Whether the dictionary has a value without members: none of its members or of those of the dictionaries it
    inherits from is required."""
    return not any(
        member.required
        for inherited_dictionary in context.dictionary_inheritance_stack(dictionary)
        for member in inherited_dictionary.members
    )


def write_dictionary_from_js(out: TextIO, context: GenerationContext, dictionary: Dictionary) -> None:
    """The conversion of a JS value to the dictionary's struct, which reads the members in the order of the C++
    bindings, the lexicographical one that the parser puts them in. The struct is built by naming every field, so that
    one that does not match the members of the dictionary does not compile."""
    path = rust_dictionary_path(dictionary, context)
    holds_sequence_of_cells = dictionary_holds_sequence_of_cells(dictionary, context)
    conversions = []
    empty_fields = []
    parent_field = []
    parent_conversion = ""
    if dictionary.parent_name:
        # NB: The struct of a dictionary that inherits from another holds that dictionary's struct in the field
        #     `parent`, whose members are converted first, step 4 of https://webidl.spec.whatwg.org/#js-dictionary
        parent = context.dictionaries[dictionary.parent_name]
        parent_path = rust_dictionary_path(parent, context)
        parent_field = ["parent"]
        parent_conversion = f"            let parent = <{parent_path}>::from_js(vm, value)?;\n"
        if dictionary_holds_sequence_of_cells(parent, context):
            # NB: The struct of the parent keeps its sequences alive for as long as the reference to the VM lives, as
            #     this one does.
            empty_fields.append(f"parent: <{parent_path}>::empty(vm)")
        else:
            empty_fields.append(f"parent: <{parent_path} as EmptyDictionary>::empty()")
    for member in dictionary.members:
        what = f"{dictionary.name}.{member.name}"
        local = rust_local_name(member.name)
        conversion = rust_to_idl_value(
            member.type,
            member.extended_attributes,
            "member",
            member.name,
            context,
            what,
            keeps_cells_alive=holds_sequence_of_cells,
        )
        if member.required:
            missing = f"""return vm.throw_completion(
                    ErrorKind::TypeError,
                    ErrorType::MissingRequiredProperty,
                    &[&"{member.name}"],
                )"""
            present = f"{conversion}?"
        elif member.default_value is not None:
            missing = rust_default_value(member, context, what)
            present = f"{conversion}?"
            empty_fields.append(f"{rust_identifier(member.name)}: {missing}")
        else:
            missing = "None"
            present = f"Some({conversion}?)"
            empty_fields.append(f"{rust_identifier(member.name)}: None")
        conversions.append(
            f"""            let {local} = match dictionary_member(vm, object, {rust_property_key(member.name)})? {{
                Some(member) => {present},
                None => {missing},
            }};
"""
        )
    fields = ", ".join(
        parent_field
        + [f"{rust_identifier(member.name)}: {rust_local_name(member.name)}" for member in dictionary.members]
    )
    # NB: A dictionary without members of its own only checks that the value can be one.
    object = "object" if dictionary.members else "_object"
    if holds_sequence_of_cells:
        # NB: The struct keeps the sequences of its members alive in MarkedVecs for as long as the reference to the VM
        #     lives, a lifetime that the result of FromJs::from_js() cannot have, so the conversions are its methods.
        empty = ""
        if dictionary_can_be_empty(context, dictionary):
            vm = "vm" if any("vm" in field for field in empty_fields) else "_vm"
            empty = f"""
        pub(crate) fn empty({vm}: &'vm Vm) -> Self {{
            Self {{ {", ".join(empty_fields)} }}
        }}
"""
        out.write(
            f"""
    /// The conversion of a JS value to the dictionary {dictionary.name}, https://webidl.spec.whatwg.org/#js-dictionary
    /// whose struct keeps the sequences of its members alive for as long as the reference to the VM lives.
    impl<'vm> {path}<'vm> {{
        pub(crate) fn from_js(vm: &'vm Vm, value: Value) -> ThrowCompletionOr<Self> {{
            let {object} = dictionary_object(vm, value, "{dictionary.name}")?;
{parent_conversion}{"".join(conversions)}            Ok(Self {{ {fields} }})
        }}
{empty}    }}
"""
        )
        return
    out.write(
        f"""
    /// The conversion of a JS value to the dictionary {dictionary.name}, https://webidl.spec.whatwg.org/#js-dictionary
    impl FromJs for {path} {{
        fn from_js(vm: &Vm, value: Value) -> ThrowCompletionOr<Self> {{
            let {object} = dictionary_object(vm, value, "{dictionary.name}")?;
{parent_conversion}{"".join(conversions)}            Ok(Self {{ {fields} }})
        }}
    }}
"""
    )
    if dictionary_can_be_empty(context, dictionary):
        out.write(
            f"""
    impl EmptyDictionary for {path} {{
        fn empty() -> Self {{
            Self {{ {", ".join(empty_fields)} }}
        }}
    }}
"""
        )


def write_enumeration_from_js(out: TextIO, context: GenerationContext, enumeration: Enumeration) -> None:
    """The conversion of a JS value to the enum of an enumeration, which the module of its IDL file defines with a
    variant for each value, named as the C++ bindings name theirs."""
    values = ", ".join(f'"{value}"' for value in enumeration.values)
    arms = "".join(
        f"                {index} => Self::{rust_enumeration_variant(value, enumeration)},\n"
        for index, value in enumerate(enumeration.values)
    )
    out.write(
        f"""
    impl Enumeration for {rust_enumeration_path(enumeration, context)} {{
        fn from_string(s: &Utf16String) -> Option<Self> {{
            let index = crate::bindings::conversions::enumeration_index(s, &[{values}])?;
            Some(match index {{
{arms}                _ => unreachable!("index is within the enumeration values"),
            }})
        }}
    }}

    impl FromJs for {rust_enumeration_path(enumeration, context)} {{
        // https://webidl.spec.whatwg.org/#js-to-enumeration
        fn from_js(vm: &Vm, value: Value) -> ThrowCompletionOr<Self> {{
            // 1. Let S be the result of calling ? ToString(V).
            let s = value.to_utf16_string(vm)?;

            // 2. If S is not one of E’s enumeration values, then throw a TypeError.
            let Some(value) = <Self as Enumeration>::from_string(&s) else {{
                return vm.throw_completion(ErrorKind::TypeError, ErrorType::InvalidEnumerationValue, &[&s, &"{enumeration.name}"]);
            }};

            // 3. Return the enumeration value of type E that is equal to S.
            Ok(value)
        }}
    }}
"""
    )


def write_any_interface_from_js(out: TextIO, interface: Interface, context: GenerationContext) -> None:
    """The conversion of a JS value to the enum of an object of an interface that others inherit from,
    rust_any_interface_path(), whose variant is the interface of the object."""
    interface_path = rust_interface_path(interface)
    any_interface_path = rust_any_interface_path(interface)
    arms = "".join(
        f"""                if let Some(object) = implementation_if::<{rust_interface_path(implementing)}>(value.as_object()) {{
                    return Ok(Self::{implementing.name}(object));
                }}
"""
        for implementing in [interface] + inheriting_interfaces(interface, context)
    )
    arms += """                unreachable!("a wrapper of the interface wraps an object of it or of an interface that inherits from it");
"""
    if is_event_interface(interface, context):
        arms = f"""                return Ok({any_interface_path}::of_wrapper(value.as_object()));
"""
    out.write(
        f"""
    /// The conversion of a JS value to an object of the interface {interface.name} or of one that inherits from it,
    /// https://webidl.spec.whatwg.org/#js-interface
    impl FromJs for {any_interface_path} {{
        fn from_js(vm: &Vm, value: Value) -> ThrowCompletionOr<Self> {{
            // 1. If V implements I, then return the IDL interface type value that represents a reference to that
            //    platform object.
            if value.is_object() && is_host_instance_of(&value.as_object(), <{interface_path} as Interface>::wrapper_class()) {{
{arms}            }}
            // 2. Throw a TypeError.
            vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&"{interface.name}"])
        }}
    }}
"""
    )


def write_union_from_js(out: TextIO, context: GenerationContext, union_type: IDLUnionType) -> None:
    """The conversion of a JS value to the enum of a union, with the steps of https://webidl.spec.whatwg.org/#js-union
    that apply to its members, in the order of the C++ bindings."""
    what = f"the union {union_type}"
    path = rust_union_path(union_type, context, what)
    members = union_members_by_kind(union_type, context, what)
    holds_sequence_of_cells = union_holds_sequence_of_cells(union_type, context)
    dictionary_type = members.dictionary_type
    string_type = members.string_type
    array_buffer_type = members.array_buffer_type
    shared_array_buffer_type = members.shared_array_buffer_type
    array_buffer_view_type = members.array_buffer_view_type
    steps = []
    dictionary_conversion = None
    if dictionary_type is not None:
        dictionary_path = rust_dictionary_path(context.dictionaries[dictionary_type.name], context)
        dictionary_conversion = (
            f"Ok(Self::{rust_union_variant(dictionary_type)}(<{dictionary_path}>::from_js(vm, value)?))"
        )
    if (
        members.typed_array_types
        or members.callback_function_type is not None
        or members.sequence_type is not None
        or members.record_type is not None
        or members.interface_types
        or members.buffer_source_type is not None
        or array_buffer_type is not None
        or shared_array_buffer_type is not None
        or array_buffer_view_type is not None
    ):
        if dictionary_conversion is not None:
            steps.append(
                f"""            // 4. If V is null or undefined, then:
            //     1. If types includes a dictionary type, then return the result of converting V to that
            //        dictionary type.
            if value.is_nullish() {{
                return {dictionary_conversion};
            }}
"""
            )
        steps.append("            if value.is_object() {\n")
        for interface_type in members.interface_types:
            steps.append(
                """                // 5. If V is a platform object, then:
                //     1. If types includes an interface type that V implements, then return the IDL value that is a
                //        reference to the object V.
"""
            )
            if is_window_proxy(interface_type):
                steps.append(
                    f"""                if let Some(window_proxy) = window_proxy_from_object(value.as_object()) {{
                    return Ok(Self::{rust_union_variant(interface_type)}(window_proxy));
                }}
"""
                )
                continue
            interface = context.interfaces[interface_type.name]
            if dom_node_interface(interface_type, context) is not None:
                steps.append(
                    f"""                if let Some(node) = DomNode::of_wrapper(&value.as_object(), NodeClassId::{node_class_name(interface, context)}) {{
                    return Ok(Self::{rust_union_variant(interface_type)}(node));
                }}
"""
                )
                continue
            if rust_interface(interface_type, context) is not None and inheriting_interfaces(interface, context):
                # NB: A wrapper of the interface wraps an object of the interface or of one that inherits from it,
                #     which the variant holds as such.
                interface_path = rust_interface_path(interface)
                any_interface_path = rust_any_interface_path(interface)
                steps.append(
                    f"""                if is_host_instance_of(&value.as_object(), <{interface_path} as Interface>::wrapper_class()) {{
"""
                )
                for implementing in [interface] + inheriting_interfaces(interface, context):
                    steps.append(
                        f"""                    if let Some(object) = implementation_if::<{rust_interface_path(implementing)}>(value.as_object()) {{
                        return Ok(Self::{rust_union_variant(interface_type)}({any_interface_path}::{implementing.name}(object)));
                    }}
"""
                    )
                steps.append(
                    """                    unreachable!("a wrapper of the interface wraps an object of it or of an interface that inherits from it");
                }
"""
                )
                continue
            if rust_interface(interface_type, context) is not None:
                interface_path = rust_interface_path(interface)
                steps.append(
                    f"""                if is_host_instance_of(&value.as_object(), <{interface_path} as Interface>::wrapper_class()) {{
                    return Ok(Self::{rust_union_variant(interface_type)}(implementation_of::<{interface_path}>(value.as_object())));
                }}
"""
                )
                continue
            steps.append(
                f"""                if implements_cpp_interface(value.as_object(), {cpp_interface_name_constant(interface)}) {{
                    // SAFETY: The object is a wrapper of an object that implements the interface.
                    let object = unsafe {{ CppInterface::from_wrapper(value.as_object()) }};
                    return Ok(Self::{rust_union_variant(interface_type)}(object));
                }}
"""
            )
        if members.buffer_source_type is not None:
            rules = buffer_source_rules(members.buffer_source_type, {})
            steps.append(
                f"""                // 6. If V is an Object, V has an [[ArrayBufferData]] internal slot, and IsSharedArrayBuffer(V) is
                //    false, then:
                //     1. If types includes ArrayBuffer, then return the result of converting V to ArrayBuffer.
                // 8. If V is an Object and V has a [[DataView]] internal slot, then:
                //     1. If types includes DataView, then return the result of converting V to DataView.
                // 9. If V is an Object and V has a [[TypedArrayName]] internal slot, then:
                //     1. If types includes a typed array type whose name is the value of V's [[TypedArrayName]]
                //        internal slot, then return the result of converting V to that type.
                if let Some(buffer_source) = buffer_source_if(vm, value.as_object(), BufferSourceTypes {{
                    array_buffer_type: Some({rules}),
                    shared_array_buffer_type: None,
                    array_buffer_view_type: Some({rules}),
                }})? {{
                    return Ok(Self::BufferSource(buffer_source));
                }}
"""
            )
        if array_buffer_type is not None or shared_array_buffer_type is not None or array_buffer_view_type is not None:
            if array_buffer_type is not None and "AllowShared" in array_buffer_type.extended_attributes:
                raise UnsupportedByRustBindings(
                    f"{what} has [AllowShared] ArrayBuffer, which Rust does not convert yet"
                )
            steps.append(
                f"""                // 6. If V is an Object, V has an [[ArrayBufferData]] internal slot, and IsSharedArrayBuffer(V) is
                //    false, then:
                //     1. If types includes ArrayBuffer, then return the result of converting V to ArrayBuffer.
                // 7. If V is an Object, V, has an [[ArrayBufferData]] internal slot, and IsSharedArrayBuffer(V) is
                //    true, then:
                //     1. If types includes SharedArrayBuffer, then return the result of converting V to
                //        SharedArrayBuffer.
                // 8. If V is an Object and V has a [[DataView]] internal slot, then:
                //     1. If types includes DataView, then return the result of converting V to DataView.
                // 9. If V is an Object and V has a [[TypedArrayName]] internal slot, then:
                //     1. If types includes a typed array type whose name is the value of V's [[TypedArrayName]]
                //        internal slot, then return the result of converting V to that type.
                if let Some(buffer_source) = buffer_source_if(vm, value.as_object(), BufferSourceTypes {{
                    array_buffer_type: {optional_buffer_source_rules(array_buffer_type)},
                    shared_array_buffer_type: {optional_buffer_source_rules(shared_array_buffer_type)},
                    array_buffer_view_type: {optional_buffer_source_rules(array_buffer_view_type)},
                }})? {{
                    // NB: The match wraps the converted value in the union's Rust enum.
                    return Ok(match buffer_source {{
"""
            )
            if array_buffer_type is not None:
                guard = " if !buffer.is_shared_array_buffer()" if shared_array_buffer_type is not None else ""
                buffer = "Some(buffer)" if array_buffer_type.nullable else "buffer"
                variant = rust_union_variant(array_buffer_type)
                steps.append(
                    f"                        BufferSource::ArrayBuffer(buffer){guard} => Self::{variant}({buffer}),\n"
                )
            if shared_array_buffer_type is not None:
                buffer = "Some(buffer)" if shared_array_buffer_type.nullable else "buffer"
                variant = rust_union_variant(shared_array_buffer_type)
                steps.append(
                    f"                        BufferSource::ArrayBuffer(buffer) => Self::{variant}({buffer}),\n"
                )
            if array_buffer_view_type is not None:
                data_view = "ArrayBufferView::DataView(view)"
                typed_array = "ArrayBufferView::TypedArray(view)"
                if array_buffer_view_type.nullable:
                    data_view = f"Some({data_view})"
                    typed_array = f"Some({typed_array})"
                steps.append(
                    f"""                        BufferSource::DataView(view) => Self::ArrayBufferView({data_view}),
                        BufferSource::TypedArray(view) => Self::ArrayBufferView({typed_array}),
"""
                )
            if array_buffer_view_type is None or (array_buffer_type is None and shared_array_buffer_type is None):
                steps.append(
                    '                        _ => unreachable!("buffer_source_if only returns included buffer types"),\n'
                )
            steps.append("                    });\n                }\n")
        for typed_array_type in members.typed_array_types:
            name = typed_array_type.name
            conversion = rust_to_idl_value(typed_array_type, {}, "value", "value", context, what)
            steps.append(
                f"""                // 9. If V is an Object and V has a [[TypedArrayName]] internal slot, then:
                //     1. If types includes a typed array type whose name is the value of V's [[TypedArrayName]]
                //        internal slot, then return the result of converting V to that type.
                let typed_array = value.as_object().downcast::<TypedArrayBase>();
                if typed_array.is_some_and(|typed_array| typed_array.kind() == TypedArrayKind::{name}) {{
                    return Ok(Self::{rust_union_variant(typed_array_type)}({conversion}?));
                }}
"""
            )
        if members.callback_function_type is not None:
            conversion = rust_to_idl_value(members.callback_function_type, {}, "value", "value", context, what)
            steps.append(
                f"""                // 10. If IsCallable(V) is true, then:
                //     1. If types includes a callback function type, then return the result of converting V to
                //        that callback function type.
                if value.as_object().is_function() {{
                    return Ok(Self::{rust_union_variant(members.callback_function_type)}({conversion}?));
                }}
"""
            )
        if members.sequence_type is not None and holds_sequence_of_cells:
            element = rust_to_idl_value(members.sequence_type.parameters[0], {}, "value", "value", context, what)
            steps.append(
                f"""                // 11. If V is an Object, then:
                //     2. If types includes a sequence type, then:
                //         1. Let method be ? GetMethod(V, %Symbol.iterator%).
                //         2. If method is not undefined, return the result of creating a sequence of that type from
                //            V and method.
                if let Some(method) = iterator_method(vm, value)? {{
                    return Ok(Self::Sequence(sequence_from_iterable(vm, value, method, MarkedVec::new(vm), |value| {element})?));
                }}
"""
            )
        elif members.sequence_type is not None:
            element = rust_sequence_element_to_idl_value(members.sequence_type, "value", context, what)
            steps.append(
                f"""                // 11. If V is an Object, then:
                //     2. If types includes a sequence type, then:
                //         1. Let method be ? GetMethod(V, %Symbol.iterator%).
                //         2. If method is not undefined, return the result of creating a sequence of that type from
                //            V and method.
                if let Some(method) = iterator_method(vm, value)? {{
                    return Ok(Self::Sequence(sequence_from_iterable(vm, value, method, Vec::new(), |value| {element})?));
                }}
"""
            )
        if dictionary_conversion is not None:
            steps.append(
                f"""                //     4. If types includes a dictionary type, then return the result of converting V to that
                //        dictionary type.
                return {dictionary_conversion};
"""
            )
        elif members.record_type is not None:
            conversion = rust_record_to_idl_value(members.record_type, "value", "value", context, what)
            steps.append(
                f"""                //     5. If types includes a record type, then return the result of converting V to that record
                //        type.
                return Ok(Self::{rust_union_variant(members.record_type)}({conversion}?));
"""
            )
        steps.append("            }\n")
    elif dictionary_conversion is not None:
        steps.append(
            f"""            // 4. If V is null or undefined, then:
            //     1. If types includes a dictionary type, then return the result of converting V to that
            //        dictionary type.
            // 11. If V is an Object, then:
            //     4. If types includes a dictionary type, then return the result of converting V to that
            //        dictionary type.
            if value.is_nullish() || value.is_object() {{
                return {dictionary_conversion};
            }}
"""
        )
    if members.object_type is not None:
        steps.append(
            """            // 11. If V is an Object, then:
            //     7. If types includes object, then return the IDL value that is a reference to the object V.
            // NB: The union keeps the object as a StoredValue, as it is of the world of the call that converts it.
            if value.is_object() {
                return Ok(Self::Object(crate::bindings::world::StoredValue::from(value)));
            }
"""
        )
    boolean_type = members.boolean_type
    if boolean_type is not None:
        steps.append(
            f"""            // 12. If V is a Boolean, then:
            //     1. If types includes boolean, then return the result of converting V to boolean.
            if value.is_boolean() {{
                return Ok(Self::{rust_union_variant(boolean_type)}(value.as_bool()));
            }}
"""
        )
    numeric_type = members.numeric_type
    numeric_conversion = None
    if numeric_type is not None:
        if members.names_numeric_argument:
            numeric_conversion = f"to_{numeric_type.name}(vm, value, identifier)"
        else:
            numeric_conversion = rust_to_idl_value(numeric_type, {}, "value", "value", context, what)
        steps.append(
            f"""            // 13. If V is a Number, then:
            //     1. If types includes a numeric type, then return the result of converting V to that numeric type.
            if value.is_number() {{
                return Ok(Self::{rust_union_variant(numeric_type)}({numeric_conversion}?));
            }}
"""
        )
    if members.enumeration_types:
        steps.append(
            "            if value.is_string() {\n                let enumeration_string = to_dom_string(vm, value)?;\n"
        )
        for enumeration_type in members.enumeration_types:
            enumeration = context.enumeration(enumeration_type)
            assert enumeration is not None
            path_to_enumeration = rust_enumeration_path(enumeration, context)
            for enumeration_value in enumeration.values:
                variant = rust_enumeration_variant(enumeration_value, enumeration)
                steps.append(
                    f'''                if enumeration_string == Utf16String::from_ascii(b"{enumeration_value}") {{
                    return Ok(Self::{rust_union_variant(enumeration_type)}({path_to_enumeration}::{variant}));
                }}
'''
                )
        steps.append("            }\n")
    if string_type is not None:
        conversion = rust_to_idl_value(string_type, {}, "value", "value", context, what)
        steps.append(
            f"""            // 15. If types includes a string type, then return the result of converting V to that type.
            Ok(Self::{rust_union_variant(string_type)}({conversion}?))
"""
        )
    elif numeric_type is not None:
        steps.append(
            f"""            // 17. If types includes a numeric type, then return the result of converting V to that numeric type.
            Ok(Self::{rust_union_variant(numeric_type)}({numeric_conversion}?))
"""
        )
    elif boolean_type is not None:
        steps.append(
            f"""            // 18. If types includes boolean, then return the result of converting V to boolean.
            Ok(Self::{rust_union_variant(boolean_type)}(value.to_boolean()))
"""
        )
    else:
        steps.append(
            """            // 20. Throw a TypeError.
            throw_no_union_types_matched(vm)
"""
        )
    implementation = f"impl FromJs for {path}"
    conversion = "fn from_js(vm: &Vm, value: Value)"
    if members.names_numeric_argument:
        implementation = f"impl {path}"
        conversion = "pub(crate) fn from_js_with_identifier(vm: &Vm, value: Value, identifier: &str)"
    if holds_sequence_of_cells:
        # NB: The enum keeps the sequence alive in a MarkedVec for as long as the reference to the VM lives, a lifetime
        #     that the result of FromJs::from_js() cannot have, so the conversion is its method.
        implementation = f"impl<'vm> {path}<'vm>"
        conversion = "pub(crate) fn from_js(vm: &'vm Vm, value: Value)"
        if members.names_numeric_argument:
            conversion = "pub(crate) fn from_js_with_identifier(vm: &'vm Vm, value: Value, identifier: &str)"
    out.write(
        f"""
    /// The conversion of a JS value to the union {union_type}, https://webidl.spec.whatwg.org/#js-union
    {implementation} {{
        {conversion} -> ThrowCompletionOr<Self> {{
{"".join(steps)}        }}
    }}
"""
    )
