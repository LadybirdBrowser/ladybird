# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

from typing import Optional
from typing import TextIO

from Generators.libweb_bindings import overload_resolution
from Generators.libweb_bindings.context import GenerationContext
from Generators.libweb_bindings.cpp_types import idl_implementation_cpp_name
from Generators.libweb_bindings.cpp_types import is_numeric_type
from Generators.libweb_bindings.cpp_types import is_string_type
from Generators.libweb_bindings.extended_attributes import wrap_with_extended_attribute_exposure_checks
from Generators.libweb_bindings.glue_headers import bindings_glue_header_for_interface
from Generators.libweb_bindings.includes import GeneratedIncludes
from Generators.libweb_bindings.realms import member_passes_realm_to_implementation
from Generators.libweb_bindings.rust_types import is_member_implemented_in_rust
from Generators.libweb_bindings.rust_types import is_stringifier_implemented_in_rust
from Generators.libweb_bindings.rust_types import rust_member_definition_entry_point
from Generators.libweb_bindings.rust_types import rust_static_operation_definition_entry_point
from Generators.libweb_bindings.rust_types import without_rust_bindings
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


def bindings_operation_arguments(arguments: str, has_this_object: bool, realm_argument: str = "realm") -> str:
    bindings_arguments = [realm_argument]
    if has_this_object:
        bindings_arguments.append("*idl_object")
    if arguments:
        bindings_arguments.append(arguments)
    return ", ".join(bindings_arguments)


def bindings_operation_call(
    operation: Operation,
    arguments: str,
    has_this_object: bool,
    realm_argument: str = "realm",
    receiver: str = "*idl_object",
) -> str:
    method_name = idl_implementation_cpp_name(operation)
    if has_this_object:
        bindings_arguments_without_realm = f"implementation, {arguments}" if arguments else "implementation"
        bindings_arguments_with_realm = (
            f"{realm_argument}, implementation, {arguments}" if arguments else f"{realm_argument}, implementation"
        )
        no_realm_call = f"Web::Bindings::{method_name}({bindings_arguments_without_realm})"
        realm_call = f"Web::Bindings::{method_name}({bindings_arguments_with_realm})"
        if member_passes_realm_to_implementation(operation):
            no_realm_call, realm_call = realm_call, no_realm_call
        return f"""Web::Bindings::invoke_first_available({receiver},
        [&](auto& implementation) -> decltype({no_realm_call}) {{ return {no_realm_call}; }},
        [&](auto& implementation) -> decltype({realm_call}) {{ return {realm_call}; }})"""

    bindings_arguments = bindings_operation_arguments(arguments, has_this_object, realm_argument)
    if has_this_object:
        return f"Web::Bindings::{method_name}({bindings_arguments})"
    # NB: The steps of a static operation take the settings object of the principal realm of the current realm, if
    #     they need no more of it than what does not depend on the wrapper world of the call.
    settings_arguments = (
        f"*HTML::web_bindings_settings_object_of_realm(&call_realm), {arguments}"
        if arguments
        else "*HTML::web_bindings_settings_object_of_realm(&call_realm)"
    )
    realm_arguments = f"call_realm, {arguments}" if arguments else "call_realm"
    settings_call = f"Web::Bindings::{method_name}({settings_arguments})"
    realm_call = f"Web::Bindings::{method_name}({realm_arguments})"
    return f"""Web::Bindings::invoke_first_available({realm_argument},
        [&](auto& call_realm) -> decltype({settings_call}) {{ return {settings_call}; }},
        [&](auto& call_realm) -> decltype({realm_call}) {{ return {realm_call}; }})"""


def implementation_operation_call(
    interface: Interface,
    operation: Operation,
    arguments: str,
    realm_argument: str = "realm",
    extra_argument: Optional[str] = None,
    receiver: str = "*idl_object",
) -> str:
    callee_arguments_with_realm = f"{realm_argument}, {arguments}" if arguments else realm_argument
    callee_arguments_with_vm = f"vm, {arguments}" if arguments else "vm"
    if extra_argument is not None:
        arguments = f"{arguments}, {extra_argument}" if arguments else extra_argument
        callee_arguments_with_realm = f"{callee_arguments_with_realm}, {extra_argument}"
        callee_arguments_with_vm = f"{callee_arguments_with_vm}, {extra_argument}"
    method_name = idl_implementation_cpp_name(operation)
    no_realm_call = f"implementation.{method_name}({arguments})"
    # NB: The settings object of the principal realm of the realm, which the steps take for what does not depend on
    #     the wrapper world of the call, such as the global object's associated Document or the origin.
    relevant_settings_object = f"*HTML::web_bindings_settings_object_of_realm(&{realm_argument})"
    relevant_settings_object_call = (
        f"implementation.{method_name}({relevant_settings_object}, {arguments})"
        if arguments
        else f"implementation.{method_name}({relevant_settings_object})"
    )
    realm_call = f"implementation.{method_name}({callee_arguments_with_realm})"
    vm_call = f"implementation.{method_name}({callee_arguments_with_vm})"
    if member_passes_realm_to_implementation(operation):
        no_realm_call, realm_call = realm_call, no_realm_call
    return f"""Web::Bindings::invoke_first_available({receiver},
        [&](auto& implementation) -> decltype({no_realm_call}) {{ return {no_realm_call}; }},
        [&](auto& implementation) -> decltype({relevant_settings_object_call}) {{ return {relevant_settings_object_call}; }},
        [&](auto& implementation) -> decltype({realm_call}) {{ return {realm_call}; }},
        [&](auto& implementation) -> decltype({vm_call}) {{ return {vm_call}; }})"""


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


