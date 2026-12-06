# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

from typing import Optional

from Generators.libweb_bindings.context import GenerationContext
from Utils.utils import title_case_to_snake_case
from Utils.webidl_parser import Interface


def interface_can_have_instances(interface: Interface) -> bool:
    return (
        bool(interface.parent_name)
        or bool(interface.constructors)
        or "LegacyNoInterfaceObject" in interface.extended_attributes
        or bool(interface.regular_attributes)
        or bool(interface.static_attributes)
        or bool(interface.regular_operations)
        or bool(interface.static_operations)
        or interface.stringifier is not None
        or interface.iterable is not None
        or interface.async_iterable is not None
        or interface.maplike is not None
        or interface.setlike is not None
        or interface.indexed_property_getter is not None
        or interface.named_property_getter is not None
        or interface.named_property_setter is not None
        or interface.named_property_deleter is not None
        or interface.indexed_property_setter is not None
        or not bool(interface.constants)
    )


def interface_needs_wrapper(interface: Interface) -> bool:
    return (
        not interface.is_namespace and not interface.is_callback_interface and interface_can_have_instances(interface)
    )


# The stem of the names of everything generated for an interface's wrappers, such as node_list_wrapper.
def wrapper_name(interface: Interface) -> str:
    return title_case_to_snake_case(f"{interface.implemented_name}Wrapper")


def wrapper_host_class_name(interface: Interface) -> str:
    return f"{wrapper_name(interface)}_host_class"


def wrapper_legacy_platform_object_info_name(interface: Interface) -> str:
    return f"{wrapper_name(interface)}_legacy_platform_object_info"


def create_wrapper_function_name(interface: Interface) -> str:
    return f"create_{wrapper_name(interface)}"


def parent_interface(context: GenerationContext, interface: Interface) -> Optional[Interface]:
    if not interface.parent_name:
        return None

    parent = context.interfaces.get(interface.parent_name)
    if parent is None:
        raise RuntimeError(f"Interface '{interface.name}' inherits from unknown interface '{interface.parent_name}'")
    return parent


def interface_and_inherited_interfaces(context: GenerationContext, interface: Interface) -> list[Interface]:
    interfaces = []
    current: Optional[Interface] = interface
    while current is not None:
        interfaces.append(current)
        current = parent_interface(context, current)
    return interfaces


def has_legacy_override_built_ins_interface_extended_attribute(interface: Interface) -> bool:
    return "LegacyOverrideBuiltIns" in interface.extended_attributes


# The fields of LegacyPlatformObjectInfo (LibWeb/Bindings/PlatformObject.h), in declaration order.
LEGACY_PLATFORM_OBJECT_INFO_FIELDS = (
    "supports_indexed_properties",
    "supports_named_properties",
    "has_indexed_property_setter",
    "has_named_property_setter",
    "has_named_property_deleter",
    "has_legacy_unenumerable_named_properties_interface_extended_attribute",
    "has_legacy_override_built_ins_interface_extended_attribute",
    "has_global_interface_extended_attribute",
    "indexed_property_setter_has_identifier",
    "named_property_setter_has_identifier",
    "named_property_deleter_has_identifier",
)


def legacy_platform_object_info_fields_declared_by(interface: Interface) -> set[str]:
    fields = set()
    if interface.indexed_property_getter is not None:
        fields.add("supports_indexed_properties")
    if interface.named_property_getter is not None:
        fields.add("supports_named_properties")
    if interface.indexed_property_setter is not None:
        fields.add("has_indexed_property_setter")
        if interface.indexed_property_setter.name:
            fields.add("indexed_property_setter_has_identifier")
    if interface.named_property_setter is not None:
        fields.add("has_named_property_setter")
        if interface.named_property_setter.name:
            fields.add("named_property_setter_has_identifier")
    if interface.named_property_deleter is not None:
        fields.add("has_named_property_deleter")
        if interface.named_property_deleter.name:
            fields.add("named_property_deleter_has_identifier")
    if "LegacyUnenumerableNamedProperties" in interface.extended_attributes:
        fields.add("has_legacy_unenumerable_named_properties_interface_extended_attribute")
    if has_legacy_override_built_ins_interface_extended_attribute(interface):
        fields.add("has_legacy_override_built_ins_interface_extended_attribute")
    if "Global" in interface.extended_attributes:
        fields.add("has_global_interface_extended_attribute")
    return fields


# The LegacyPlatformObjectInfo fields that are true for a wrapper, or None if the wrapper is not a legacy platform
# object. A wrapper is one as soon as its interface or an inherited interface declares any of the fields.
def legacy_platform_object_info_fields(context: GenerationContext, interface: Interface) -> Optional[list[str]]:
    fields: Optional[set[str]] = None
    for interface_in_chain in interface_and_inherited_interfaces(context, interface):
        declared_fields = legacy_platform_object_info_fields_declared_by(interface_in_chain)
        if declared_fields:
            fields = (fields or set()) | declared_fields
    if fields is None:
        return None
    return [field for field in LEGACY_PLATFORM_OBJECT_INFO_FIELDS if field in fields]


