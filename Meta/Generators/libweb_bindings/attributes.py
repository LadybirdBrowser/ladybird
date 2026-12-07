# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

from __future__ import annotations

from io import StringIO
from typing import TextIO

from Generators.libweb_bindings.context import GenerationContext
from Generators.libweb_bindings.cpp_types import cpp_type_for_idl_type_details
from Generators.libweb_bindings.cpp_types import fully_qualified_name_for_interface
from Generators.libweb_bindings.cpp_types import idl_identifier_cpp_name
from Generators.libweb_bindings.cpp_types import idl_implementation_cpp_name
from Generators.libweb_bindings.cpp_types import static_utf16_fly_string
from Generators.libweb_bindings.extended_attributes import wrap_with_extended_attribute_exposure_checks
from Generators.libweb_bindings.includes import GeneratedIncludes
from Generators.libweb_bindings.rust_event_handlers import define_event_handler_attribute_call
from Generators.libweb_bindings.rust_event_handlers import is_event_handler_in_rust
from Generators.libweb_bindings.rust_reflection import DEFINE_REFLECTED_ATTRIBUTE_ENTRY_POINT
from Generators.libweb_bindings.rust_reflection import is_reflected_in_rust
from Generators.libweb_bindings.rust_reflection import reflected_attribute_number
from Generators.libweb_bindings.rust_types import cpp_defines_rust_attribute
from Generators.libweb_bindings.rust_types import is_member_implemented_in_rust
from Generators.libweb_bindings.rust_types import rust_attribute_function
from Generators.libweb_bindings.rust_types import rust_member_definition_entry_point
from Generators.libweb_bindings.rust_types import without_rust_bindings
from Generators.libweb_bindings.security_checks import on_the_window
from Generators.libweb_bindings.security_checks import window_member_is_cross_origin_accessible
from Utils.webidl_parser import Attribute
from Utils.webidl_parser import Interface

# NB: The Rust bindings create the accessor functions of the [LegacyUnforgeable] attributes of a realm, which every
#     wrapper in the realm shares, see Libraries/LibWeb/Bindings/Rust/src/bindings/intrinsics.rs.
ENSURE_UNFORGEABLE_FUNCTION_DECLARATION = """extern "C" JSObject* web_bindings_ensure_unforgeable_function(void* realm, FlatPtr interface_name, FlatPtr attribute_name, JS::NativeFunctionPointer behaviour, UnforgeableFunctionType);

"""


def ensure_unforgeable_function_call(cpp_name: str, behaviour: str, function_type: str) -> str:
    return (
        f"static_cast<JS::NativeFunction&>(*JS::HostABI::object_from_abi(web_bindings_ensure_unforgeable_function("
        f"&realm, interface_name.raw_identity(), {cpp_name}_id.raw_identity(), {behaviour}, "
        f"UnforgeableFunctionType::{function_type})))"
    )


def attribute_has_setter(attribute: Attribute) -> bool:
    return (
        not attribute.readonly
        or "LegacyLenientSetter" in attribute.extended_attributes
        or "PutForwards" in attribute.extended_attributes
        or "Replaceable" in attribute.extended_attributes
    )


def attribute_callback_cpp_name(attribute: Attribute) -> str:
    return attribute.extended_attributes.get("AttributeCallbackName", idl_identifier_cpp_name(attribute))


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


def define_the_regular_attributes(
    out: TextIO,
    includes: GeneratedIncludes,
    context: GenerationContext,
    interface: Interface,
) -> None:
    # 1. Let attributes be the list of regular attributes that are members of definition.
    attributes = interface.regular_attributes

    # 2. Remove from attributes all the attributes that are unforgeable.
    attributes = [attribute for attribute in attributes if "LegacyUnforgeable" not in attribute.extended_attributes]

    # 3. Define the attributes attributes of definition on target given realm.
    define_the_attributes(out, includes, context, attributes, interface)


