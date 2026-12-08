# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

from typing import Optional

from Generators.libweb_bindings.attributes import leading_arguments
from Generators.libweb_bindings.context import GenerationContext
from Generators.libweb_bindings.cpp_types import idl_implementation_cpp_name
from Generators.libweb_bindings.cpp_types import is_numeric_type
from Generators.libweb_bindings.cpp_types import is_string_type
from Generators.libweb_bindings.glue_headers import bindings_glue_header_for_interface
from Utils.webidl_parser import IDLParameterizedType
from Utils.webidl_parser import IDLType
from Utils.webidl_parser import Interface
from Utils.webidl_parser import Operation


# https://webidl.spec.whatwg.org/#js-default-operations
def operation_is_default_to_json(operation: Operation) -> bool:
    return (
        operation.name == "toJSON"
        and "Default" in operation.extended_attributes
        and operation.return_type.name == "object"
    )


def bindings_wrapper_interface_name_for_operation(
    context: GenerationContext,
    interface: Interface,
    operation: Operation,
) -> str:
    for mixin in context.mixins.values():
        for mixin_operation in mixin.regular_operations:
            if (
                mixin_operation.name == operation.name
                and "ImplementedInBindings" in mixin_operation.extended_attributes
            ):
                return mixin.name

    return interface.name


def bindings_wrapper_header_for_operation(
    context: GenerationContext, interface: Interface, operation: Operation
) -> str:
    wrapper_interface_name = bindings_wrapper_interface_name_for_operation(context, interface, operation)
    return bindings_glue_header_for_interface(interface, wrapper_interface_name)


def bindings_operation_call(
    operation: Operation,
    arguments: str,
    has_this_object: bool,
    settings_object: Optional[str],
) -> str:
    """The call of the C++ steps of an [ImplementedInBindings] operation, which take the settings object first if they
    take one, see realms.cpp_steps_settings_object_realm()."""
    method_name = idl_implementation_cpp_name(operation)
    if has_this_object:
        return f"Web::Bindings::{method_name}({leading_arguments(settings_object, '*idl_object', arguments)})"
    return f"Web::Bindings::{method_name}({leading_arguments(settings_object, arguments)})"


def implementation_operation_call(
    operation: Operation,
    arguments: str,
    settings_object: Optional[str],
    extra_argument: Optional[str] = None,
) -> str:
    """The call of the C++ method of an operation, which takes the settings object first if it takes one, see
    realms.cpp_steps_settings_object_realm(), and the promise last if the bindings create it."""
    method_name = idl_implementation_cpp_name(operation)
    return f"idl_object->{method_name}({leading_arguments(settings_object, arguments, extra_argument or '')})"


# https://webidl.spec.whatwg.org/#dfn-json-types
def idl_type_is_json_type(idl_type: IDLType, context: GenerationContext) -> bool:
    # The JSON types are:
    # * nullable types whose inner type is a JSON type,
    if idl_type.nullable:
        return idl_type_is_json_type(idl_type.without_nullable(), context)

    if isinstance(idl_type, IDLParameterizedType):
        # * sequence types whose parameterized type is a JSON type,
        # * frozen array types whose parameterized type is a JSON type,
        if idl_type.name in ("sequence", "FrozenArray"):
            return idl_type_is_json_type(idl_type.parameters[0], context)
        # * records where all of their values are JSON types,
        if idl_type.name == "record":
            return idl_type_is_json_type(idl_type.parameters[1], context)

    # * interface types that have a toJSON operation declared on themselves or one of their inherited interfaces.
    interface = context.interface(idl_type)
    if interface is not None:
        return any(
            operation.name == "toJSON" and "Default" in operation.extended_attributes
            for interface_in_chain in context.inheritance_stack(interface)
            for operation in interface_in_chain.regular_operations
        )

    # FIXME: * dictionary types where the types of all members declared on the dictionary and all its inherited dictionaries are JSON types,

    # * numeric types,
    # * boolean,
    # * string types,
    # * object,
    return (
        is_numeric_type(idl_type.name)
        or idl_type.name == "boolean"
        or is_string_type(idl_type.name)
        or idl_type.name == "object"
        or context.enumeration(idl_type) is not None
    )