def define_the_regular_operations(
    out: TextIO,
    includes: GeneratedIncludes,
    interface: Interface,
    unforgeable: bool = False,
) -> None:
    for name, operations in overload_resolution.operation_overload_sets(interface).items():
        if any("LegacyUnforgeable" in operation.extended_attributes for operation in operations) != unforgeable:
            continue
        operation = operations[0]
        if is_member_implemented_in_rust(operation):
            # NB: The Rust bindings define the native function of an operation that they implement.
            out.write(
                wrap_with_extended_attribute_exposure_checks(
                    includes,
                    operation.extended_attributes,
                    f"    {rust_member_definition_entry_point(interface, operation)}(&realm, &object);\n\n",
                    f"{interface.name}.{name}",
                )
            )
            continue
        raise without_rust_bindings(interface, name)

    implemented_operation_names = overload_resolution.operation_overload_sets(interface).keys()
    defined_unimplemented_operation_names = set()
    for operation in interface.regular_operations:
        if "FIXME" not in operation.extended_attributes:
            continue
        if ("LegacyUnforgeable" in operation.extended_attributes) != unforgeable:
            continue
        if operation.name in implemented_operation_names:
            continue
        if operation.name in defined_unimplemented_operation_names:
            continue
        defined_unimplemented_operation_names.add(operation.name)
        out.write(
            wrap_with_extended_attribute_exposure_checks(
                includes,
                operation.extended_attributes,
                f'    object.define_unimplemented_property("{operation.name}"_utf16_fly_string);\n',
            )
        )


def define_the_static_operations(out: TextIO, includes: GeneratedIncludes, interface: Interface) -> None:
    for name, operations in overload_resolution.operation_overload_sets(interface, static=True).items():
        operation = operations[0]
        if is_member_implemented_in_rust(operation):
            # NB: The Rust bindings define the native function of a static operation that they implement.
            out.write(
                wrap_with_extended_attribute_exposure_checks(
                    includes,
                    operation.extended_attributes,
                    f"    {rust_static_operation_definition_entry_point(interface, operation)}(&realm, &object);\n\n",
                    f"{interface.name}.{name}",
                )
            )
            continue
        raise without_rust_bindings(interface, name)

    implemented_operation_names = overload_resolution.operation_overload_sets(interface, static=True).keys()
    defined_unimplemented_operation_names = set()
    for operation in interface.static_operations:
        if "FIXME" not in operation.extended_attributes:
            continue
        if operation.name in implemented_operation_names:
            continue
        if operation.name in defined_unimplemented_operation_names:
            continue
        defined_unimplemented_operation_names.add(operation.name)
        out.write(
            wrap_with_extended_attribute_exposure_checks(
                includes,
                operation.extended_attributes,
                f'    object.define_unimplemented_property("{operation.name}"_utf16_fly_string);\n',
            )
        )


def define_unscopable_members(out: TextIO, includes: GeneratedIncludes, interface: Interface) -> None:
    unscopable_names = []
    for attribute in interface.regular_attributes:
        if "FIXME" not in attribute.extended_attributes and "Unscopable" in attribute.extended_attributes:
            unscopable_names.append(attribute.name)
    # NB: The Rust bindings define the operations marked [ImplementedIn=Rust], but the prototype object holds
    #     @@unscopables, so it names them as well.
    for name, operations in overload_resolution.operation_overload_sets(interface).items():
        if all("Unscopable" in operation.extended_attributes for operation in operations):
            unscopable_names.append(name)
    if not unscopable_names:
        return

    includes.add("LibJS/Runtime/Object.h")
    out.write(
        """    auto unscopable_object = JS::Object::create(realm, nullptr);
"""
    )
    for name in unscopable_names:
        out.write(
            f"""    MUST(unscopable_object->create_data_property("{name}"_utf16_fly_string, JS::Value(true)));
"""
        )
    out.write(
        """    object.define_direct_property(vm.well_known_symbol_unscopables(), unscopable_object, JS::Attribute::Configurable);

"""
    )


def define_the_stringifier(
    out: TextIO,
    includes: GeneratedIncludes,
    interface: Interface,
    unforgeable: bool = False,
) -> None:
    if interface.stringifier is None:
        return

    extended_attributes = interface.stringifier.extended_attributes
    if ("LegacyUnforgeable" in extended_attributes) != unforgeable:
        return

    if not is_stringifier_implemented_in_rust(interface):
        raise without_rust_bindings(interface, "toString")
    # NB: The Rust bindings define toString() for a stringifier that they implement.
    definition = f"    {rust_member_definition_entry_point(interface, interface.stringifier)}(&realm, &object);\n"
    out.write(
        wrap_with_extended_attribute_exposure_checks(
            includes,
            extended_attributes,
            definition,
            f"{interface.name}.toString",
        )
    )
    out.write(
        """

"""
    )