def define_the_unforgeable_attributes(
    out: TextIO,
    includes: GeneratedIncludes,
    context: GenerationContext,
    interface: Interface,
) -> None:
    attributes = [
        attribute for attribute in interface.regular_attributes if "LegacyUnforgeable" in attribute.extended_attributes
    ]
    if attributes:
        out.write(f"    [[maybe_unused]] {static_utf16_fly_string('interface_name', interface.namespaced_name)}\n")
    define_the_attributes(out, includes, context, attributes, interface)


def define_the_attributes(
    out: TextIO,
    includes: GeneratedIncludes,
    context: GenerationContext,
    attributes: list[Attribute],
    interface: Interface,
) -> None:
    if not attributes:
        return

    out.write("\n")

    # 1. For each attribute attr of attributes:
    for attribute in attributes:
        if is_member_implemented_in_rust(attribute) and not cpp_defines_rust_attribute(attribute):
            # NB: The Rust bindings define the accessor properties of an attribute that they implement.
            out.write(
                wrap_with_extended_attribute_exposure_checks(
                    includes,
                    attribute.extended_attributes,
                    f"    {rust_member_definition_entry_point(interface, attribute)}(&realm, &object);\n",
                    f"{interface.name}.{attribute.name}",
                )
            )
            continue
        if is_reflected_in_rust(interface, attribute, context):
            # NB: The Rust bindings reflect the content attribute, and define the attribute by its number.
            number = reflected_attribute_number(interface, attribute, context)
            out.write(f"    {DEFINE_REFLECTED_ATTRIBUTE_ENTRY_POINT}(&realm, &object, {number});\n")
            continue
        if is_event_handler_in_rust(interface, attribute, context):
            # NB: The Rust bindings implement the event handler IDL attribute, and define it by its number.
            out.write(
                wrap_with_extended_attribute_exposure_checks(
                    includes,
                    attribute.extended_attributes,
                    f"    {define_event_handler_attribute_call(interface, attribute, context)}\n",
                    f"{interface.name}.{attribute.name}",
                )
            )
            continue
        if "FIXME" in attribute.extended_attributes:
            definition = f'    object.define_unimplemented_property("{attribute.name}"_utf16_fly_string);\n'
            out.write(
                wrap_with_extended_attribute_exposure_checks(
                    includes,
                    attribute.extended_attributes,
                    definition,
                )
            )
            continue

        if not is_member_implemented_in_rust(attribute):
            raise without_rust_bindings(interface, attribute.name)
        # NB: The Rust bindings hold the functions of the attribute, see cpp_defines_rust_attribute().
        getter_name = rust_attribute_function(interface, attribute, "getter")
        setter_name = rust_attribute_function(interface, attribute, "setter")
        cpp_name = attribute_callback_cpp_name(attribute)
        native_getter_name = f"native_{getter_name}"
        native_setter_name = f"native_{setter_name}"
        definition = StringIO()
        # 1. If attr is not exposed in realm, then continue.
        # NB: This is done at the end of this function.

        # 6. Let id be attr’s identifier.
        definition.write(f"    {static_utf16_fly_string(f'{cpp_name}_id', attribute.name)}\n")

        # 2. Let getter be the result of creating an attribute getter given attr, definition, and realm.
        if "LegacyUnforgeable" in attribute.extended_attributes:
            includes.add("LibWeb/Bindings/Intrinsics.h")
            definition.write(
                f"    GC::Ref<JS::NativeFunction> {native_getter_name} = {ensure_unforgeable_function_call(cpp_name, getter_name, 'Getter')};\n"
            )
        elif "DirectGetter" in attribute.extended_attributes:
            direct_getter_field = attribute.extended_attributes.get("DirectGetter") or idl_identifier_cpp_name(
                attribute
            )
            includes.add("LibGC/Weak.h")
            includes.add("LibJS/Runtime/HostObject.h")
            includes.add("LibJS/Runtime/NativeFunction.h")
            includes.add("LibWeb/Bindings/Wrappable.h")
            implementation_type = fully_qualified_name_for_interface(interface)
            definition.write(
                f"""    auto {native_getter_name} = JS::DirectGetterFunction::create(realm, {getter_name}, 0, {cpp_name}_id, {{
        .wrapper_implementation_offset = JS::HostObject::wrappable_offset(),
        .implementation_value_offset = {implementation_type}::{direct_getter_field}_offset(),
        .main_world_wrapper_offset = Wrappable::main_world_wrapper_offset(),
        .weak_impl_value_offset = GC::WeakImpl::value_offset(),
    }}, "get"sv);
"""
            )
        else:
            definition.write(
                f'    auto {native_getter_name} = JS::NativeFunction::create(realm, {getter_name}, 0, {cpp_name}_id, &realm, "get"sv);\n'
            )

        # 3. Let setter be the result of creating an attribute setter given attr, definition, and realm.
        if not attribute_has_setter(attribute):
            # NB: the algorithm to create an attribute setter returns undefined if attr is read only.
            definition.write(f"    GC::Ptr<JS::NativeFunction> {native_setter_name};\n")
        else:
            if "LegacyUnforgeable" in attribute.extended_attributes:
                includes.add("LibWeb/Bindings/Intrinsics.h")
                definition.write(
                    f"    GC::Ptr<JS::NativeFunction> {native_setter_name} = &{ensure_unforgeable_function_call(cpp_name, setter_name, 'Setter')};\n"
                )
            else:
                definition.write(
                    f'    auto {native_setter_name} = JS::NativeFunction::create(realm, {setter_name}, 1, {cpp_name}_id, &realm, "set"sv);\n'
                )
        if "CachedAccessor" in attribute.extended_attributes and not attribute.readonly:
            raise RuntimeError(f"[CachedAccessor] attribute '{attribute.name}' must be readonly")
        define_accessor = f"object.define_direct_accessor({cpp_name}_id, {native_getter_name}, {native_setter_name}, {cpp_name}_attributes);"
        if "CachedAttribute" in attribute.extended_attributes and "LegacyUnforgeable" in attribute.extended_attributes:
            # Cache the result only on the main-world wrapper, whose cached
            # attributes can be invalidated directly when native state changes.
            # Non-main-world wrappers do not currently participate in that
            # invalidation path.
            includes.add("LibWeb/Bindings/WrapperWorld.h")
            define_accessor = f"""if (host_defined_wrapper_world(realm).is_main_world())
        object.define_direct_cached_accessor({cpp_name}_id, {native_getter_name}, {native_setter_name}, {cpp_name}_attributes);
    else
        object.define_direct_accessor({cpp_name}_id, {native_getter_name}, {native_setter_name}, {cpp_name}_attributes);"""
        # [CachedAccessor] promises that the result is immutable for each receiver's lifetime.
        if "CachedAccessor" in attribute.extended_attributes:
            define_accessor = f"object.define_direct_cached_accessor({cpp_name}_id, {native_getter_name}, {native_setter_name}, {cpp_name}_attributes, JS::CachedAccessorValueLocation::Receiver);"
        definition.write(
            f"""
    // 4. Let configurable be false if attr is unforgeable and true otherwise.
    auto {cpp_name}_attributes = default_attributes;

    // 5. Let desc be the PropertyDescriptor{{[[Get]]: getter, [[Set]]: setter, [[Enumerable]]: true, [[Configurable]]: configurable}}.

    // 7. Perform ! DefinePropertyOrThrow(target, id, desc).
    {define_accessor}

    // 8. FIXME: If attr’s type is an observable array type with type argument T, then set target’s backing observable array exotic object for attr to the result of creating an observable array exotic object in realm, given T, attr’s set an indexed value algorithm, and attr’s delete an indexed value algorithm.
"""
        )
        out.write(
            wrap_with_extended_attribute_exposure_checks(
                includes,
                attribute.extended_attributes,
                definition.getvalue(),
                f"{interface.name}.{attribute.name}",
            )
        )


def define_the_static_attributes(out: TextIO, includes: GeneratedIncludes, interface: Interface) -> None:
    for attribute in interface.static_attributes:
        if "FIXME" in attribute.extended_attributes:
            definition = f'    object.define_unimplemented_property("{attribute.name}"_utf16_fly_string);\n'
            out.write(wrap_with_extended_attribute_exposure_checks(includes, attribute.extended_attributes, definition))
            continue
        raise without_rust_bindings(interface, attribute.name)
