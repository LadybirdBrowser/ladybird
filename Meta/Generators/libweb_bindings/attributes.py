# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

from __future__ import annotations

from Generators.libweb_bindings.context import GenerationContext
from Generators.libweb_bindings.cpp_types import cpp_type_for_idl_type_details
from Generators.libweb_bindings.cpp_types import fully_qualified_name_for_interface
from Generators.libweb_bindings.cpp_types import idl_implementation_cpp_name
from Generators.libweb_bindings.security_checks import on_the_window
from Generators.libweb_bindings.security_checks import window_member_is_cross_origin_accessible
from Utils.webidl_parser import Attribute
from Utils.webidl_parser import Interface


def implementation_attribute_getter_call(
    interface: Interface, attribute: Attribute, realm_argument: str = "realm"
) -> str:
    method_name = idl_implementation_cpp_name(attribute)
    if window_member_is_cross_origin_accessible(interface, attribute.name, "getter"):
        return on_the_window(f"""Web::Bindings::invoke_first_available(window,
            [&](auto& implementation) -> decltype(implementation.{method_name}()) {{ return implementation.{method_name}(); }},
            [&](auto& implementation) -> decltype(implementation.{method_name}({realm_argument}.global_object())) {{ return implementation.{method_name}({realm_argument}.global_object()); }},
            [&](auto& implementation) -> decltype(implementation.{method_name}({realm_argument})) {{ return implementation.{method_name}({realm_argument}); }})""")
    return f"""[&]<typename Implementation = {fully_qualified_name_for_interface(interface)}> {{
        auto& implementation = static_cast<Implementation&>(*idl_object);
        return Web::Bindings::invoke_first_available(implementation,
            [&](auto& implementation) -> decltype(implementation.{method_name}()) {{ return implementation.{method_name}(); }},
            [&](auto& implementation) -> decltype(implementation.{method_name}({realm_argument}.global_object())) {{ return implementation.{method_name}({realm_argument}.global_object()); }},
            [&](auto& implementation) -> decltype(implementation.{method_name}({realm_argument})) {{ return implementation.{method_name}({realm_argument}); }});
    }}()"""


def implementation_attribute_setter_call(
    context: GenerationContext, interface: Interface, attribute: Attribute, realm_argument: str = "realm"
) -> str:
    method_name = f"set_{idl_implementation_cpp_name(attribute)}"
    legacy_pointer_fallbacks = ""
    if cpp_type_for_idl_type_details(attribute.type, context).gc_ref_target_type:
        legacy_pointer_fallbacks = f""",
            [&](auto& implementation) -> decltype(implementation.{method_name}(idl_value.ptr())) {{ return implementation.{method_name}(idl_value.ptr()); }},
            [&](auto& implementation) -> decltype(implementation.{method_name}({realm_argument}, idl_value.ptr())) {{ return implementation.{method_name}({realm_argument}, idl_value.ptr()); }}"""
    return f"""[&]<typename Implementation = {fully_qualified_name_for_interface(interface)}> {{
        auto& implementation = static_cast<Implementation&>(*idl_object);
        return Web::Bindings::invoke_first_available(implementation,
            [&](auto& implementation) -> decltype(implementation.{method_name}(idl_value)) {{ return implementation.{method_name}(idl_value); }},
            [&](auto& implementation) -> decltype(implementation.{method_name}({realm_argument}, idl_value)) {{ return implementation.{method_name}({realm_argument}, idl_value); }}{legacy_pointer_fallbacks});
    }}()"""


def bindings_attribute_getter_call(attribute: Attribute, realm_argument: str) -> str:
    method_name = idl_implementation_cpp_name(attribute)
    return f"""Web::Bindings::invoke_first_available(*idl_object,
            [&](auto& implementation) -> decltype(Web::Bindings::{method_name}(implementation)) {{ return Web::Bindings::{method_name}(implementation); }},
            [&](auto& implementation) -> decltype(Web::Bindings::{method_name}({realm_argument}, implementation)) {{ return Web::Bindings::{method_name}({realm_argument}, implementation); }})"""


def bindings_attribute_setter_call(context: GenerationContext, attribute: Attribute, realm_argument: str) -> str:
    method_name = f"set_{idl_implementation_cpp_name(attribute)}"
    legacy_pointer_fallbacks = ""
    if cpp_type_for_idl_type_details(attribute.type, context).gc_ref_target_type:
        legacy_pointer_fallbacks = f""",
            [&](auto& implementation) -> decltype(Web::Bindings::{method_name}(implementation, idl_value.ptr())) {{ return Web::Bindings::{method_name}(implementation, idl_value.ptr()); }},
            [&](auto& implementation) -> decltype(Web::Bindings::{method_name}({realm_argument}, implementation, idl_value.ptr())) {{ return Web::Bindings::{method_name}({realm_argument}, implementation, idl_value.ptr()); }}"""
    return f"""Web::Bindings::invoke_first_available(*idl_object,
            [&](auto& implementation) -> decltype(Web::Bindings::{method_name}(implementation, idl_value)) {{ return Web::Bindings::{method_name}(implementation, idl_value); }},
            [&](auto& implementation) -> decltype(Web::Bindings::{method_name}({realm_argument}, implementation, idl_value)) {{ return Web::Bindings::{method_name}({realm_argument}, implementation, idl_value); }}{legacy_pointer_fallbacks})"""
