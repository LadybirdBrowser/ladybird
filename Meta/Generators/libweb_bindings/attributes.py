# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

from __future__ import annotations

from typing import Optional

from Generators.libweb_bindings.context import GenerationContext
from Generators.libweb_bindings.cpp_types import cpp_type_for_idl_type_details
from Generators.libweb_bindings.cpp_types import fully_qualified_name_for_interface
from Generators.libweb_bindings.cpp_types import idl_implementation_cpp_name
from Utils.webidl_parser import Attribute
from Utils.webidl_parser import Interface


def leading_arguments(settings_object: Optional[str], *arguments: str) -> str:
    """The arguments of a call of the implementation of a member, which take the settings object first if the
    implementation takes one, see realms.cpp_steps_settings_object_realm(), and then their other arguments."""
    return ", ".join(([settings_object] if settings_object else []) + [argument for argument in arguments if argument])


def implementation_attribute_getter_call(attribute: Attribute, settings_object: Optional[str]) -> str:
    method_name = idl_implementation_cpp_name(attribute)
    return f"idl_object->{method_name}({leading_arguments(settings_object)})"


def implementation_attribute_setter_call(
    context: GenerationContext, interface: Interface, attribute: Attribute, settings_object: Optional[str]
) -> str:
    method_name = f"set_{idl_implementation_cpp_name(attribute)}"
    value_call = f"implementation.{method_name}({leading_arguments(settings_object, 'idl_value')})"
    legacy_pointer_fallback = ""
    if cpp_type_for_idl_type_details(attribute.type, context).gc_ref_target_type:
        pointer_call = f"implementation.{method_name}({leading_arguments(settings_object, 'idl_value.ptr()')})"
        legacy_pointer_fallback = f""",
            [&](auto& implementation) -> decltype({pointer_call}) {{ return {pointer_call}; }}"""
    return f"""[&]<typename Implementation = {fully_qualified_name_for_interface(interface)}> {{
        auto& implementation = static_cast<Implementation&>(*idl_object);
        return Web::Bindings::invoke_first_available(implementation,
            [&](auto& implementation) -> decltype({value_call}) {{ return {value_call}; }}{legacy_pointer_fallback});
    }}()"""


def bindings_attribute_getter_call(attribute: Attribute, settings_object: Optional[str]) -> str:
    method_name = idl_implementation_cpp_name(attribute)
    return f"Web::Bindings::{method_name}({leading_arguments(settings_object, '*idl_object')})"


def bindings_attribute_setter_call(
    context: GenerationContext, attribute: Attribute, settings_object: Optional[str]
) -> str:
    method_name = f"set_{idl_implementation_cpp_name(attribute)}"
    value_call = f"Web::Bindings::{method_name}({leading_arguments(settings_object, 'implementation', 'idl_value')})"
    legacy_pointer_fallback = ""
    if cpp_type_for_idl_type_details(attribute.type, context).gc_ref_target_type:
        pointer_call = (
            f"Web::Bindings::{method_name}({leading_arguments(settings_object, 'implementation', 'idl_value.ptr()')})"
        )
        legacy_pointer_fallback = f""",
            [&](auto& implementation) -> decltype({pointer_call}) {{ return {pointer_call}; }}"""
    return f"""Web::Bindings::invoke_first_available(*idl_object,
            [&](auto& implementation) -> decltype({value_call}) {{ return {value_call}; }}{legacy_pointer_fallback})"""