# The LegacyPlatformObjectInfo fields of wrappers whose hooks only answer for array indices.
INDEXED_PROPERTY_FIELDS = {
    "supports_indexed_properties",
    "has_indexed_property_setter",
    "indexed_property_setter_has_identifier",
}


def wrapper_host_class_flags(context: GenerationContext, interface: Interface) -> list[str]:
    interfaces = interface_and_inherited_interfaces(context, interface)
    is_location = any(interface_in_chain.name == "Location" for interface_in_chain in interfaces)
    is_global = any("Global" in interface_in_chain.extended_attributes for interface_in_chain in interfaces)
    legacy_platform_object_fields = legacy_platform_object_info_fields(context, interface)

    flags = ["platform_object_host_class_flags"]
    if is_location:
        flags.append("JS_HOST_CLASS_MAY_INTERFERE_WITH_INDEXED_PROPERTY_ACCESS")
        flags.append("JS_HOST_CLASS_NOT_CACHEABLE_ACROSS_REALMS")
    if any(interface_in_chain.name == "HTMLAllCollection" for interface_in_chain in interfaces):
        flags.append("JS_HOST_CLASS_IS_HTMLDDA")
    if is_global:
        flags.append("JS_HOST_CLASS_IS_GLOBAL_OBJECT")
    if is_global:
        flags.append("JS_HOST_CLASS_IMMUTABLE_PROTOTYPE")
    if legacy_platform_object_fields is not None and set(legacy_platform_object_fields) <= INDEXED_PROPERTY_FIELDS:
        flags.append("JS_HOST_CLASS_NOT_CACHEABLE_FOR_INDEXED_PROPERTY_ABSENCE")
    elif legacy_platform_object_fields is not None or is_location:
        flags.append("JS_HOST_CLASS_NOT_CACHEABLE_FOR_PROPERTY_ABSENCE")
    return flags


def wrapper_keeps_shape(context: GenerationContext, interface: Interface) -> bool:
    """Whether the new wrappers of the interface in a realm share the shape that the realm keeps for them."""
    # NB: Each wrapper of a class that is not cacheable across realms gets a shape of its own, and a [Global] wrapper
    #     is created once per realm.
    is_global = "Global" in interface.extended_attributes
    flags = wrapper_host_class_flags(context, interface)
    return not is_global and "JS_HOST_CLASS_NOT_CACHEABLE_ACROSS_REALMS" not in flags


def has_unforgeable_members(interface: Interface) -> bool:
    """Whether the define_unforgeable_attributes() of the prototype class of the interface defines anything."""
    if any("LegacyUnforgeable" in attribute.extended_attributes for attribute in interface.regular_attributes):
        return True
    if any("LegacyUnforgeable" in operation.extended_attributes for operation in interface.regular_operations):
        return True
    return interface.stringifier is not None and "LegacyUnforgeable" in interface.stringifier.extended_attributes


def interfaces_defining_unforgeable_members_on_wrapper(
    context: GenerationContext, interface: Interface
) -> list[Interface]:
    """The interfaces, from the first ancestor down to the interface, whose prototype classes define unforgeable members
    on each new wrapper of the interface."""
    # NB: The unforgeable attributes of a [Global] interface live on the global object, which its global mixin defines.
    # OPTIMIZATION: Most interfaces have no unforgeable members, so a new wrapper does not call the empty functions of
    #               their prototype classes.
    return [
        interface_in_chain
        for interface_in_chain in reversed(interface_and_inherited_interfaces(context, interface))
        if "Global" not in interface_in_chain.extended_attributes and has_unforgeable_members(interface_in_chain)
    ]


def wrapper_is_only_created_with_kept_shape(context: GenerationContext, interface: Interface) -> bool:
    """Whether the function that creates a new wrapper of the interface does nothing beyond creating it with the shape
    that its realm keeps for the wrappers of the interface, once the realm keeps one: so that the Rust bindings may
    create the wrapper themselves then."""
    return (
        wrapper_keeps_shape(context, interface)
        and not interfaces_defining_unforgeable_members_on_wrapper(context, interface)
        and interface.name != "Location"
    )


# Location's internal methods are hooks that the Rust bindings define, in
# Libraries/LibWeb/Bindings/Rust/src/html/location_internal_methods.rs.
LOCATION_WRAPPER_HOOKS = "web_html_location_wrapper_hooks"


def wrapper_host_class_hooks(context: GenerationContext, interface: Interface) -> str:
    if interface.name == "Location":
        return LOCATION_WRAPPER_HOOKS
    interfaces = interface_and_inherited_interfaces(context, interface)
    if any(interface_in_chain.name == "DOMException" for interface_in_chain in interfaces):
        return "web_bindings_dom_exception_wrapper_hooks"
    legacy_platform_object_info_fields_of_wrapper = legacy_platform_object_info_fields(context, interface)
    if legacy_platform_object_info_fields_of_wrapper is None:
        return "web_bindings_platform_object_hooks"
    if "has_global_interface_extended_attribute" in legacy_platform_object_info_fields_of_wrapper:
        return "web_bindings_global_platform_object_hooks"
    if "supports_indexed_properties" in legacy_platform_object_info_fields_of_wrapper:
        return "web_bindings_indexed_legacy_platform_object_hooks"
    return "web_bindings_legacy_platform_object_hooks"
