# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

# The bindings of the interfaces that their IDL marks [ImplementedIn=Rust]. Their attributes, operations, constructor
# and interface objects are Rust code in libweb_bindings_rust, which this module writes to Bindings/RustBindings.rs,
# and the implementation of each interface is a Rust type in that crate, whose methods the bindings call: one per
# constructor, attribute and operation, with the signatures the generated bindings document. The bindings reach the
# runtime through the embedding API of the libjs_rust crate. LibWeb's C++
# bindings still create the interface object and the interface prototype object of every interface and expose them on
# the globals; for an interface implemented in Rust they call into the Rust bindings to initialize them and to
# construct objects, and they define the class of its wrappers.
#
# A wrapper is a platform object whose host data holds a GC cell of the implementation. Its wrappable slot stays
# empty, so the C++ bindings see a platform object without a C++ implementation object.
#
# A regular attribute or operation of an interface implemented in C++ can be [ImplementedIn=Rust] as well. Its
# bindings are Rust code that calls a function of the Rust module of the interface's IDL file, which receives the
# wrapper of the object it runs on, and the C++ bindings call into the Rust bindings to define it on the interface
# prototype object.

import textwrap

from contextlib import ExitStack
from contextlib import nullcontext
from io import StringIO
from typing import Callable
from typing import Dict
from typing import List
from typing import Optional
from typing import TextIO
from typing import Tuple
from typing import Union

from Generators.libweb_bindings.context import GenerationContext
from Generators.libweb_bindings.cpp_types import is_string_type
from Generators.libweb_bindings.json_conversions import write_rust_dictionary_json_conversions
from Generators.libweb_bindings.operations import idl_type_is_json_type
from Generators.libweb_bindings.operations import operation_is_default_to_json
from Generators.libweb_bindings.overload_resolution import parameter_list_length
from Generators.libweb_bindings.property_keys import rust_property_key
from Generators.libweb_bindings.rust_cpp_steps import SlotValue
from Generators.libweb_bindings.rust_cpp_steps import cpp_steps_members
from Generators.libweb_bindings.rust_cpp_steps import key_of_member
from Generators.libweb_bindings.rust_cpp_steps import rust_cpp_steps_call
from Generators.libweb_bindings.rust_cpp_steps import rust_cpp_steps_result
from Generators.libweb_bindings.rust_cpp_steps import rust_parameter_values
from Generators.libweb_bindings.rust_cpp_steps import write_rust_cpp_steps_export_declaration
from Generators.libweb_bindings.rust_event_handlers import write_rust_event_handler_attributes
from Generators.libweb_bindings.rust_members import RustAttribute
from Generators.libweb_bindings.rust_members import RustConstructor
from Generators.libweb_bindings.rust_members import RustIndexedPropertyGetter
from Generators.libweb_bindings.rust_members import RustIndexedPropertySetter
from Generators.libweb_bindings.rust_members import RustMembers
from Generators.libweb_bindings.rust_members import RustNamedProperties
from Generators.libweb_bindings.rust_members import RustOperation
from Generators.libweb_bindings.rust_members import RustOperationSet
from Generators.libweb_bindings.rust_members import RustPairIterator
from Generators.libweb_bindings.rust_members import RustReflectedAttribute
from Generators.libweb_bindings.rust_members import RustStringifier
from Generators.libweb_bindings.rust_members import experimental_member_name
from Generators.libweb_bindings.rust_members import rust_members
from Generators.libweb_bindings.rust_names import rust_identifier
from Generators.libweb_bindings.rust_names import rust_local_name
from Generators.libweb_bindings.rust_overloads import write_constructor_overload_resolution
from Generators.libweb_bindings.rust_overloads import write_operation_overload_resolution
from Generators.libweb_bindings.rust_reflection import check_implemented_in_cpp
from Generators.libweb_bindings.rust_reflection import is_reflected_in_rust
from Generators.libweb_bindings.rust_reflection import reflected_attribute_number
from Generators.libweb_bindings.rust_reflection import write_rust_reflected_attributes
from Generators.libweb_bindings.rust_structured_serialize import write_rust_serializable_dispatch
from Generators.libweb_bindings.rust_to_idl_value import rust_default_value
from Generators.libweb_bindings.rust_to_idl_value import rust_to_idl_value
from Generators.libweb_bindings.rust_to_idl_value import write_any_interface_from_js
from Generators.libweb_bindings.rust_to_idl_value import write_dictionary_from_js
from Generators.libweb_bindings.rust_to_idl_value import write_enumeration_from_js
from Generators.libweb_bindings.rust_to_idl_value import write_union_from_js
from Generators.libweb_bindings.rust_to_js_value import rust_to_js_value
from Generators.libweb_bindings.rust_to_js_value import write_dictionary_to_js
from Generators.libweb_bindings.rust_to_js_value import write_enumeration_to_js
from Generators.libweb_bindings.rust_to_js_value import write_union_to_js
from Generators.libweb_bindings.rust_types import CPP_PARENT_INTERFACES
from Generators.libweb_bindings.rust_types import GENERATED_DEFINITIONS_MODULE
from Generators.libweb_bindings.rust_types import UnsupportedByRustBindings
from Generators.libweb_bindings.rust_types import brands_script_values
from Generators.libweb_bindings.rust_types import check_branded_types_are_supported
from Generators.libweb_bindings.rust_types import cpp_ancestor
from Generators.libweb_bindings.rust_types import cpp_constructors
from Generators.libweb_bindings.rust_types import cpp_defines_rust_attribute
from Generators.libweb_bindings.rust_types import cpp_getter_attributes
from Generators.libweb_bindings.rust_types import cpp_getter_export
from Generators.libweb_bindings.rust_types import cpp_interface_name_constant
from Generators.libweb_bindings.rust_types import cpp_steps_types
from Generators.libweb_bindings.rust_types import dictionary_holds_sequence_of_cells
from Generators.libweb_bindings.rust_types import dictionary_stores_script_values
from Generators.libweb_bindings.rust_types import dom_node_handles
from Generators.libweb_bindings.rust_types import dom_node_interface
from Generators.libweb_bindings.rust_types import global_scope_event_target_flag
from Generators.libweb_bindings.rust_types import has_cpp_steps
from Generators.libweb_bindings.rust_types import has_rust_bindings_module
from Generators.libweb_bindings.rust_types import holds_cells
from Generators.libweb_bindings.rust_types import holds_dom_node_handles
from Generators.libweb_bindings.rust_types import inheriting_interfaces
from Generators.libweb_bindings.rust_types import is_branded_type
from Generators.libweb_bindings.rust_types import is_constructor_implemented_in_rust
from Generators.libweb_bindings.rust_types import is_cpp_getter
from Generators.libweb_bindings.rust_types import is_dom_node_handle_union
from Generators.libweb_bindings.rust_types import is_event_interface
from Generators.libweb_bindings.rust_types import is_implemented_in_rust
from Generators.libweb_bindings.rust_types import is_member_implemented_in_rust
from Generators.libweb_bindings.rust_types import is_promise_type
from Generators.libweb_bindings.rust_types import is_sequence_of_cells
from Generators.libweb_bindings.rust_types import is_stored_collection_type
from Generators.libweb_bindings.rust_types import legacy_factory_function
from Generators.libweb_bindings.rust_types import node_class_name
from Generators.libweb_bindings.rust_types import rust_attribute_function
from Generators.libweb_bindings.rust_types import rust_cpp_constructor_entry_point
from Generators.libweb_bindings.rust_types import rust_dictionary_type
from Generators.libweb_bindings.rust_types import rust_enumeration_variant
from Generators.libweb_bindings.rust_types import rust_implemented_members
from Generators.libweb_bindings.rust_types import rust_interface_path
from Generators.libweb_bindings.rust_types import rust_legacy_factory_function_entry_point
from Generators.libweb_bindings.rust_types import rust_member_definition_entry_point
from Generators.libweb_bindings.rust_types import rust_module_path
from Generators.libweb_bindings.rust_types import rust_parameter_type
from Generators.libweb_bindings.rust_types import rust_static_operation_definition_entry_point
from Generators.libweb_bindings.rust_types import rust_type
from Generators.libweb_bindings.rust_types import rust_union_path
from Generators.libweb_bindings.rust_types import rust_union_variant
from Generators.libweb_bindings.rust_types import stored_script_values
from Generators.libweb_bindings.rust_types import union_holds_sequence_of_cells
from Generators.libweb_bindings.rust_types import union_member_types
from Generators.libweb_bindings.rust_types import without_rust_bindings
from Generators.libweb_bindings.rust_types import wrapper_host_class_checks_this
from Generators.libweb_bindings.rust_usage import ConversionDirections
from Generators.libweb_bindings.rust_usage import DefinitionUsage
from Generators.libweb_bindings.security_checks import SecurityCheckType
from Generators.libweb_bindings.security_checks import cross_origin_functions
from Generators.libweb_bindings.security_checks import window_member_is_cross_origin_accessible
from Generators.libweb_bindings.wrappers import has_unforgeable_members
from Generators.libweb_bindings.wrappers import interface_and_inherited_interfaces
from Generators.libweb_bindings.wrappers import wrapper_name
from Utils.utils import title_case_to_snake_case
from Utils.webidl_parser import Attribute
from Utils.webidl_parser import Dictionary
from Utils.webidl_parser import Enumeration
from Utils.webidl_parser import IDLParameterizedType
from Utils.webidl_parser import IDLType
from Utils.webidl_parser import IDLUnionType
from Utils.webidl_parser import Interface
from Utils.webidl_parser import Module
from Utils.webidl_parser import Operation
from Utils.webidl_parser import OperationParameter

# The extended attributes of an interface that the Rust bindings handle.
SUPPORTED_INTERFACE_EXTENDED_ATTRIBUTES = {
    # NB: The asynchronous iterator prototype object of the interface has a "return" method.
    "DefinesAsyncIteratorReturn",
    "Experimental",
    "Exposed",
    "ImplementedIn",
    # NB: The C++ bindings expose the interface object under the aliases on the Window, whatever the language of the
    #     interface.
    "LegacyWindowAlias",
    # NB: The C++ bindings define the interface object of such an interface on the namespace object, whatever the
    #     language of the interface.
    "LegacyNamespace",
    # NB: The C++ bindings only leave the interface object of such an interface off the global object.
    "LegacyNoInterfaceObject",
    "LegacyOverrideBuiltIns",
    "LegacyUnenumerableNamedProperties",
    "NavigatorCompatibilityMode",
    # NB: Script of another wrapper world gets a structured clone of an object of such an interface, or null if it
    #     cannot be cloned, never a wrapper of it, see write_rust_wrapper_in_realm().
    "NotSharedAcrossWorlds",
    "SecureContext",
    # NB: The implementation implements structured_data::Serializable or structured_data::Transferable, whose steps
    #     crate::html::structured_serialize runs.
    "Serializable",
    "Transferable",
}

# The extended attributes of a namespace that the Rust bindings handle.
SUPPORTED_NAMESPACE_EXTENDED_ATTRIBUTES = {
    "Exposed",
    "ImplementedIn",
    # NB: The implementation finishes the namespace object through its function initialize().
    "WithInitializer",
}


def rust_module_name(interface: Interface) -> str:
    return title_case_to_snake_case(interface.name)


def rust_entry_point_name(interface: Interface, entry_point: str) -> str:
    return f"web_rust_{rust_module_name(interface)}_{entry_point}"


def interface_name_values(intrinsics: List[Interface]) -> Dict[str, int]:
    """The value of Web::Bindings::InterfaceName for each interface, which the Rust bindings pass the C++ bindings:
    the interfaces in the order of the intrinsics, from 1, as 0 is Unknown."""
    return {interface.name: index for index, interface in enumerate(intrinsics, start=1)}


def check_interface_is_supported(interface: Interface, module: Module, context: GenerationContext) -> None:
    """Raises an error that names what the Rust bindings do not handle yet about the interface as a whole. Its members
    are the business of rust_members(), and its types that of the functions that write the bindings."""

    def fail(message: str) -> None:
        raise UnsupportedByRustBindings(f"{interface.path}: {interface.name} is [ImplementedIn=Rust], but {message}")

    supported_attributes = (
        SUPPORTED_NAMESPACE_EXTENDED_ATTRIBUTES if interface.is_namespace else SUPPORTED_INTERFACE_EXTENDED_ATTRIBUTES
    )
    unsupported_attributes = set(interface.extended_attributes) - supported_attributes
    if unsupported_attributes:
        fail(f"the Rust bindings do not handle its extended attributes {sorted(unsupported_attributes)}")
    if interface.is_callback_interface:
        fail("it is a callback interface")
    parent = context.interfaces.get(interface.parent_name)
    if (
        interface.parent_name
        and not is_implemented_in_rust(parent)
        and interface.parent_name not in CPP_PARENT_INTERFACES
    ):
        fail(
            f"it inherits from {interface.parent_name}, which is neither implemented in Rust nor one of {CPP_PARENT_INTERFACES}"
        )

    for other in inheriting_interfaces(interface, context):
        if not is_implemented_in_rust(other):
            fail(f"{other.name}, which is not implemented in Rust, inherits from it")

    rust_members(interface)


# C++ side


def rust_wrapper_class_names(interface: Interface) -> tuple[str, str, str]:
    """The names of the statics of the classes of the wrappers, the default iterator objects and the default
    asynchronous iterator objects of an interface implemented in Rust, in the module `wrapper_classes` of
    Bindings/RustBindings.rs."""
    stem = rust_module_name(interface).upper()
    return (
        f"{wrapper_name(interface).upper()}_HOST_CLASS",
        f"{stem}_ITERATOR_HOST_CLASS",
        f"{stem}_ASYNC_ITERATOR_HOST_CLASS",
    )


def checked_direct_getter_field(
    interface: Interface, member: Union[Attribute, Operation], context: GenerationContext, cpp_offset: Optional[str]
) -> str:
    """Check that the fast path returns the same kind of value as the ordinary binding."""
    module = "libweb_rust::dom::direct_getters"
    result = member.type if isinstance(member, Attribute) else member.return_type
    if all(member_type.name in context.interfaces for member_type in result.flattened_member_types()):
        if cpp_offset is not None:
            return f"{module}::Field::new(unsafe {{ {cpp_offset} }}, {module}::FieldKind::Pointer)"
        pattern = "Pointer | CompressedPointer"
    else:
        pattern = {
            "boolean": "Flag | HasCompressedPointer",
            "octet": "Uint8",
            "unsigned short": "Uint8 | Uint16",
            "unsigned long": "Uint32 | IndexedLength",
            "short": "Int16",
            "long": "Int32",
            "float": "Float32",
            "double": "Float64",
        }.get(str(result))
        if pattern is None or cpp_offset is not None:
            raise RuntimeError(f"Unsupported [DirectGetter] result {result} on {interface.name}.{member.name}")

    field = member.extended_attributes.get("DirectGetter")
    name = title_case_to_snake_case(member.name)
    if is_implemented_in_rust(interface):
        value = f"Implementation::{(field or name).upper()}_GETTER"
    else:
        # Mixins and aliases can name a single field shared by several interfaces or attributes.
        field = field or f"{title_case_to_snake_case(interface.name)}_{name}"
        value = f"{module}::Fields::{field.upper()}"
    return (
        f"const {{ use {module}::FieldKind::*; let field = {value}; "
        f'assert!(matches!(field.kind, {pattern}), "Invalid [DirectGetter] field for {interface.name}.{member.name}"); field }}'
    )


def direct_getter_fields(
    interface: Interface,
    member: Union[Attribute, Operation],
    context: GenerationContext,
    *,
    cpp_offset: Optional[str] = None,
) -> str:
    """The implementation describes the field. The interface determines how to check and unwrap the receiver."""
    value = checked_direct_getter_field(interface, member, context, cpp_offset)
    if is_implemented_in_rust(interface):
        inheriting = inheriting_interfaces(interface, context)
        subclasses = " && ".join(
            f"<{rust_interface_path(other)} as "
            f"Inherits<{rust_interface_path(context.interfaces[other.parent_name])}>>::PARENT_IS_AT_START"
            for other in inheriting
        )
        descriptor = f"rust_direct_getter::<Implementation>({value}, {subclasses or 'false'})"
    else:
        node_class = node_class_name(interface, context)
        if node_class is not None:
            descriptor = f"crate::bindings::interface::node_direct_getter(libweb_rust::dom::node_class::NodeClassId::{node_class}, {value})"
        else:
            descriptor = (
                f"crate::bindings::interface::wrappable_direct_getter(&{wrapper_class_path(interface)}, {value})"
            )

    # Offsets and host classes are the same in every realm. Some come from C++ statics.
    return (
        "{ static GETTER: std::sync::LazyLock<libjs_rust::api::DirectGetter> = "
        f"std::sync::LazyLock::new(|| {descriptor}); &*GETTER }}"
    )


def rust_attribute_definition(interface: Interface, attribute: RustAttribute, context: GenerationContext) -> str:
    """Define an attribute with Rust bindings, whether the interface is implemented in C++ or Rust."""
    name = attribute.attribute.name
    extended_attributes = attribute.attribute.extended_attributes
    getter = f"web_native!({attribute.getter_function})"
    setter = f"web_native!({attribute.setter_function})" if attribute.has_setter else "None"
    fields = None
    if "DirectGetter" in extended_attributes:
        fields = direct_getter_fields(interface, attribute.attribute, context)
    if "LegacyUnforgeable" in extended_attributes and (fields is not None or is_implemented_in_rust(interface)):
        cached = "true" if "CachedAttribute" in extended_attributes else "false"
        interface_name = (
            "INTERFACE_NAME" if is_implemented_in_rust(interface) else cpp_interface_name_constant(interface)
        )
        direct_getter = f"Some({fields})" if fields is not None else "None"
        return (
            f"crate::bindings::intrinsics::define_unforgeable_attribute(vm, realm, prototype, "
            f'{interface_name}, "{name}", {getter}, {setter}, {cached}, {direct_getter});'
        )
    if fields is not None:
        return f'define_direct_getter_attribute(vm, realm, prototype, "{name}", || ({getter}, {fields}), {setter});'
    if attribute.is_cached:
        return f'define_cached_attribute(vm, realm, prototype, "{name}", {getter});'
    return f'define_attribute(vm, realm, prototype, "{name}", {getter}, {setter});'


def rust_operation_definition(interface: Interface, operation_set: RustOperationSet, context: GenerationContext) -> str:
    """Define an operation on the interface prototype or an unforgeable operation on a wrapper."""
    name = operation_set.name
    function = native_function_of_operation_set(operation_set)
    if any("DirectGetter" in overload.operation.extended_attributes for overload in operation_set.overloads):
        operation = operation_set.overloads[0].operation
        if len(operation_set.overloads) != 1 or operation.parameters or operation_set.is_unforgeable:
            raise RuntimeError(
                f"Expected a single regular operation without parameters for [DirectGetter] on {interface.name}.{name}"
            )
        fields = direct_getter_fields(interface, operation, context)
        return f'crate::bindings::interface::define_direct_getter_operation(vm, realm, prototype, "{name}", {function}, {fields});'
    define = "define_unforgeable_operation" if operation_set.is_unforgeable else "define_operation"
    return f'{define}(vm, realm, prototype, "{name}", {function}, {operation_set.length});'


def rust_stringifier_definition(stringifier: RustStringifier) -> str:
    """Define the stringifier on the interface prototype or an unforgeable stringifier on a wrapper."""
    define = "define_unforgeable_operation" if stringifier.is_unforgeable else "define_operation"
    return f'{define}(vm, realm, prototype, "toString", web_native!({stringifier.function}), 0);'


def wrapper_class_path(interface: Interface) -> str:
    """The path of the static of the class of the wrappers of an interface, from a module of Bindings/RustBindings.rs."""
    return f"super::wrapper_classes::{wrapper_name(interface).upper()}_HOST_CLASS"


def write_rust_wrapper_host_class(out: TextIO, context: GenerationContext, interface: Interface) -> None:
    """The class of the wrappers of an interface implemented in Rust, with the LegacyPlatformObjectInfo through which the
    internal methods of a legacy platform object call the entry points of its special operations, and the classes of
    its default iterator objects. Its wrappers hold the cell of their object as host data."""
    if interface.is_namespace:
        return
    wrapper_class, iterator_class, async_iterator_class = rust_wrapper_class_names(interface)
    parent = context.interfaces.get(interface.parent_name)
    parent_host_class = (
        f"&{wrapper_class_path(parent)}"
        if parent is not None
        else "&crate::bindings::wrapper::web_bindings_rust_interface_wrapper_host_class"
    )
    module = f"super::{rust_module_name(interface)}"
    has_cpp_ancestor = cpp_ancestor(interface, context) is not None

    # NB: An interface that inherits indexed or named properties reads them through the entry points of the interface
    #     defining them.
    indexed_interface = rust_interface_with_indexed_properties(interface, context)
    supports_indexed_properties = indexed_interface is not None
    has_indexed_property_setter = rust_members(interface).indexed_property_setter is not None
    named_interface = rust_interface_with_named_properties(interface, context)
    named_properties = rust_members(named_interface).named_properties if named_interface is not None else None
    if has_indexed_property_setter and inheriting_interfaces(interface, context):
        raise UnsupportedByRustBindings(
            f"{interface.path}: {interface.name} has an indexed property setter and others inherit from it, which the "
            "Rust bindings do not handle yet"
        )
    if (
        named_properties is not None
        and (named_properties.setter is not None or named_properties.deleter is not None)
        and inheriting_interfaces(interface, context)
    ):
        raise UnsupportedByRustBindings(
            f"{interface.path}: {interface.name} has a named property setter or deleter and others inherit from it, "
            "which the Rust bindings do not handle yet"
        )

    indexed_property_setter_fields: List[Tuple[str, str]] = []
    if has_indexed_property_setter:
        indexed_property_setter_fields = [
            (hook, f"Some({module}::{entry_point})")
            for hook, entry_point in zip(
                ("set_value_of_new_indexed_property", "set_value_of_existing_indexed_property"),
                indexed_property_setter_entry_points(interface),
            )
        ]

    info_fields: Optional[List[Tuple[str, str]]] = None
    documentation = ""
    # NB: The hooks of a legacy platform object with indexed properties keep the C++ object that a wrapper owns as its
    #     wrappable alive, so an interface that inherits from one implemented in C++ can have its own indexed
    #     properties, which the wrappers of the branch below read.
    if has_cpp_ancestor and not (supports_indexed_properties and indexed_interface is interface):
        if supports_indexed_properties or named_properties is not None:
            raise UnsupportedByRustBindings(
                f"{interface.path}: {interface.name} supports indexed or named properties and inherits from an "
                "interface implemented in C++, which the Rust bindings do not handle yet"
            )
        if cpp_ancestor_with_indexed_properties(interface, context) is not None:
            raise UnsupportedByRustBindings(
                f"{interface.path}: {interface.name} inherits indexed properties from an interface implemented in C++, "
                "which the Rust bindings do not handle yet"
            )
        documentation = """/// The wrappers hold the cell of their object as host data and, for an interface that inherits from one implemented
/// in C++, the C++ object it owns as their wrappable, which the hooks keep alive.
"""
        hooks = "(&raw const web_bindings_platform_object_hooks).cast()"
        flags = "PLATFORM_OBJECT_HOST_CLASS_FLAGS"
    elif named_properties is not None:
        if has_cpp_ancestor:
            raise UnsupportedByRustBindings(
                f"{interface.path}: {interface.name} supports named properties and inherits from an interface "
                "implemented in C++, which the Rust bindings do not handle yet"
            )
        assert named_interface is not None
        named_module = f"super::{rust_module_name(named_interface)}"
        interfaces_in_chain = interface_and_inherited_interfaces(context, interface)
        setter = named_properties.setter
        deleter = named_properties.deleter
        info_fields = []
        if indexed_interface is not None:
            info_fields.append(("supports_indexed_properties", "true"))
        info_fields.append(("supports_named_properties", "true"))
        if has_indexed_property_setter:
            info_fields.append(("has_indexed_property_setter", "true"))
        if setter is not None:
            info_fields.append(("has_named_property_setter", "true"))
        if deleter is not None:
            info_fields.append(("has_named_property_deleter", "true"))
        # NB: The extended attribute applies to the interfaces that inherit from an interface with it as well.
        if any("LegacyUnenumerableNamedProperties" in other.extended_attributes for other in interfaces_in_chain):
            info_fields.append(("has_legacy_unenumerable_named_properties_interface_extended_attribute", "true"))
        if "LegacyOverrideBuiltIns" in interface.extended_attributes:
            info_fields.append(("has_legacy_override_built_ins_interface_extended_attribute", "true"))
        if setter is not None and setter.operation.name:
            info_fields.append(("named_property_setter_has_identifier", "true"))
        if deleter is not None and deleter.operation.name:
            info_fields.append(("named_property_deleter_has_identifier", "true"))
        if indexed_interface is not None:
            info_fields.append(
                (
                    "item_value",
                    f"Some(super::{rust_module_name(indexed_interface)}::{item_value_entry_point(indexed_interface)})",
                )
            )
        info_fields.extend(indexed_property_setter_fields)
        info_fields.append(
            ("named_item_value", f"Some({named_module}::{named_item_value_entry_point(named_interface)})")
        )
        info_fields.extend(
            (hook, f"Some({named_module}::{entry_point})")
            for hook, entry_point in named_property_setter_hooks_and_entry_points(named_interface, setter)
        )
        if deleter is not None:
            info_fields.append(("delete_value", f"Some({named_module}::{delete_value_entry_point(named_interface)})"))
        info_fields.append(
            (
                "supported_property_names",
                f"Some({named_module}::{supported_property_names_entry_point(named_interface)})",
            )
        )
        info_fields.append(
            (
                "is_supported_property_name",
                f"Some({named_module}::{is_supported_property_name_entry_point(named_interface)})",
            )
        )
        documentation = """/// The wrappers are legacy platform objects, whose indexed properties, if any, the Rust bindings read, and whose named
/// properties they read, set and delete: their implementation is a cell in their host data, not an implementation
/// object in their wrappable slot, so their LegacyPlatformObjectInfo gives their supported property names as well.
"""
        hooks_name = (
            "web_bindings_legacy_platform_object_hooks"
            if indexed_interface is None
            else "web_bindings_indexed_legacy_platform_object_hooks"
        )
        hooks = f"(&raw const {hooks_name}).cast()"
        flags = "PLATFORM_OBJECT_HOST_CLASS_FLAGS | JS_HOST_CLASS_NOT_CACHEABLE_FOR_PROPERTY_ABSENCE"
        if interface.name == "HTMLAllCollection":
            flags += " | JS_HOST_CLASS_IS_HTMLDDA"
    elif not supports_indexed_properties:
        documentation = """/// The wrappers are platform objects with ordinary internal methods, whose implementation is a cell in their host data.
/// The hooks preserve the wrappers outside the main world, which their implementation does not keep alive.
"""
        # https://webidl.spec.whatwg.org/#js-DOMException-specialness
        if any(ancestor.name == "DOMException" for ancestor in context.inheritance_stack(interface)):
            hooks = "(&raw const web_bindings_dom_exception_wrapper_hooks).cast()"
        else:
            hooks = "(&raw const web_bindings_platform_object_hooks).cast()"
        flags = "JS_HOST_CLASS_IS_PLATFORM_OBJECT | JS_HOST_CLASS_REQUIRES_SLOW_ADD_OWN_PROPERTY"
    else:
        if has_cpp_ancestor and has_indexed_property_setter:
            raise UnsupportedByRustBindings(
                f"{interface.path}: {interface.name} has an indexed property setter and inherits from an interface "
                "implemented in C++, which the Rust bindings do not handle yet"
            )
        assert indexed_interface is not None
        info_fields = [("supports_indexed_properties", "true")]
        if has_indexed_property_setter:
            info_fields.append(("has_indexed_property_setter", "true"))
        info_fields.append(
            (
                "item_value",
                f"Some(super::{rust_module_name(indexed_interface)}::{item_value_entry_point(indexed_interface)})",
            )
        )
        info_fields.extend(indexed_property_setter_fields)
        documentation = """/// The wrappers are legacy platform objects, whose indexed properties the Rust bindings read: their implementation is a
/// cell in their host data, not an implementation object in their wrappable slot.
"""
        hooks = "(&raw const web_bindings_indexed_legacy_platform_object_hooks).cast()"
        flags = "PLATFORM_OBJECT_HOST_CLASS_FLAGS | JS_HOST_CLASS_NOT_CACHEABLE_FOR_INDEXED_PROPERTY_ABSENCE"

    write_rust_host_class(
        out, wrapper_class, interface.name, parent_host_class, hooks, info_fields, flags, documentation
    )
    if rust_members(interface).pair_iterator is not None:
        out.write(
            f"""/// The class of the default iterator objects of {interface.name}, whose cells the Rust bindings create.
pub(crate) static {iterator_class}: JSHostClass =
    JSHostClass::new(JS_HOST_CLASS_OBJECT, "{interface.name}Iterator", None, core::ptr::null(), 0);

"""
        )
    if rust_members(interface).async_iterator is not None:
        out.write(
            f"""/// The class of the default asynchronous iterator objects of {interface.name}, whose cells the Rust bindings create.
pub(crate) static {async_iterator_class}: JSHostClass =
    JSHostClass::new(JS_HOST_CLASS_OBJECT, "{interface.name}AsyncIterator", None, core::ptr::null(), 0);

"""
        )


def write_rust_host_class(
    out: TextIO,
    name: str,
    class_name: str,
    parent: Optional[str],
    hooks: str,
    info_fields: Optional[List[Tuple[str, str]]],
    flags: str,
    documentation: str,
) -> None:
    """A static host class of kind JS_HOST_CLASS_OBJECT, whose user data is its LegacyPlatformObjectInfo if it has one."""
    parent = f"Some({parent})" if parent is not None else "None"
    if info_fields is None:
        out.write(
            f"""{documentation}pub(crate) static {name}: JSHostClass =
    JSHostClass::new(JS_HOST_CLASS_OBJECT, "{class_name}", {parent}, {hooks}, {flags});

"""
        )
        return
    info = f"{name.removesuffix('_HOST_CLASS')}_LEGACY_PLATFORM_OBJECT_INFO"
    fields = "".join(f"    {field}: {value},\n" for field, value in info_fields)
    out.write(
        f"""static {info}: LegacyPlatformObjectInfo = LegacyPlatformObjectInfo {{
{fields}    ..LegacyPlatformObjectInfo::NONE
}};

{documentation}pub(crate) static {name}: JSHostClass = JSHostClass {{
    user_data: (&raw const {info}).cast(),
    ..JSHostClass::new(JS_HOST_CLASS_OBJECT, "{class_name}", {parent}, {hooks}, {flags})
}};

"""
    )


def unforgeable_members_interface_name(interface: Interface, context: GenerationContext) -> Optional[str]:
    """The Rust constant of the name of the interface whose unforgeable members the bindings define on each new
    wrapper of an interface implemented in Rust, if any."""
    interfaces = [ancestor for ancestor in context.inheritance_stack(interface) if has_unforgeable_members(ancestor)]
    if not interfaces:
        return None
    if len(interfaces) > 1:
        raise UnsupportedByRustBindings(
            f"{interface.path}: {interface.name} has the unforgeable members of several interfaces, which the Rust "
            "bindings do not handle yet"
        )
    if interfaces[0] is interface:
        return "INTERFACE_NAME"
    if is_implemented_in_rust(interfaces[0]):
        return f"super::{rust_module_name(interfaces[0])}::INTERFACE_NAME"
    return cpp_interface_name_constant(interfaces[0])


# Rust side


def constructor_description(interface: Interface) -> str:
    return f"the constructor of {interface.name}"


def write_argument_count_check(out: TextIO, function_name: str, required_argument_count: int) -> None:
    """Throws the errors of the C++ bindings for a call with too few arguments, which name the operation, or the
    interface for a constructor."""
    if required_argument_count == 1:
        out.write(
            f"""        if vm.argument_count() < 1 {{
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::BadArgCountOne, &[&"{function_name}"]);
        }}
"""
        )
    elif required_argument_count > 1:
        out.write(
            f"""        if vm.argument_count() < {required_argument_count} {{
            return vm.throw_completion(
                ErrorKind::TypeError,
                ErrorType::BadArgCountMany,
                &[&"{function_name}", &{required_argument_count}],
            );
        }}
"""
        )


def write_parameter_conversions(
    out: TextIO, what: str, parameters: List[OperationParameter], context: GenerationContext, branded: bool = False
) -> None:
    """The conversions of the arguments to the IDL values of the parameters. Those of a member whose bindings brand its
    script values convert a sequence or a variadic list of script values to StoredValues, see passes_stored_values()."""
    for index, parameter in enumerate(parameters):
        stores_values = branded and passes_stored_values(parameter)
        parameter_what = f"the parameter {parameter.name} of {what}"
        # NB: A [FlyString] string that the implementation receives is a string like any other, see rust_type().
        unsupported = set(parameter.extended_attributes) - {
            "AllowShared",
            "AllowResizable",
            "Clamp",
            "EnforceRange",
            "FlyString",
            "LegacyNullToEmptyString",
        }
        if unsupported:
            raise UnsupportedByRustBindings(f"{parameter_what} has the extended attributes {sorted(unsupported)}")
        name = rust_local_name(parameter.name)
        if parameter.variadic:
            # NB: A variadic parameter takes every remaining argument, so it is always the last parameter.
            with stored_script_values(stores_values):
                conversion = rust_to_idl_value(
                    parameter.type, parameter.extended_attributes, "argument", parameter.name, context, parameter_what
                )
            keeps_cells_alive = holds_cells(parameter.type, context)
            storage = (
                "MarkedVec::new(vm)"
                if keeps_cells_alive
                else f"Vec::with_capacity(vm.argument_count().saturating_sub({index}))"
            )
            mutability = "" if keeps_cells_alive else "mut "
            out.write(
                f"""        let {mutability}{name} = {storage};
        for index in {index}..vm.argument_count() {{
            let argument = vm.argument(index);
            {name}.push({conversion}?);
        }}
"""
            )
            continue
        with stored_script_values(stores_values):
            conversion = rust_to_idl_value(
                parameter.type,
                parameter.extended_attributes,
                f"argument{index}",
                parameter.name,
                context,
                parameter_what,
                keeps_cells_alive=True,
            )
        out.write(f"        let argument{index} = vm.argument({index});\n")
        if parameter.optional and parameter.default_value is not None:
            out.write(
                f"""        let {name} = if argument{index}.is_undefined() {{
            {rust_default_value(parameter, context, parameter_what)}
        }} else {{
            {conversion}?
        }};
"""
            )
        elif parameter.optional:
            out.write(
                f"""        let {name} = if argument{index}.is_undefined() {{
            None
        }} else {{
            Some({conversion}?)
        }};
"""
            )
        else:
            out.write(f"        let {name} = {conversion}?;\n")


def branded_rust_type(idl_type: IDLType, context: GenerationContext, what: str, is_result: bool = False) -> str:
    """The Rust type of the IDL values of the type in a member whose bindings brand its script values, see
    brands_member()."""
    if idl_type.nullable:
        return f"Option<{branded_rust_type(idl_type.without_nullable(), context, what, is_result)}>"
    # NB: An object that a member stores reaches script of another world as a clone, or as null if it cannot be
    #     cloned, so its type is that of any value.
    if idl_type.name == "any" or (idl_type.name == "object" and is_result):
        return "Value<'w>"
    # NB: An object that script passes is one of the world of the call, which the conversion checked is an object.
    if idl_type.name == "object":
        return "Object<'w>"
    if is_promise_type(idl_type):
        return "Promise<'w>"
    if is_stored_collection_type(idl_type):
        with stored_script_values():
            return rust_type(idl_type, context, what, is_result)
    return rust_type(idl_type, context, what, is_result)


def implementation_parameter_list(
    context: GenerationContext, what: str, parameters: List[OperationParameter], branded: bool
) -> str:
    """The parameters of the method of the implementation that the bindings call for an operation, after the call
    context. Those of a member whose bindings brand its script values take branded types, see brands_member()."""
    if not branded:
        return "".join(
            f", {rust_identifier(parameter.name)}: {rust_parameter_type(parameter, context, what)}"
            for parameter in parameters
        )

    def parameter_type(parameter: OperationParameter) -> str:
        if passes_stored_values(parameter):
            with stored_script_values():
                return rust_parameter_type(parameter, context, what)
        if not is_branded_type(parameter.type):
            return rust_parameter_type(parameter, context, what)
        if parameter.optional and parameter.default_value is None:
            return f"Option<{branded_rust_type(parameter.type, context, what)}>"
        return branded_rust_type(parameter.type, context, what)

    return "".join(f", {rust_identifier(parameter.name)}: {parameter_type(parameter)}" for parameter in parameters)


def implementation_method_signatures(
    context: GenerationContext, interface: Interface, members: RustMembers
) -> List[str]:
    """The methods the implementation of the interface defines, which the bindings call. A member whose bindings brand
    its script values takes a BrandedCallContext, see brands_member()."""

    def parameter_list(what: str, parameters: List[OperationParameter], branded: bool = False) -> str:
        return implementation_parameter_list(context, what, parameters, branded)

    def receiver(branded: bool) -> str:
        return "<'w>(&self, cx: &mut BrandedCallContext<'w>" if branded else "(&self, cx: &BrandedCallContext<'_>"

    def check_not_branded(idl_types: List[IDLType], what: str) -> None:
        if not brands_script_values(interface.name, idl_types):
            return
        if any(is_branded_type(idl_type) for idl_type in idl_types):
            raise UnsupportedByRustBindings(
                f"{what} takes or returns script values, which the Rust bindings do not brand for such a member yet"
            )
        check_branded_types_are_supported(idl_types, what, context)

    if members.indexed_property_getter is not None:
        indexed_getter = members.indexed_property_getter.operation.operation
        check_not_branded([indexed_getter.return_type], f"the indexed property getter of {interface.name}")
    if members.indexed_property_setter is not None:
        check_not_branded(
            [members.indexed_property_setter.value_parameter.type], f"the indexed property setter of {interface.name}"
        )
    if members.named_properties is not None:
        named_properties = members.named_properties
        check_not_branded(
            [named_properties.getter.operation.return_type], f"the named property getter of {interface.name}"
        )
        if named_properties.setter is not None:
            check_not_branded(
                [named_properties.setter.operation.parameters[1].type],
                f"the named property setter of {interface.name}",
            )
    if members.async_iterator is not None:
        # NB: The values that the iteration gives settle promises, which convert them for the world of each.
        check_not_branded(
            [parameter.type for parameter in members.async_iterator.parameters],
            f"the asynchronously iterable declaration of {interface.name}",
        )
    if members.pair_iterator is not None:
        check_not_branded(
            [members.pair_iterator.key_type, members.pair_iterator.value_type],
            f"the pair iterator of {interface.name}",
        )
    if members.setlike is not None:
        # NB: The values of a maplike declaration are converted for the world of the call, see bindings/maplike.rs.
        check_not_branded([members.setlike.value_type], f"the setlike declaration of {interface.name}")

    def static_receiver(branded: bool) -> str:
        return "<'w>(cx: &mut BrandedCallContext<'w>" if branded else "(cx: &BrandedCallContext<'_>"

    signatures = []
    for constructor in members.constructors:
        what = constructor_description(interface)
        parameter_types = [parameter.type for parameter in constructor.constructor.parameters]
        branded = brands_member(interface, parameter_types, what, context)
        parameters = parameter_list(what, constructor.constructor.parameters, branded)
        signatures.append(
            f"fn {constructor.method}{static_receiver(branded)}{parameters}) -> "
            "WebIdlResult<impl ConstructedObject<Self>>"
        )
    for attribute in members.attributes:
        what = f"{interface.name}.{attribute.attribute.name}"
        if is_cpp_getter(attribute.attribute) or has_cpp_steps(attribute.attribute):
            continue
        if attribute.event_type is not None:
            # NB: The bindings get and set an event handler on the EventTarget that the object owns, unless the IDL
            #     names the method of the setter, which takes the value as a Value of the world of the call.
            if attribute.setter_method is not None:
                signatures.append(f"fn {attribute.setter_method}{receiver(True)}, value: Value<'w>)")
            continue
        branded = brands_member(interface, [attribute.attribute.type], what, context)
        if not attribute.attribute.inherit:
            result_type = (
                "Value"
                if attribute.returns_js_value
                else rust_type(attribute.attribute.type, context, what, is_result=True)
            )
            if branded:
                result_type = (
                    "Value<'w>"
                    if attribute.returns_js_value
                    else branded_rust_type(attribute.attribute.type, context, what, is_result=True)
                )
            signatures.append(f"fn {attribute.getter_method}{receiver(branded)}) -> WebIdlResult<{result_type}>")
        if attribute.setter_method is not None:
            with stored_script_values(branded and is_stored_collection_type(attribute.attribute.type)):
                attribute_type = rust_type(attribute.attribute.type, context, what)
                if is_sequence_of_cells(attribute.attribute.type, context):
                    assert isinstance(attribute.attribute.type, IDLParameterizedType)
                    element_type = rust_type(attribute.attribute.type.parameters[0], context, what)
                    attribute_type = f"MarkedVec<'_, {element_type}>"
            if branded and not is_stored_collection_type(attribute.attribute.type):
                attribute_type = branded_rust_type(attribute.attribute.type, context, what)
            signatures.append(
                f"fn {attribute.setter_method}{receiver(branded)}, value: {attribute_type}) -> WebIdlResult<()>"
            )
    written_methods = set()
    for operation_set in members.operation_sets:
        for overload in operation_set.overloads:
            if overload.is_default_to_json or overload.method in written_methods or has_cpp_steps(overload.operation):
                continue
            written_methods.add(overload.method)
            what = f"{interface.name}.{operation_set.name}()"
            branded = brands_member(interface, operation_value_types(overload.operation), what, context)
            if overload.implementation_parameters is not None:
                # NB: The parameters are those of the longest overload, which need not be this one.
                check_not_branded([parameter.type for parameter in overload.implementation_parameters], what)
                parameters = "".join(
                    f", {rust_identifier(parameter.name)}: "
                    + (
                        f"Option<{rust_parameter_type(parameter, context, what)}>"
                        if index == overload.omitted_parameter_index
                        else rust_parameter_type(parameter, context, what)
                    )
                    for index, parameter in enumerate(overload.implementation_parameters)
                )
            else:
                parameters = parameter_list(what, overload.operation.parameters, branded)
            if "CreatesPromise" in overload.operation.extended_attributes:
                signatures.append(
                    f"fn {overload.method}{receiver(branded)}, promise: StoredPromise{parameters}) -> WebIdlResult<()>"
                )
            else:
                result_type = (
                    "Value"
                    if "ReturnsJSValue" in overload.operation.extended_attributes
                    else rust_type(overload.operation.return_type, context, what, is_result=True)
                )
                if branded:
                    result_type = branded_rust_type(overload.operation.return_type, context, what, is_result=True)
                if returns_values_of_other_worlds(overload.operation, what):
                    result_type = "ValueOfOtherWorlds"
                signatures.append(
                    f"fn {overload.method}{receiver(branded)}{parameters}) -> WebIdlResult<{result_type}>"
                )
    if members.stringifier is not None and members.stringifier.defines_method:
        signatures.append(
            f"fn {members.stringifier.method}(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String>"
        )
    if members.pair_iterator is not None:
        key_type, value_type = pair_iterator_types(context, interface, members.pair_iterator)
        signatures.append(
            f"impl PairIterable with Key = {key_type} and Value = {value_type}: "
            "fn value_pairs_to_iterate_over(target: &Self::Target) -> impl Deref<Target = [(Self::Key, Self::Value)]> + '_"
        )
    if members.setlike is not None:
        signatures.append("impl Setlike: fn set_entries(&self, cx: &BrandedCallContext<'_>) -> Gc<Set>")
        if members.setlike.writable_operations:
            signatures.append("impl WritableSetlike: fn set_add, fn set_remove, fn set_clear")
    if members.maplike is not None:
        signatures.append("impl Maplike: fn map_entries(&self, cx: &BrandedCallContext<'_>) -> Gc<Map>")
        if members.maplike.writable_operations:
            signatures.append("impl WritableMaplike: fn map_set, fn map_remove, fn map_clear")
    if members.async_iterator is not None:
        what = f"the asynchronously iterable declaration of {interface.name}"
        parameters = parameter_list(what, members.async_iterator.parameters)
        signatures.append(
            f"fn {members.async_iterator.method}(&self, cx: &BrandedCallContext<'_>{parameters}) -> "
            "WebIdlResult<<Self as AsyncIterable>::IteratorState>"
        )
        signatures.append(
            "impl AsyncIterable: fn get_the_next_iteration_result(cx: &BrandedCallContext<'_>, state: &Self::IteratorState) -> "
            "WebIdlPromise, fn asynchronous_iterator_return(cx: &BrandedCallContext<'_>, state: &Self::IteratorState, value: "
            "Value) -> WebIdlPromise"
        )
    if members.indexed_property_getter is not None:
        getter = members.indexed_property_getter.operation
        what = f"{interface.name}.{getter.operation.name}()"
        parameters = parameter_list(what, getter.operation.parameters)
        signatures.append(
            f"fn {getter.method}(&self, cx: &BrandedCallContext<'_>{parameters}) -> "
            f"WebIdlResult<{rust_type(getter.operation.return_type, context, what, is_result=True)}>"
        )
    if members.indexed_property_setter is not None:
        what = f"the indexed property setter of {interface.name}"
        value_type = rust_parameter_type(members.indexed_property_setter.value_parameter, context, what)
        for method in ("set_value_of_new_indexed_property", "set_value_of_existing_indexed_property"):
            signatures.append(
                f"fn {method}(&self, cx: &BrandedCallContext<'_>, index: u32, value: {value_type}) -> WebIdlResult<()>"
            )
    if members.named_properties is not None:
        named_properties = members.named_properties
        getter = named_properties.getter
        if not getter.operation.name:
            what = f"the named property getter of {interface.name}"
            signatures.append(
                f"fn {getter.method}(&self, cx: &BrandedCallContext<'_>, name: Utf16String) -> "
                f"WebIdlResult<{rust_type(getter.operation.return_type, context, what, is_result=True)}>"
            )
        setter = named_properties.setter
        if setter is not None and not setter.operation.name:
            what = f"the named property setter of {interface.name}"
            value_type = rust_parameter_type(setter.operation.parameters[1], context, what)
            signatures.extend(
                f"fn {hook}(&self, cx: &BrandedCallContext<'_>, name: Utf16String, value: {value_type}) -> WebIdlResult<()>"
                for hook, _ in named_property_setter_hooks_and_entry_points(interface, setter)
            )
        deleter = named_properties.deleter
        if deleter is not None and not deleter.operation.name:
            signatures.append(
                f"fn {deleter.method}(&self, cx: &BrandedCallContext<'_>, name: Utf16String) -> WebIdlResult<()>"
            )
        signatures.append("fn supported_property_names(&self, cx: &BrandedCallContext<'_>) -> Vec<Utf16String>")
    for attribute in members.static_attributes:
        what = f"{interface.name}.{attribute.attribute.name}"
        branded = brands_member(interface, [attribute.attribute.type], what, context)
        result_type = (
            branded_rust_type(attribute.attribute.type, context, what, is_result=True)
            if branded
            else "Value"
            if attribute.returns_js_value
            else rust_type(attribute.attribute.type, context, what, is_result=True)
        )
        signatures.append(f"fn {attribute.getter_method}{static_receiver(branded)}) -> WebIdlResult<{result_type}>")
    for operation_set in members.static_operation_sets:
        for overload in operation_set.overloads:
            what = f"{interface.name}.{operation_set.name}()"
            branded = brands_member(interface, operation_value_types(overload.operation), what, context)
            parameters = parameter_list(what, overload.operation.parameters, branded)
            if "CreatesPromise" in overload.operation.extended_attributes:
                signatures.append(
                    f"fn {overload.method}{static_receiver(branded)}, promise: StoredPromise{parameters}) -> "
                    "WebIdlResult<()>"
                )
            else:
                result_type = (
                    branded_rust_type(overload.operation.return_type, context, what, is_result=True)
                    if branded
                    else rust_type(overload.operation.return_type, context, what, is_result=True)
                )
                signatures.append(
                    f"fn {overload.method}{static_receiver(branded)}{parameters}) -> WebIdlResult<{result_type}>"
                )
    return signatures


def pair_iterator_types(
    context: GenerationContext, interface: Interface, pair_iterator: RustPairIterator
) -> Tuple[str, str]:
    what = f"the pair iterator of {interface.name}"
    # NB: The iteration steps convert a copy of a pair, which is on the stack where the collector finds its cells.
    return (
        rust_type(pair_iterator.key_type, context, what, is_result=True),
        rust_type(pair_iterator.value_type, context, what, is_result=True),
    )


def write_rust_collection_declaration(
    out: TextIO, context: GenerationContext, interface: Interface, members: RustMembers
) -> None:
    """The value check of the operations that the bindings define for a setlike or maplike declaration."""
    what = f"the value type of the declaration of {interface.name}"
    if members.setlike is not None:
        conversion = rust_to_idl_value(members.setlike.value_type, {}, "value", "value", context, what)
        # NB: The value of a string type is the JS string of the converted string, and that of an interface type is the
        #     object itself.
        if is_string_type(members.setlike.value_type.name):
            converted_value = f"Ok(Value::from_string(libjs_rust::api::PrimitiveString::create(vm, {conversion}?)))"
        else:
            converted_value = f"{conversion}?;\n            Ok(value)"
        out.write(
            f"""
    impl crate::bindings::setlike::SetlikeDeclaration for Implementation {{
        fn convert_value(vm: &Vm, value: Value) -> ThrowCompletionOr<Value> {{
            {converted_value}
        }}
    }}
"""
        )
    if members.maplike is not None and "set" in members.maplike.writable_operations:
        conversion = rust_to_idl_value(members.maplike.value_type, {}, "value", "value", context, what)
        out.write(
            f"""
    impl crate::bindings::maplike::MaplikeDeclaration for Implementation {{
        fn check_value(vm: &Vm, value: Value) -> ThrowCompletionOr<()> {{
            {conversion}?;
            Ok(())
        }}
    }}
"""
        )


def write_rust_collection_properties(out: TextIO, members: RustMembers, defined_property_names: list[str]) -> None:
    """Defines the properties of a setlike or maplike declaration on the interface prototype object."""

    def define_writable_operations(module: str, prefix: str, operations: list[str], lengths: dict[str, int]) -> None:
        out.writelines(
            f'        define_operation(vm, realm, prototype, "{name}", '
            f"web_native!(crate::bindings::{module}::{prefix}_{name}::<Implementation>), {lengths[name]});\n"
            for name in operations
        )
        defined_property_names.extend(operations)

    if members.setlike is not None:
        out.write(
            """        crate::bindings::setlike::define_setlike_properties(
            vm,
            realm,
            prototype,
            web_native!(crate::bindings::setlike::set_size::<Implementation>),
            web_native!(crate::bindings::setlike::set_iterator_entries::<Implementation>),
            web_native!(crate::bindings::setlike::set_for_each::<Implementation>),
            web_native!(crate::bindings::setlike::set_has::<Implementation>),
            web_native!(crate::bindings::setlike::set_iterator_values::<Implementation>),
        );
"""
        )
        defined_property_names.extend(members.setlike.function_names)
        define_writable_operations(
            "setlike", "set", members.setlike.writable_operations, {"add": 1, "delete": 1, "clear": 0}
        )
    if members.maplike is not None:
        out.write(
            """        crate::bindings::maplike::define_maplike_properties(
            vm,
            realm,
            prototype,
            web_native!(crate::bindings::maplike::map_size::<Implementation>),
            web_native!(crate::bindings::maplike::map_iterator_entries::<Implementation>),
            web_native!(crate::bindings::maplike::map_iterator_keys::<Implementation>),
            web_native!(crate::bindings::maplike::map_iterator_values::<Implementation>),
            web_native!(crate::bindings::maplike::map_for_each::<Implementation>),
            web_native!(crate::bindings::maplike::map_get::<Implementation>),
            web_native!(<Implementation as crate::bindings::maplike::Maplike>::has),
        );
"""
        )
        defined_property_names.extend(members.maplike.function_names)
        define_writable_operations(
            "maplike", "map", members.maplike.writable_operations, {"set": 2, "delete": 1, "clear": 0}
        )


def write_rust_pair_iterator(out: TextIO, interface: Interface) -> None:
    """The classes of the default iterator objects of the interface, and the steps of its iterator prototype object,
    which the bindings runtime implements for every interface with a pair iterator,
    https://webidl.spec.whatwg.org/#es-iterator-prototype-object"""
    out.write(
        f"""
    /// The class of the cells of the default iterator objects of the interface.
    static ITERATOR_CELL_CLASS: EmbedderClass<DefaultIterator<Implementation>> = EmbedderClass::new("{interface.name} Iterator");

    impl DefaultIteratorClasses for Implementation {{
        const ITERATOR_CELL_CLASS: &'static EmbedderClass<DefaultIterator<Self>> = &ITERATOR_CELL_CLASS;

        fn iterator_class() -> &'static JSHostClass {{
            &super::wrapper_classes::{rust_wrapper_class_names(interface)[1]}
        }}
    }}

    /// Defines the properties of the iterator prototype object.
    pub(crate) fn initialize_iterator_prototype(vm: &Vm, realm: Gc<Realm>, prototype: Gc<Object>) {{
        define_operation(vm, realm, prototype, "next", web_native!(iterator_next::<Implementation>), 0);
        define_to_string_tag(vm, prototype, "{interface.name} Iterator");
    }}
"""
    )


def write_rust_async_iterator(out: TextIO, context: GenerationContext, interface: Interface) -> None:
    """The classes of the default asynchronous iterator objects of the interface, the steps of its asynchronous
    iterator prototype object, which the bindings runtime implements for every interface with an asynchronously
    iterable declaration, https://webidl.spec.whatwg.org/#es-asynchronous-iterator-prototype-object, and the steps of
    its asynchronous iteration methods, https://webidl.spec.whatwg.org/#es-asynchronous-iterable"""
    async_iterator = rust_members(interface).async_iterator
    assert async_iterator is not None
    define_return = ""
    if async_iterator.defines_return:
        define_return = (
            '        define_operation(vm, realm, prototype, "return", '
            "web_native!(async_iterator_return::<Implementation>), 1);\n"
        )
    out.write(
        f"""
    /// The class of the cells of the default asynchronous iterator objects of the interface.
    static ASYNC_ITERATOR_CELL_CLASS: EmbedderClass<DefaultAsyncIterator<Implementation>> = EmbedderClass::new("{interface.name} AsyncIterator");

    impl DefaultAsyncIteratorClasses for Implementation {{
        const HAS_PAIR_DECLARATION: bool = {"true" if async_iterator.is_pair else "false"};
        const ASYNC_ITERATOR_CELL_CLASS: &'static EmbedderClass<DefaultAsyncIterator<Self>> = &ASYNC_ITERATOR_CELL_CLASS;

        fn async_iterator_class() -> &'static JSHostClass {{
            &super::wrapper_classes::{rust_wrapper_class_names(interface)[2]}
        }}
    }}

    /// Defines the properties of the asynchronous iterator prototype object.
    pub(crate) fn initialize_async_iterator_prototype(vm: &Vm, realm: Gc<Realm>, prototype: Gc<Object>) {{
        define_to_string_tag(vm, prototype, "{interface.name} AsyncIterator");
        define_operation(vm, realm, prototype, "next", web_native!(async_iterator_next::<Implementation>), 0);
{define_return}    }}
"""
    )
    kinds = {"entries": ("key+value", "KeyValue"), "keys": ("key", "Key"), "values": ("value", "Value")}
    for name in async_iterator.function_names:
        kind, rust_kind = kinds[name]
        out.write(
            f"""
    /// The "{name}" method of the interface prototype object, https://webidl.spec.whatwg.org/#es-asynchronous-iterable
    fn async_{name}_function(vm: &Vm) -> ThrowCompletionOr<Value> {{
        // 1. Let jsValue be ? ToObject(this value).
        // 2. If jsValue is a platform object, then perform a security check, passing jsValue, "{name}", and "method".
        // 3. If jsValue does not implement definition, then throw a TypeError.
        let (implementation, cx) = this_implementation(vm, "{name}", SecurityCheckType::Method)?;

        // 4. Let idlArgs be the result of converting arguments for an asynchronous iterator method given arguments.
"""
        )
        write_parameter_conversions(
            out, f"the asynchronously iterable declaration of {interface.name}", async_iterator.parameters, context
        )
        arguments = "".join(f", {rust_local_name(parameter.name)}" for parameter in async_iterator.parameters)
        out.write(
            f"""
        // 5. Let iterator be a newly created default asynchronous iterator object for definition with jsValue as its
        //    target, "{kind}" as its kind, and is finished set to false.
        // 6. Run the asynchronous iterator initialization steps for definition with jsValue, iterator, and idlArgs, if
        //    any such steps exist.
        let state = cx.with_brand(|cx| Implementation::{async_iterator.method}(&implementation, cx{arguments}))
            .map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;

        // 7. Return iterator.
        Ok(cx.with_brand(|cx| create_default_async_iterator::<Implementation>(cx, state, AsyncIterationKind::{rust_kind})))
    }}
"""
        )


# The context of an attribute or an operation that is [NeedsCallerRealm], whose results are created in the current realm.
CALLER_REALM_CONTEXT = (
    '        let cx = CallContext::new(vm, vm.current_realm().expect("a native function runs in a realm"));\n'
)


def brands_member(interface: Interface, idl_types: List[IDLType], what: str, context: GenerationContext) -> bool:
    """Whether the bindings of a member whose implementation takes and returns values of the types brand those script
    values with the wrapper world of the call, see Libraries/LibWeb/Bindings/Rust/src/bindings/world.rs: a type is any,
    object or a promise type, and the interface brands_script_values()."""
    if not brands_script_values(interface.name, idl_types):
        return False
    check_branded_types_are_supported(idl_types, what, context)
    return any(is_branded_type(idl_type) or is_stored_collection_type(idl_type) for idl_type in idl_types)


def passes_stored_values(parameter: OperationParameter) -> bool:
    """Whether the bindings of a member that brands its script values pass the argument of the parameter as stored
    values, see stored_script_values(): a promise as a StoredPromise, as the implementation keeps it beyond the call,
    and a sequence of script values, see is_stored_collection_type(), or the script values of a variadic parameter as a
    list of StoredValue."""
    return (
        is_promise_type(parameter.type)
        or is_stored_collection_type(parameter.type)
        or (parameter.variadic and is_branded_type(parameter.type))
    )


# The promise that the bindings create for a [CreatesPromise] operation, as the implementation gets it: a stored promise,
# which converts the values that settle it for the world of the call.
STORED_PROMISE_ARGUMENT = "crate::bindings::world::StoredPromise::from(promise)"


def operation_value_types(operation: Operation) -> List[IDLType]:
    """The types of the values that the implementation of the operation takes and returns. The promise of a
    [CreatesPromise] operation is not among them: the bindings create it in the realm of the call."""
    types = [parameter.type for parameter in operation.parameters]
    if "CreatesPromise" not in operation.extended_attributes:
        types.append(operation.return_type)
    return types


def branded_arguments(parameters: List[Tuple[IDLType, str, bool]], what: str) -> List[Tuple[str, str]]:
    """The locals of the arguments of the types any and object, with the expression that brands each, of the parameters
    given as their types, their locals, and whether they are optional without a default value."""
    arguments = []
    for idl_type, local, optional in parameters:
        if not is_branded_type(idl_type) or is_promise_type(idl_type):
            continue
        if idl_type.name == "any":
            function = "argument_unchecked"
        elif idl_type.name == "object":
            function = "object_argument_unchecked"
        else:
            raise UnsupportedByRustBindings(
                f"{what} takes a value of the type {idl_type}, which the Rust bindings do not brand yet"
            )
        # NB: The value of an optional or a nullable parameter is an Option of the value, and that of an optional
        #     nullable parameter an Option of an Option.
        layers = int(optional) + int(idl_type.nullable)
        branding = f"unsafe {{ cx.{function}({'value' if layers else local}) }}"
        for layer in range(layers):
            branding = f"{'value' if layer < layers - 1 else local}.map(|value| {branding})"
        arguments.append((local, branding))
    return arguments


def call_with_branded_context(call: str) -> str:
    """The call of an implementation that takes no script values, which passes the context as `&cx`, made with a
    context whose values are branded with the wrapper world of the call, as every implementation takes one."""
    return f"cx.with_brand(|cx| {call.replace('&cx', 'cx', 1)})"


def with_branded_call_context(steps: str, branded_arguments: List[Tuple[str, str]]) -> str:
    """The steps, which end in the result of the native function, run with a context whose values are branded with the
    wrapper world of the call, which they name `cx`. The arguments are the locals of the script values that script
    passed to the call, with the expressions that brand them."""
    brandings = "".join(f"            let {local} = {branding};\n" for local, branding in branded_arguments)
    if brandings:
        brandings = "            // SAFETY: Script passes values of the world of the realm of the call.\n" + brandings
    return f"""        cx.with_brand(|cx| {{
{brandings}{textwrap.indent(steps, "    ")}        }})
"""


RUST_BINDINGS_IMPORTS = """    #![allow(unused_imports)]

    use core::ffi::c_void;

    use ak::{Utf16FlyString, Utf16String};
    use libjs_rust::api::{
        ArrayBuffer, DataView, EmbedderClass, ErrorKind, ErrorType, FunctionObject, Gc, JSHostClass, MarkedVec,
        Object, PropertyKey, RawNativeFunctionPointer, RawNativeFunctionResult, Realm, ShouldThrowExceptions, ThrowCompletionOr, TypedArrayBase, TypedArrayKind, Value, Vm,
        is_host_instance_of, raw_native,
    };
    use crate::bindings::world_boundary::web_native;

    use crate::bindings::conversions::{
        ArrayBufferView, BufferSource, BufferSourceRules, ByteString, CppInterface, EmptyDictionary, FromJs, ToJs, UsvString,
        frozen_array_to_js, implements_cpp_interface, iterator_method, record_from_js, record_to_js, rooted_sequence_to_js,
        sequence_from_js, sequence_to_js, to_array_buffer_view, to_boolean, to_buffer_source, to_byte_string, to_cpp_interface,
        to_cpp_interface_in_union, to_dom_string,
        to_dom_string_treating_null_as_empty, to_double, to_float, to_long, to_long_enforcing_range, to_long_long,
        to_long_long_clamping, to_long_long_enforcing_range, to_object, to_octet, to_octet_enforcing_range, to_promise, to_shared_array_buffer, to_short, to_typed_array,
        to_unrestricted_double, to_unrestricted_float, to_unsigned_long, to_unsigned_long_clamping, to_unsigned_short,
        to_unsigned_short_clamping,
        to_unsigned_long_enforcing_range,
        to_unsigned_long_long, to_unsigned_long_long_enforcing_range, to_usv_string, to_window_proxy,
        window_proxy_cell, window_proxy_from_object, window_proxy_to_js,
    };
    use crate::bindings::interface::{
        Inherits, Interface, Ref, Wrapped, cell_class, construct_arguments, construct_cpp_wrapper, construct_wrapper, create_dictionary_object,
        define_attribute, define_cached_attribute, define_constants, define_direct_getter_attribute,
        rust_direct_getter,
        define_indexed_properties_iterator, define_unforgeable_operation,
        define_interface_object_properties, define_operation, define_to_string_tag, define_unimplemented_property,
        define_value_iterator_properties, entry_point_arguments, implementation_if, implementation_of,
        navigator_compatibility_mode_is, NavigatorCompatibilityMode, SecurityCheckType, prototype_from_new_target, realm_exposes_experimental_member, realm_is_secure_context,
        realm_is_window, set_dictionary_member, set_interface_prototype_object_prototype, this_cpp_object, this_object,
        this_object_of_host_class,
        to_interface, wrapper_entry_point_arguments,
    };
    use crate::bindings::async_iterable::{
        AsyncIterable, AsyncIterationKind, DefaultAsyncIterator, DefaultAsyncIteratorClasses, async_iterator_next,
        async_iterator_return, create_default_async_iterator, define_async_iterator_properties,
        define_pair_async_iterator_properties,
    };
    use crate::bindings::iterable::{
        DefaultIterator, DefaultIteratorClasses, define_pair_iterator_properties, entries, for_each, iterator_next, keys,
        values,
    };
    use crate::bindings::callback::{CallbackFunction, CallbackInterface, CallbackInterfaceObject, PromiseCallbackFunction};
    use crate::bindings::dom_event_target::{
        DomEventTarget, WindowOrRemoteWindow, this_event_target, this_global_scope, this_window,
        this_window_or_remote_window,
    };
    use libweb_rust::dom::event_target::{
        EVENT_TARGET_IS_DEDICATED_WORKER_GLOBAL_SCOPE, EVENT_TARGET_IS_SERVICE_WORKER_GLOBAL_SCOPE,
        EVENT_TARGET_IS_SHARED_WORKER_GLOBAL_SCOPE, EVENT_TARGET_IS_WORKER_GLOBAL_SCOPE,
    };
    use crate::bindings::dom_node::{DomNode, this_node_of_class, to_dom_node};
    use crate::bindings::location::{LocationReceiver, SecurityCheck, this_location};
    use crate::bindings::event_target::{event_handler_attribute, set_event_handler_attribute};
    use crate::bindings::global_object::{
        is_dedicated_worker_global_scope, window_or_worker_global_scope_from_global_object,
    };
    use crate::bindings::promise::{WebIdlPromise, create_rejected_promise};
    use crate::bindings::reflection::define_reflected_attribute;
    use crate::bindings::{CallContext, WebIdlResult, with_custom_element_reactions};
    use libweb_rust::dom::node_class::{NodeClassId, node_classes};
"""


def write_rust_operation_set(
    out: TextIO,
    context: GenerationContext,
    interface: Interface,
    operation_set: RustOperationSet,
    write_steps: Callable[[TextIO, GenerationContext, Interface, str, str, RustOperation], None],
) -> None:
    """The native function of an operation, which `write_steps` writes for one overload, and which chooses between the
    overloads of an overloaded operation."""
    name = operation_set.name
    if len(operation_set.overloads) == 1:
        write_steps(out, context, interface, name, operation_set.function, operation_set.overloads[0])
        return
    for overload in operation_set.overloads:
        write_steps(out, context, interface, name, overload.steps_function, overload)
    returns_promise = operation_set.overloads[0].operation.return_type_is_promise()
    resolution = operation_set.function
    if returns_promise:
        resolution = f"{operation_set.function.removesuffix('_function')}_overload_resolution"
    with ExitStack() as stack:
        if all(has_cpp_steps(overload.operation) for overload in operation_set.overloads):
            stack.enter_context(cpp_steps_types())
        write_operation_overload_resolution(
            out,
            context,
            interface,
            name,
            resolution,
            [overload.operation for overload in operation_set.overloads],
            [overload.steps_function for overload in operation_set.overloads],
        )
    if returns_promise:
        out.write(
            f"""
    fn {operation_set.function}(vm: &Vm) -> ThrowCompletionOr<Value> {{
        // An exception that the overload resolution of an operation with a promise type throws rejects a new promise,
        // https://webidl.spec.whatwg.org/#dfn-create-operation-function
        {resolution}(vm).or_else(|throw| {{
            let realm = vm.current_realm().expect("a native function runs in a realm");
            Ok(Value::from_object(create_rejected_promise(vm, realm, throw.value()).promise()))
        }})
    }}
"""
        )


def this_function(
    interface: Interface, identifier: str, type_: SecurityCheckType, converts_arguments: bool = True
) -> str:
    """The function of the module of an interface that checks the this value of a member: a member of Window that
    cross-origin access allows also runs on the RemoteWindow that stands for a Window hosted by another process, and a
    member of Location that converts no arguments leaves the security check to the C++ steps it calls, which perform
    it first."""
    if window_member_is_cross_origin_accessible(interface, identifier, type_):
        return "this_cross_origin_implementation"
    if interface.name == "Location" and not converts_arguments:
        return "this_implementation_deferring_the_security_check"
    return "this_implementation"


def write_rust_attributes(
    out: TextIO,
    context: GenerationContext,
    interface: Interface,
    attributes: List[RustAttribute],
    implementation_is_rust_interface: bool = True,
) -> None:
    """The native functions of the getters and the setters of the attributes."""
    for attribute in attributes:
        name = attribute.attribute.name
        if attribute.event_type is not None:
            write_rust_event_handler_attribute(out, attribute)
            continue
        conversion = (
            "Ok(result)"
            if attribute.returns_js_value
            else rust_to_js_value(attribute.attribute.type, "result", "&cx", context, f"{interface.name}.{name}")
        )
        if has_cpp_steps(attribute.attribute):
            conversion = rust_cpp_steps_result(
                attribute.attribute.type,
                attribute.attribute.extended_attributes,
                "result",
                context,
                caller_realm="NeedsCallerRealm" in attribute.attribute.extended_attributes,
                is_attribute=True,
            )
        call = f"Implementation::{attribute.getter_method}(&implementation, &cx)"
        if has_cpp_steps(attribute.attribute):
            call = rust_cpp_steps_call(
                context.interfaces[interface.name],
                context,
                key_of_member("getter", attribute.attribute),
                [],
                f"{interface.name}.{name}",
            )
        if attribute.attribute.inherit:
            call = inherited_attribute_getter_call(context, interface, attribute)
        if is_cpp_getter(attribute.attribute):
            call = cpp_getter_call(context, interface, attribute)
        this_check = f'{this_function(interface, name, "getter", converts_arguments=False)}(vm, "{name}", SecurityCheckType::Getter)?'
        if is_promise_type(attribute.attribute.type) and not attribute.attribute.type.nullable:
            # https://webidl.spec.whatwg.org/#dfn-attribute-getter
            this_check = f"""match this_implementation(vm, "{name}", SecurityCheckType::Getter) {{
            Ok(this) => this,
            // If the attribute's type is a promise type, a this value that does not implement the interface rejects
            // a new promise.
            Err(throw) => {{
                let realm = vm.current_realm().expect("a native function runs in a realm");
                return Ok(Value::from_object(create_rejected_promise(vm, realm, throw.value()).promise()));
            }}
        }}"""
        receiver = "(implementation, cx)"
        caller_realm_context = ""
        # NB: The C++ steps of a [RustBindings] member find the current realm themselves.
        if "NeedsCallerRealm" in attribute.attribute.extended_attributes and not has_cpp_steps(attribute.attribute):
            receiver = "(implementation, _)"
            caller_realm_context = CALLER_REALM_CONTEXT
        steps = f"""        let result = {call}
            .map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;
        {conversion}
"""
        if not has_cpp_steps(attribute.attribute) and not is_cpp_getter(attribute.attribute):
            # NB: The implementation takes a branded context, which its result may need until it is converted.
            unbranded_conversion = (
                "Ok(result)"
                if attribute.returns_js_value
                else rust_to_js_value(attribute.attribute.type, "result", "cx", context, f"{interface.name}.{name}")
            )
            steps = with_branded_call_context(
                f"""        let result = {call.replace("&cx", "cx", 1)}
            .map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;
        {unbranded_conversion}
""",
                [],
            )
        if (
            not has_cpp_steps(attribute.attribute)
            and not is_cpp_getter(attribute.attribute)
            and not attribute.attribute.inherit
            and brands_member(interface, [attribute.attribute.type], f"{interface.name}.{name}", context)
        ):
            if not attribute.returns_js_value and is_stored_collection_type(attribute.attribute.type):
                # NB: The stored values convert for the world of the call.
                conversion = rust_to_js_value(
                    attribute.attribute.type, "result", "cx", context, f"{interface.name}.{name}"
                )
            else:
                conversion = "Ok(cx.return_value(result))"
            steps = with_branded_call_context(
                f"""        let result = {call.replace("&cx", "cx")}
            .map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;
        {conversion}
""",
                [],
            )
        out.write(
            f"""
    pub(super) fn {attribute.getter_function}(vm: &Vm) -> ThrowCompletionOr<Value> {{
        let {receiver} = {this_check};
{caller_realm_context}{steps}    }}
"""
        )
        if attribute.setter_method is not None:
            write_rust_attribute_setter(out, context, interface, attribute)
        elif attribute.put_forwards is not None:
            write_rust_put_forwards_setter(out, interface, attribute, implementation_is_rust_interface)
        elif attribute.is_replaceable:
            write_rust_replaceable_setter(out, attribute, implementation_is_rust_interface)
        elif attribute.is_legacy_lenient_setter:
            write_rust_legacy_lenient_setter(out, attribute, implementation_is_rust_interface)


def cpp_getter_call(context: GenerationContext, interface: Interface, attribute: RustAttribute) -> str:
    """The call of a [CppGetter] getter, which gets the object that the attribute's C++ getter returns through the
    export of the C++ bindings, see is_cpp_getter()."""
    attribute_type = attribute.attribute.type
    type_interface = context.interfaces.get(attribute_type.name)
    # NB: The bindings write the members of an interface implemented in C++ from the interface with only its Rust
    #     members, which inherits from nothing.
    interface = context.interfaces[interface.name]
    if node_class_name(interface, context) is None or type_interface is None or type_interface.is_namespace:
        raise UnsupportedByRustBindings(
            f"{interface.path}: {interface.name}.{attribute.attribute.name} is [CppGetter], which only an attribute of "
            "a node interface whose type is an interface can be"
        )
    if is_implemented_in_rust(type_interface):
        # SAFETY: See below.
        object = f"crate::bindings::interface::cell_from_abi::<{rust_interface_path(type_interface)}>(cell)"
        object = f"core::ptr::NonNull::new(cell).map(|_| unsafe {{ {object} }})"
    elif node_class_name(type_interface, context) is not None:
        object = (
            "core::ptr::NonNull::new(cell).map(|cell| unsafe { "
            "crate::bindings::dom_node::DomNode::from_cell(cell.cast().as_ref()) })"
        )
    else:
        object = "cx.with_brand(|cx| unsafe { crate::bindings::dom_node::wrapped_cpp_object(cx, cell) })"
    if not attribute_type.nullable:
        object = f'{object}.expect("the C++ getter returns an object")'
    # NB: The number of the attribute among the [CppGetter] attributes of the interface, which the export switches on.
    number = [other.name for other in cpp_getter_attributes(interface)].index(attribute.attribute.name)
    export = cpp_getter_export(interface)
    return f"""{{
            unsafe extern "C" {{
                fn {export}(node: *mut core::ffi::c_void, attribute: u8) -> *mut core::ffi::c_void;
            }}
            // SAFETY: The node is a live node of the interface, and LibWeb returns null or the start of the live cell of
            //         the object that the C++ getter returns, of the attribute's type, which the node keeps alive.
            let cell = unsafe {{ {export}(implementation.as_ptr(), {number}) }};
            #[allow(unused_unsafe)]
            crate::bindings::WebIdlResult::Ok({object})
        }}"""


def write_rust_interface(
    out: TextIO, context: GenerationContext, module: Module, interface: Interface, interface_name_value: int
) -> None:
    implementation = rust_interface_path(interface)
    members = rust_members(interface)
    parent = context.interfaces.get(interface.parent_name)
    if parent is None:
        inherited_interface_name = "None"
    elif is_implemented_in_rust(parent):
        inherited_interface_name = f"Some(super::{rust_module_name(parent)}::INTERFACE_NAME)"
    else:
        inherited_interface_name = f"Some({cpp_interface_name_constant(parent)})"
    unforgeable_members_interface = unforgeable_members_interface_name(interface, context)
    unforgeable_members_interface = (
        f"Some({unforgeable_members_interface})" if unforgeable_members_interface is not None else "None"
    )
    method_documentation = "".join(
        f"/// - `{signature}`\n" for signature in implementation_method_signatures(context, interface, members)
    )
    out.write(
        f"""
/// The bindings of {interface.name}, which call these methods of its implementation, {implementation}:
{method_documentation}pub(crate) mod {rust_module_name(interface)} {{
{RUST_BINDINGS_IMPORTS}
    use {implementation} as Implementation;

    /// Web::Bindings::InterfaceName::{interface.name}.
    pub(crate) const INTERFACE_NAME: u16 = {interface_name_value};

    /// The class of the cells of the objects of the interface.
    static CELL_CLASS: EmbedderClass<Wrapped<Implementation>> = cell_class("{interface.name}");

    impl Interface for Implementation {{
        const CELL_CLASS: &'static EmbedderClass<Wrapped<Self>> = &CELL_CLASS;
        const INTERFACE_NAME: u16 = INTERFACE_NAME;
        const NAME: &'static str = "{interface.namespaced_name}";
        const UNFORGEABLE_MEMBERS_INTERFACE: Option<u16> = {unforgeable_members_interface};

        fn wrapper_class() -> &'static JSHostClass {{
            &{wrapper_class_path(interface)}
        }}
    }}

"""
    )
    if is_event_interface(interface, context):
        write_event_interface(out, context, interface)
    write_this_implementation(out, context, interface)

    defined_property_names: List[str] = []
    recorded_unimplemented_names: List[str] = []

    if members.constants:
        constants = "".join(f'        ("{constant.name}", {constant.value}.0),\n' for constant in members.constants)
        out.write(
            f"""
    /// The constants of the interface, which its interface object and its interface prototype object both have.
    static CONSTANTS: [(&str, f64); {len(members.constants)}] = [
{constants}    ];
"""
        )

    write_rust_attributes(out, context, interface, members.attributes)

    if interface.name == "CSSStyleProperties":
        write_css_property_accessors(out)

    for operation_set in members.operation_sets:
        if len(operation_set.overloads) == 1 and operation_set.overloads[0].is_default_to_json:
            write_default_to_json(out, context, interface, operation_set.function)
            continue
        write_rust_operation_set(out, context, interface, operation_set, write_rust_operation)

    if members.stringifier is not None:
        write_rust_stringifier(out, members.stringifier.function, members.stringifier.method)

    if members.indexed_property_getter is not None:
        getter = members.indexed_property_getter.operation
        if getter.operation.name:
            getter_set = RustOperationSet(getter.operation.name, [getter])
            write_rust_operation(out, context, interface, getter_set.name, getter_set.function, getter)
        write_rust_item_value(out, context, interface, members.indexed_property_getter)

    if members.indexed_property_setter is not None:
        write_rust_indexed_property_setter(out, context, interface, members.indexed_property_setter)

    if members.named_properties is not None:
        write_rust_named_properties(out, context, interface, members.named_properties)

    if members.pair_iterator is not None:
        write_rust_pair_iterator(out, interface)

    write_rust_collection_declaration(out, context, interface, members)

    if members.async_iterator is not None:
        write_rust_async_iterator(out, context, interface)

    for attribute in members.static_attributes:
        write_rust_static_attribute_getter(out, context, interface, attribute)

    for operation_set in members.static_operation_sets:
        write_rust_operation_set(out, context, interface, operation_set, write_rust_static_operation)

    if has_unforgeable_members(interface):
        definitions = [
            rust_attribute_definition(interface, attribute, context)
            for attribute in members.attributes
            if "LegacyUnforgeable" in attribute.attribute.extended_attributes
        ]
        definitions.extend(
            rust_operation_definition(interface, operation_set, context)
            for operation_set in members.operation_sets
            if operation_set.is_unforgeable
        )
        if members.stringifier is not None and members.stringifier.is_unforgeable:
            definitions.append(rust_stringifier_definition(members.stringifier))
        out.write(
            """
    pub(crate) fn define_unforgeable_members(vm: &Vm, realm: Gc<Realm>, prototype: Gc<Object>) {
"""
        )
        out.writelines(f"        {definition}\n" for definition in definitions)
        out.write("    }\n")

    if interface.name == "DOMException":
        # https://webidl.spec.whatwg.org/#js-DOMException-specialness
        # Object.getPrototypeOf(DOMException.prototype) === Error.prototype
        prototype_definition = "prototype.set_prototype(vm, Some(realm.intrinsics().error_prototype(vm)));"
    else:
        prototype_definition = (
            f"set_interface_prototype_object_prototype(vm, realm, prototype, {inherited_interface_name});"
        )
    out.write(
        f"""
    /// Defines the properties of the interface prototype object.
    pub(crate) fn initialize_prototype(vm: &Vm, realm: Gc<Realm>, prototype: Gc<Object>) {{
        {prototype_definition}
"""
    )
    # NB: The properties are defined in the order of the C++ bindings: the attributes, the operations, the operations
    #     that are not implemented, then the constants.
    for attribute in members.attributes_in_order:
        if isinstance(attribute, str):
            out.write(f'        define_unimplemented_property(vm, prototype, "{attribute}");\n')
            recorded_unimplemented_names.append(attribute)
            continue
        if "LegacyUnforgeable" in attribute.attribute.extended_attributes:
            continue
        name = attribute.attribute.name
        if isinstance(attribute, RustReflectedAttribute):
            if not is_reflected_in_rust(interface, attribute.attribute, context):
                raise UnsupportedByRustBindings(
                    f"{interface.path}: {interface.name}.{name} reflects a content attribute, which the Rust bindings "
                    "do not handle for it"
                )
            number = reflected_attribute_number(interface, attribute.attribute, context)
            out.write(f"        define_reflected_attribute(vm, realm, prototype, {number});\n")
            defined_property_names.append(name)
            continue
        is_secure_context_only = "SecureContext" in attribute.attribute.extended_attributes
        experimental_name = experimental_member_name(interface, name, attribute.attribute.extended_attributes)
        out.write(
            member_exposure_definition(
                rust_attribute_definition(interface, attribute, context),
                secure_context_only=is_secure_context_only,
                exposure_condition=attribute.exposure_condition,
                experimental_name=experimental_name,
            )
        )
        defined_property_names.append(name)
    if interface.name == "CSSStyleProperties":
        out.write(
            "        Implementation::define_property_accessors(vm, realm, prototype, property_getter, property_setter);\n"
        )
    for operation_set in members.operation_sets:
        if operation_set.is_unforgeable:
            continue
        name = operation_set.name
        out.write(
            member_exposure_definition(
                rust_operation_definition(interface, operation_set, context),
                secure_context_only=operation_set.is_secure_context_only,
                exposure_condition=operation_set.exposure_condition,
                experimental_name=experimental_member_name(
                    interface, operation_set.name, operation_set.overloads[0].operation.extended_attributes
                ),
            )
        )
        defined_property_names.append(name)
    for name in members.unimplemented_operation_names:
        out.write(f'        define_unimplemented_property(vm, prototype, "{name}");\n')
        recorded_unimplemented_names.append(name)
    if members.stringifier is not None and not members.stringifier.is_unforgeable:
        definition = rust_stringifier_definition(members.stringifier)
        out.write(member_exposure_definition(definition, exposure_condition=members.stringifier.exposure_condition))
        defined_property_names.append("toString")
    if members.indexed_property_getter is not None:
        getter = members.indexed_property_getter.operation
        if getter.operation.name:
            getter_set = RustOperationSet(getter.operation.name, [getter])
            out.write(
                f'        define_operation(vm, realm, prototype, "{getter_set.name}", web_native!({getter_set.function}), '
                f"{getter_set.length});\n"
            )
            defined_property_names.append(getter_set.name)
        out.write("        define_indexed_properties_iterator(vm, realm, prototype);\n")
        if members.indexed_property_getter.has_value_iterator:
            out.write("        define_value_iterator_properties(vm, realm, prototype);\n")
    if members.pair_iterator is not None:
        out.write(
            """        define_pair_iterator_properties(
            vm,
            realm,
            prototype,
            web_native!(entries::<Implementation>),
            web_native!(for_each::<Implementation>),
            web_native!(keys::<Implementation>),
            web_native!(values::<Implementation>),
        );
"""
        )
        defined_property_names.extend(members.pair_iterator.function_names)
    write_rust_collection_properties(out, members, defined_property_names)
    if members.async_iterator is not None:
        define = (
            "define_pair_async_iterator_properties"
            if members.async_iterator.is_pair
            else "define_async_iterator_properties"
        )
        functions = "".join(
            f"            web_native!(async_{name}_function),\n" for name in members.async_iterator.function_names
        )
        out.write(
            f"""        {define}(
            vm,
            realm,
            prototype,
{functions}            {members.async_iterator.length},
        );
"""
        )
        defined_property_names.extend(members.async_iterator.function_names)
    if members.constants:
        out.write("        define_constants(vm, prototype, &CONSTANTS);\n")
        defined_property_names.extend(constant.name for constant in members.constants)
    # NB: A member that rust_members() accepts and nothing above defines would be missing from the prototype without
    #     any error, so the two are compared.
    assert defined_property_names == members.property_names(), (
        f"{interface.name}: the bindings define {defined_property_names}, its members are {members.property_names()}"
    )
    assert recorded_unimplemented_names == members.unimplemented_property_names()
    out.write(
        f"""        define_to_string_tag(vm, prototype, "{interface.namespaced_name}");
    }}

    /// Defines the properties of the interface object.
    pub(crate) fn initialize_constructor(vm: &Vm, realm: Gc<Realm>, constructor: Gc<Object>) {{
        define_interface_object_properties(vm, realm, constructor, "{interface.name}", {members.constructor_length}, INTERFACE_NAME, {inherited_interface_name});
"""
    )
    if members.constants:
        out.write("        define_constants(vm, constructor, &CONSTANTS);\n")
    for attribute in members.static_attributes:
        definition = (
            f'define_attribute(vm, realm, constructor, "{attribute.attribute.name}", '
            f"web_native!({attribute.getter_function}), None);"
        )
        out.write(
            member_exposure_definition(
                definition,
                secure_context_only="SecureContext" in attribute.attribute.extended_attributes,
                exposure_condition=attribute.exposure_condition,
                experimental_name=experimental_member_name(
                    interface, attribute.attribute.name, attribute.attribute.extended_attributes
                ),
            )
        )
    for operation_set in members.static_operation_sets:
        name = operation_set.name
        definition = (
            f'define_operation(vm, realm, constructor, "{name}", web_native!({operation_set.function}), '
            f"{operation_set.length});"
        )
        out.write(
            member_exposure_definition(
                definition,
                secure_context_only=operation_set.is_secure_context_only,
                exposure_condition=operation_set.exposure_condition,
                experimental_name=experimental_member_name(
                    interface, operation_set.name, operation_set.overloads[0].operation.extended_attributes
                ),
            )
        )
    out.write("    }\n")

    for constructor in members.constructors:
        write_rust_constructor(out, context, interface, constructor)
    if len(members.constructors) > 1:
        steps_functions = [constructor.steps_function for constructor in members.constructors]
        write_constructor_overload_resolution(out, context, interface, steps_functions)
    if members.constructors:
        out.write(
            """
    /// The [[Construct]] steps of the interface object.
    ///
    /// # Safety
    ///
    /// The pointers must be the interface object and the new target of a construction.
    pub(crate) unsafe extern "C" fn interface_object_construct_steps(
        _constructor: *mut c_void,
        new_target: *mut c_void,
    ) -> RawNativeFunctionResult {
        // SAFETY: The caller passes the new target.
        let (vm, new_target) = unsafe { construct_arguments(new_target) };
        RawNativeFunctionResult::from_completion(construct(vm, new_target))
    }
"""
        )
    out.write("}\n")


def namespace_function_signatures(context: GenerationContext, interface: Interface, members: RustMembers) -> List[str]:
    """The functions the implementation of the namespace defines, which the bindings call."""
    signatures = []
    for attribute in members.attributes:
        what = f"{interface.name}.{attribute.attribute.name}"
        if brands_member(interface, [attribute.attribute.type], what, context):
            raise UnsupportedByRustBindings(
                f"{what} returns script values, which the Rust bindings do not brand for an attribute of a namespace "
                "yet"
            )
        result_type = (
            "Value"
            if attribute.returns_js_value
            else rust_type(attribute.attribute.type, context, what, is_result=True)
        )
        signatures.append(f"fn {attribute.getter_method}(cx: &BrandedCallContext<'_>) -> WebIdlResult<{result_type}>")
    for operation_set in members.operation_sets:
        for overload in operation_set.overloads:
            operation = overload.operation
            what = f"{interface.name}.{operation_set.name}()"
            branded = not has_cpp_steps(operation) and brands_member(
                interface, operation_value_types(operation), what, context
            )
            parameters = implementation_parameter_list(context, what, operation.parameters, branded)
            receiver = "<'w>(cx: &mut BrandedCallContext<'w>" if branded else "(cx: &BrandedCallContext<'_>"
            result_type = (
                branded_rust_type(operation.return_type, context, what, is_result=True)
                if branded
                else rust_type(operation.return_type, context, what, is_result=True)
            )
            signatures.append(f"fn {overload.method}{receiver}{parameters}) -> WebIdlResult<{result_type}>")
    if "WithInitializer" in interface.extended_attributes:
        signatures.append("fn initialize(cx: &BrandedCallContext<'_>, namespace_object: Gc<Object>)")
    return signatures


# https://webidl.spec.whatwg.org/#namespace-object
def write_rust_namespace(out: TextIO, context: GenerationContext, interface: Interface) -> None:
    """The bindings of a namespace, whose attributes and operations run in the current realm, as static operations
    do."""
    implementation = rust_interface_path(interface)
    members = rust_members(interface)
    if members.attributes_in_order != members.attributes or members.unimplemented_operation_names:
        raise UnsupportedByRustBindings(
            f"{interface.path}: the namespace {interface.name} has members marked [FIXME], which the Rust bindings do "
            "not record on a namespace object yet"
        )
    if members.constants:
        raise UnsupportedByRustBindings(
            f"{interface.path}: the namespace {interface.name} has constants, which the Rust bindings do not handle yet"
        )
    for attribute in members.attributes:
        if attribute.setter_method is not None:
            raise UnsupportedByRustBindings(
                f"{interface.path}: the attribute {attribute.attribute.name} of the namespace {interface.name} is not "
                "read only, which the Rust bindings do not handle yet"
            )
    function_documentation = "".join(
        f"/// - `{signature}`\n" for signature in namespace_function_signatures(context, interface, members)
    )
    out.write(
        f"""
/// The bindings of the namespace {interface.name}, which call these functions of its implementation, {implementation}:
{function_documentation}pub(crate) mod {rust_module_name(interface)} {{
{RUST_BINDINGS_IMPORTS}
    use {implementation} as Implementation;
"""
    )
    for attribute in members.attributes:
        what = f"{interface.name}.{attribute.attribute.name}"
        conversion = (
            "Ok(result)"
            if attribute.returns_js_value
            else rust_to_js_value(attribute.attribute.type, "result", "&cx", context, what)
        )
        out.write(
            f"""
    fn {attribute.getter_function}(vm: &Vm) -> ThrowCompletionOr<Value> {{
        let cx = CallContext::new(vm, vm.current_realm().expect("a native function runs in a realm"));
        let result = cx.with_brand(|cx| Implementation::{attribute.getter_method}(cx))
            .map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;
        {conversion}
    }}
"""
        )
    for operation_set in members.operation_sets:
        write_rust_operation_set(out, context, interface, operation_set, write_rust_static_operation)

    out.write(
        f"""
    /// Defines the properties of the namespace object.
    pub(crate) fn initialize_namespace(vm: &Vm, realm: Gc<Realm>, object: Gc<Object>) {{
        // The class string of a namespace object is the namespace's identifier.
        define_to_string_tag(vm, object, "{interface.name}");
"""
    )
    for attribute in members.attributes:
        definition = (
            f'define_attribute(vm, realm, object, "{attribute.attribute.name}", '
            f"web_native!({attribute.getter_function}), None);"
        )
        out.write(
            member_exposure_definition(
                definition,
                secure_context_only="SecureContext" in attribute.attribute.extended_attributes,
                exposure_condition=attribute.exposure_condition,
                experimental_name=experimental_member_name(
                    interface, attribute.attribute.name, attribute.attribute.extended_attributes
                ),
            )
        )
    for operation_set in members.operation_sets:
        definition = (
            f'define_operation(vm, realm, object, "{operation_set.name}", web_native!({operation_set.function}), '
            f"{operation_set.length});"
        )
        out.write(
            member_exposure_definition(
                definition,
                secure_context_only=operation_set.is_secure_context_only,
                exposure_condition=operation_set.exposure_condition,
                experimental_name=experimental_member_name(
                    interface, operation_set.name, operation_set.overloads[0].operation.extended_attributes
                ),
            )
        )
    if "WithInitializer" in interface.extended_attributes:
        out.write("        CallContext::new(vm, realm).with_brand(|cx| Implementation::initialize(cx, object));\n")
    out.write("    }\n}\n")


def member_exposure_definition(
    definition: str,
    *,
    secure_context_only: bool = False,
    exposure_condition: Optional[str] = None,
    experimental_name: Optional[str] = None,
) -> str:
    """Defines a member on the interface or prototype object when it is exposed in the realm."""
    conditions = []
    if secure_context_only:
        conditions.append("realm_is_secure_context(realm)")
    if exposure_condition is not None:
        conditions.append(exposure_condition)
    if experimental_name is not None:
        conditions.append(f'realm_exposes_experimental_member(realm, "{experimental_name}")')
    if not conditions:
        return f"        {definition}\n"
    return f"""        if {" && ".join(conditions)} {{
            {definition}
        }}
"""


def write_default_to_json(out: TextIO, context: GenerationContext, interface: Interface, function: str) -> None:
    """The native function of a [Default] toJSON operation, which runs the default toJSON steps, in the order of the C++
    bindings, https://webidl.spec.whatwg.org/#default-tojson-steps"""
    values = StringIO()
    # NB: The inheritance stack of the interface has the interface on top and the one it inherits from at the bottom,
    #     and collecting the attribute values of the stack pops it, https://webidl.spec.whatwg.org/#collect-attribute-values-of-an-inheritance-stack
    #     so the attributes of the interfaces that others inherit from are collected first.
    for interface_in_chain in reversed(context.inheritance_stack(interface)):
        if not any(operation_is_default_to_json(operation) for operation in interface_in_chain.regular_operations):
            continue
        if not is_implemented_in_rust(interface_in_chain):
            raise UnsupportedByRustBindings(
                f"{interface.path}: {interface.name} inherits a [Default] toJSON() from {interface_in_chain.name}, "
                "which is not implemented in Rust"
            )
        module = "" if interface_in_chain.name == interface.name else f"super::{rust_module_name(interface_in_chain)}::"
        for attribute in rust_members(interface_in_chain).attributes:
            if not idl_type_is_json_type(attribute.attribute.type, context):
                continue
            # NB: Only the attributes that are exposed in the realm are collected.
            definition = (
                f"let value = {module}{attribute.getter_function}(vm)?; "
                f"set_dictionary_member(cx, result, {rust_property_key(attribute.attribute.name)}, value)?;"
            )
            values.write(
                member_exposure_definition(
                    definition,
                    secure_context_only="SecureContext" in attribute.attribute.extended_attributes,
                    exposure_condition=attribute.exposure_condition,
                    experimental_name=experimental_member_name(
                        interface_in_chain, attribute.attribute.name, attribute.attribute.extended_attributes
                    ),
                )
            )
    out.write(
        f"""
    fn {function}(vm: &Vm) -> ThrowCompletionOr<Value> {{
        this_implementation(vm, "toJSON", SecurityCheckType::Method)?;
        let realm = vm.current_realm().expect("a native function runs in a realm");
        CallContext::new(vm, realm).with_brand(|cx| {{
            // 4. Let result be OrdinaryObjectCreate(%Object.prototype%).
            let result = create_dictionary_object(cx);
            // 5. For each key → value of map:
{values.getvalue()}            // 6. Return result.
            Ok(Value::from_object(result))
        }})
    }}
"""
    )


def cpp_ancestor_with_indexed_properties(interface: Interface, context: GenerationContext) -> Optional[Interface]:
    """The nearest ancestor implemented in C++ that declares an indexed property getter."""
    ancestor = cpp_ancestor(interface, context)
    while ancestor is not None:
        if ancestor.indexed_property_getter is not None:
            return ancestor
        ancestor = context.interfaces.get(ancestor.parent_name)
    return None


def rust_interface_with_indexed_properties(interface: Interface, context: GenerationContext) -> Optional[Interface]:
    """The interface implemented in Rust that defines the indexed properties of the interface: itself or the closest
    ancestor implemented in Rust that has them, if any."""
    candidate: Optional[Interface] = interface
    while candidate is not None and is_implemented_in_rust(candidate):
        if rust_members(candidate).indexed_property_getter is not None:
            return candidate
        candidate = context.interfaces.get(candidate.parent_name)
    return None


def rust_interface_with_named_properties(interface: Interface, context: GenerationContext) -> Optional[Interface]:
    """The interface implemented in Rust that defines the named properties of the interface: itself or the closest
    ancestor implemented in Rust that has them, if any."""
    candidate: Optional[Interface] = interface
    while candidate is not None and is_implemented_in_rust(candidate):
        if rust_members(candidate).named_properties is not None:
            return candidate
        candidate = context.interfaces.get(candidate.parent_name)
    return None


def item_value_entry_point(interface: Interface) -> str:
    return rust_entry_point_name(interface, "item_value")


def named_item_value_entry_point(interface: Interface) -> str:
    return rust_entry_point_name(interface, "named_item_value")


def supported_property_names_entry_point(interface: Interface) -> str:
    return rust_entry_point_name(interface, "supported_property_names")


def is_supported_property_name_entry_point(interface: Interface) -> str:
    return rust_entry_point_name(interface, "is_supported_property_name")


def named_property_setter_hooks_and_entry_points(
    interface: Interface, setter: Optional[RustOperation]
) -> List[Tuple[str, str]]:
    """The functions of LegacyPlatformObjectInfo that set a named property, each with the entry point of the Rust
    bindings that it calls."""
    if setter is None:
        return []
    hooks = ["set_value_of_named_property"]
    if not setter.operation.name:
        hooks = ["set_value_of_new_named_property", "set_value_of_existing_named_property"]
    return [(hook, rust_entry_point_name(interface, hook)) for hook in hooks]


def delete_value_entry_point(interface: Interface) -> str:
    return rust_entry_point_name(interface, "delete_value")


def write_rust_item_value(
    out: TextIO, context: GenerationContext, interface: Interface, indexed_property_getter: RustIndexedPropertyGetter
) -> None:
    """The entry point through which the internal methods of a legacy platform object read an indexed property of a
    wrapper of the interface, which has a value if the index is a supported property index,
    https://webidl.spec.whatwg.org/#legacy-platform-object-getownproperty"""
    getter = indexed_property_getter.operation
    return_type = getter.operation.return_type
    implementation = "implementation_of::<Implementation>(wrapper)"
    if inheriting_interfaces(interface, context):
        implementation = "receiver_of(wrapper)"
    what = f"the indexed property getter of {interface.name}"
    conversion = rust_to_js_value(return_type.without_nullable(), "value", "&cx", context, what)
    if return_type.nullable:
        value_steps = f"""let Ok(Some(value)) = cx.with_brand(|cx| Implementation::{getter.method}(&implementation, cx, index)) else {{
            return false;
        }};"""
    else:
        # NB: A getter that does not return a nullable type has no value for an index that is not a supported one.
        value_steps = f"""let Ok(length) = cx.with_brand(|cx| Implementation::{indexed_property_getter.length_method}(&implementation, cx)) else {{
            return false;
        }};
        if index >= length {{
            return false;
        }}
        let Ok(value) = cx.with_brand(|cx| Implementation::{getter.method}(&implementation, cx, index)) else {{
            return false;
        }};"""
    out.write(
        f"""
    /// The value of the indexed property of the wrapper, if the index is a supported property index.
    ///
    /// # Safety
    ///
    /// The wrapper must be a live wrapper of the interface.
    pub(crate) unsafe extern "C" fn {item_value_entry_point(interface)}(
        wrapper: *mut c_void,
        index: u32,
        out_value: &mut u64,
    ) -> bool {{
        // SAFETY: The caller passes a live wrapper.
        let (vm, realm, wrapper) = unsafe {{ wrapper_entry_point_arguments(wrapper) }};
        let implementation = {implementation};
        let cx = CallContext::new(vm, realm);
        {value_steps}
        let value = {conversion}.expect("converting an object to a JS value does not throw");
        *out_value = value.to_raw();
        true
    }}
"""
    )


def indexed_property_setter_entry_points(interface: Interface) -> List[str]:
    return [
        rust_entry_point_name(interface, "set_value_of_new_indexed_property"),
        rust_entry_point_name(interface, "set_value_of_existing_indexed_property"),
    ]


def write_rust_indexed_property_setter(
    out: TextIO, context: GenerationContext, interface: Interface, setter: RustIndexedPropertySetter
) -> None:
    """The entry points through which the internal methods of a legacy platform object run the steps of the indexed
    property setter, https://webidl.spec.whatwg.org/#invoke-indexed-setter"""
    parameter = setter.value_parameter
    what = f"the indexed property setter of {interface.name}"
    conversion = rust_to_idl_value(
        parameter.type,
        parameter.extended_attributes,
        "value",
        parameter.name,
        context,
        what,
        keeps_cells_alive=True,
    )
    calls = [
        f"cx.with_brand(|cx| Implementation::{method}(&implementation, cx, index, value))"
        for method in ("set_value_of_new_indexed_property", "set_value_of_existing_indexed_property")
    ]
    if setter.has_ce_reactions:
        calls = [with_ce_reactions(call) for call in calls]
    out.writelines(
        f"""
    /// The steps of the indexed property setter, which the internal methods of the wrapper run.
    ///
    /// # Safety
    ///
    /// The wrapper must be a live wrapper of the interface.
    pub(crate) unsafe extern "C" fn {entry_point}(
        wrapper: *mut c_void,
        index: u32,
        value: u64,
    ) -> RawNativeFunctionResult {{
        // SAFETY: The caller passes a live wrapper.
        let (vm, realm, wrapper) = unsafe {{ wrapper_entry_point_arguments(wrapper) }};
        // SAFETY: The caller passes the raw bits of a value.
        let value = unsafe {{ Value::from_raw(value) }};
        let steps = || -> ThrowCompletionOr<Value> {{
            let implementation = implementation_of::<Implementation>(wrapper);
            let cx = CallContext::new(vm, realm);
            let value = {conversion}?;
            {call}
                .map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;
            Ok(Value::UNDEFINED)
        }};
        RawNativeFunctionResult::from_completion(steps())
    }}
"""
        for call, entry_point in zip(calls, indexed_property_setter_entry_points(interface))
    )


def write_rust_named_properties(
    out: TextIO, context: GenerationContext, interface: Interface, named_properties: RustNamedProperties
) -> None:
    """The entry points through which the internal methods of a legacy platform object read, set and delete the named
    properties of a wrapper of the interface, and list its supported property names,
    https://webidl.spec.whatwg.org/#dfn-legacy-platform-object"""
    getter = named_properties.getter
    what = f"the named property getter of {interface.name}"
    return_type = getter.operation.return_type
    getter_result = "Ok(value)"
    # NB: A getter with an identifier gives None for the names that are not supported property names.
    if getter.operation.name:
        return_type = return_type.without_nullable()
        getter_result = "Ok(Some(value))"
    conversion = rust_to_js_value(return_type, "value", "&cx", context, what)
    implementation = "implementation_of::<Implementation>(wrapper)"
    if inheriting_interfaces(interface, context):
        implementation = "receiver_of(wrapper)"
    out.write(
        f"""
    /// The value of the named property of the wrapper, if the name is a supported property name.
    ///
    /// # Safety
    ///
    /// The wrapper must be a live wrapper of the interface, and the name a live AK::Utf16FlyString.
    pub(crate) unsafe extern "C" fn {named_item_value_entry_point(interface)}(
        wrapper: *mut c_void,
        name: usize,
        out_value: &mut u64,
    ) -> bool {{
        // SAFETY: The caller passes a live wrapper.
        let (vm, realm, wrapper) = unsafe {{ wrapper_entry_point_arguments(wrapper) }};
        // SAFETY: The caller passes a live fly string.
        let name = Utf16String::from(unsafe {{ Utf16FlyString::from_raw_borrowed(name) }});
        let implementation = {implementation};
        let cx = CallContext::new(vm, realm);
        let {getter_result} = cx.with_brand(|cx| Implementation::{getter.method}(&implementation, cx, name)) else {{
            return false;
        }};
        let value = {conversion}.expect("converting a named property value to a JS value does not throw");
        *out_value = value.to_raw();
        true
    }}

    /// Calls `append` with each of the supported property names of the wrapper, an AK::Utf16FlyString whose reference
    /// it transfers.
    ///
    /// # Safety
    ///
    /// The wrapper must be a live wrapper of the interface, and `append` must accept `names`.
    pub(crate) unsafe extern "C" fn {supported_property_names_entry_point(interface)}(
        wrapper: *mut c_void,
        names: *mut c_void,
        append: unsafe extern "C" fn(*mut c_void, usize),
    ) {{
        // SAFETY: The caller passes a live wrapper.
        let (vm, realm, wrapper) = unsafe {{ wrapper_entry_point_arguments(wrapper) }};
        let implementation = {implementation};
        let cx = CallContext::new(vm, realm);
        for name in cx.with_brand(|cx| Implementation::supported_property_names(&implementation, cx)) {{
            // SAFETY: The caller's append takes the reference that into_raw() gives up.
            unsafe {{ append(names, Utf16FlyString::from_utf16_string(&name).into_raw()) }};
        }}
    }}

    /// Whether the name is a supported property name of the wrapper.
    ///
    /// # Safety
    ///
    /// The wrapper must be a live wrapper of the interface, and the name a live AK::Utf16FlyString.
    pub(crate) unsafe extern "C" fn {is_supported_property_name_entry_point(interface)}(
        wrapper: *mut c_void,
        name: usize,
    ) -> bool {{
        // SAFETY: The caller passes a live wrapper.
        let (vm, realm, wrapper) = unsafe {{ wrapper_entry_point_arguments(wrapper) }};
        // SAFETY: The caller passes a live fly string.
        let name = Utf16String::from(unsafe {{ Utf16FlyString::from_raw_borrowed(name) }});
        let implementation = {implementation};
        let cx = CallContext::new(vm, realm);
        cx.with_brand(|cx| {{
            <Implementation as crate::bindings::interface::Wrappable>::is_supported_property_name(&implementation, cx, &name)
                .unwrap_or_else(|| Implementation::supported_property_names(&implementation, cx).contains(&name))
        }})
    }}
"""
    )
    if named_properties.setter is not None:
        setter = named_properties.setter
        what = f"the named property setter of {interface.name}"
        value_parameter = setter.operation.parameters[1]
        value_conversion = rust_to_idl_value(
            value_parameter.type,
            value_parameter.extended_attributes,
            "value",
            value_parameter.name,
            context,
            what,
            keeps_cells_alive=True,
        )
        for hook, entry_point in named_property_setter_hooks_and_entry_points(interface, setter):
            method = setter.method if setter.operation.name else hook
            call = f"cx.with_brand(|cx| Implementation::{method}(&implementation, cx, name, idl_value))"
            if "CEReactions" in setter.operation.extended_attributes:
                call = with_ce_reactions(call)
            out.write(
                f"""
    /// Sets the named property of the wrapper, https://webidl.spec.whatwg.org/#invoke-named-setter
    ///
    /// # Safety
    ///
    /// The wrapper must be a live wrapper of the interface, and the name a live AK::Utf16FlyString.
    pub(crate) unsafe extern "C" fn {entry_point}(
        wrapper: *mut c_void,
        name: usize,
        value: u64,
    ) -> RawNativeFunctionResult {{
        // SAFETY: The caller passes a live wrapper.
        let (vm, realm, wrapper) = unsafe {{ wrapper_entry_point_arguments(wrapper) }};
        // SAFETY: The caller passes a live fly string.
        let name = Utf16String::from(unsafe {{ Utf16FlyString::from_raw_borrowed(name) }});
        // SAFETY: The caller passes a live value.
        let value = unsafe {{ Value::from_raw(value) }};
        let implementation = implementation_of::<Implementation>(wrapper);
        let cx = CallContext::new(vm, realm);
        let steps = || -> ThrowCompletionOr<Value> {{
            let idl_value = {value_conversion}?;
            {call}
                .map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;
            Ok(Value::UNDEFINED)
        }};
        RawNativeFunctionResult::from_completion(steps())
    }}
"""
            )
    if named_properties.deleter is not None:
        deleter = named_properties.deleter
        call = f"cx.with_brand(|cx| Implementation::{deleter.method}(&implementation, cx, name))"
        if "CEReactions" in deleter.operation.extended_attributes:
            call = with_ce_reactions(call)
        out.write(
            f"""
    /// Deletes the named property of the wrapper, https://webidl.spec.whatwg.org/#legacy-platform-object-delete, whose
    /// steps never indicate that the deletion failed.
    ///
    /// # Safety
    ///
    /// The wrapper must be a live wrapper of the interface, and the name a live AK::Utf16FlyString.
    pub(crate) unsafe extern "C" fn {delete_value_entry_point(interface)}(
        wrapper: *mut c_void,
        name: usize,
    ) -> RawNativeFunctionResult {{
        // SAFETY: The caller passes a live wrapper.
        let (vm, realm, wrapper) = unsafe {{ wrapper_entry_point_arguments(wrapper) }};
        // SAFETY: The caller passes a live fly string.
        let name = Utf16String::from(unsafe {{ Utf16FlyString::from_raw_borrowed(name) }});
        let implementation = implementation_of::<Implementation>(wrapper);
        let cx = CallContext::new(vm, realm);
        let result = {call}
            .map(|()| Value::UNDEFINED)
            .map_err(|exception| exception.throw_in_current_realm(cx.vm()));
        RawNativeFunctionResult::from_completion(result)
    }}
"""
        )


def write_rust_stringifier(out: TextIO, function: str, method: str, this: str = "this_implementation") -> None:
    """The native function of the stringifier, which calls the method of the implementation,
    https://webidl.spec.whatwg.org/#es-stringifier"""
    out.write(
        f"""
    fn {function}(vm: &Vm) -> ThrowCompletionOr<Value> {{
        let (implementation, cx) = {this}(vm, "toString", SecurityCheckType::Method)?;
        let result = cx.with_brand(|cx| Implementation::{method}(&implementation, cx))
            .map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;
        cx.with_brand(|cx| result.to_js(cx))
    }}
"""
    )


def write_rust_static_attribute_getter(
    out: TextIO, context: GenerationContext, interface: Interface, attribute: RustAttribute
) -> None:
    """The native function of the getter of a static attribute, which runs in the current realm,
    https://webidl.spec.whatwg.org/#dfn-attribute-getter"""
    what = f"{interface.name}.{attribute.attribute.name}"
    conversion = (
        "Ok(result)"
        if attribute.returns_js_value
        else rust_to_js_value(attribute.attribute.type, "result", "&cx", context, what)
    )
    steps = f"""        let result = cx.with_brand(|cx| Implementation::{attribute.getter_method}(cx))
            .map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;
        {conversion}
"""
    if brands_member(interface, [attribute.attribute.type], what, context):
        steps = with_branded_call_context(
            f"""        let result = Implementation::{attribute.getter_method}(cx)
            .map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;
        Ok(cx.return_value(result))
""",
            [],
        )
    out.write(
        f"""
    fn {attribute.getter_function}(vm: &Vm) -> ThrowCompletionOr<Value> {{
        let cx = CallContext::new(vm, vm.current_realm().expect("a native function runs in a realm"));
{steps}    }}
"""
    )


def write_rust_static_operation(
    out: TextIO, context: GenerationContext, interface: Interface, name: str, function: str, overload: RustOperation
) -> None:
    if has_cpp_steps(overload.operation):
        with cpp_steps_types():
            write_rust_static_operation_function(out, context, interface, name, function, overload)
    else:
        write_rust_static_operation_function(out, context, interface, name, function, overload)


def write_rust_static_operation_function(
    out: TextIO, context: GenerationContext, interface: Interface, name: str, function: str, overload: RustOperation
) -> None:
    """The native function of a static operation, which runs in the current realm, in the order of the C++ bindings:
    the arguments are counted, then converted, https://webidl.spec.whatwg.org/#es-operations"""
    operation = overload.operation
    what = f"{interface.name}.{name}()"
    cpp_steps = has_cpp_steps(operation)
    branded = not cpp_steps and brands_member(interface, operation_value_types(operation), what, context)
    steps = StringIO()
    steps.write('        let realm = vm.current_realm().expect("a native function runs in a realm");\n')
    # NB: Every implementation takes a branded context, see with_branded_call_context().
    brands_context = not has_cpp_steps(operation)
    write_argument_count_check(steps, name, overload.length)
    write_parameter_conversions(steps, what, operation.parameters, context, branded)
    arguments = "".join(f", {rust_local_name(parameter.name)}" for parameter in operation.parameters)
    steps.write("        let cx = CallContext::new(vm, realm);\n")
    call_steps = steps
    if brands_context:
        steps = StringIO()
    # NB: The C++ steps of a static operation do not create a promise, see cpp_steps_members().
    creates_promise = "CreatesPromise" in operation.extended_attributes and not cpp_steps
    promise_argument = f", {STORED_PROMISE_ARGUMENT}" if creates_promise else ""
    call = f"Implementation::{overload.method}(cx{promise_argument}{arguments})"
    if cpp_steps:
        call = rust_cpp_steps_call(
            context.interfaces[interface.name],
            context,
            key_of_member("static operation", operation),
            rust_parameter_values(operation),
            what,
        )
    if creates_promise:
        conversion = rust_to_js_value(
            operation.return_type, "promise", "cx" if brands_context else "&cx", context, what
        )
        steps.write(
            f"""        let promise = crate::bindings::promise::create_promise(cx.vm(), cx.realm());
        {call}
            .map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;
        {conversion}
"""
        )
    elif operation.return_type.name == "undefined" and not operation.return_type.nullable and not cpp_steps:
        steps.write(
            f"""        {call}
            .map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;
        Ok(Value::UNDEFINED)
"""
        )
    else:
        conversion = (
            "Ok(result)"
            if "ReturnsJSValue" in operation.extended_attributes
            else rust_to_js_value(operation.return_type, "result", "cx" if brands_context else "&cx", context, what)
        )
        if branded and ("ReturnsJSValue" in operation.extended_attributes or is_branded_type(operation.return_type)):
            conversion = "Ok(cx.return_value(result))"
        if cpp_steps:
            conversion = rust_cpp_steps_result(operation.return_type, operation.extended_attributes, "result", context)
        steps.write(
            f"""        let result = {call}
            .map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;
        {conversion}
"""
        )
    if brands_context:
        parameters = [
            (parameter.type, rust_local_name(parameter.name), parameter.optional and parameter.default_value is None)
            for parameter in operation.parameters
            if not parameter.variadic
        ]
        arguments_to_brand = branded_arguments(parameters, what) if branded else []
        call_steps.write(with_branded_call_context(steps.getvalue(), arguments_to_brand))
        steps = call_steps
    out.write(f"\n    fn {function}(vm: &Vm) -> ThrowCompletionOr<Value> {{\n")
    if is_promise_type(operation.return_type) and not operation.return_type.nullable:
        out.write(
            f"""        // An exception that the steps of an operation with a promise type throw rejects a new promise,
        // https://webidl.spec.whatwg.org/#dfn-create-operation-function
        let steps = || -> ThrowCompletionOr<Value> {{
{textwrap.indent(steps.getvalue(), "    ")}        }};
        steps().or_else(|throw| {{
            let realm = vm.current_realm().expect("a native function runs in a realm");
            Ok(Value::from_object(create_rejected_promise(vm, realm, throw.value()).promise()))
        }})
"""
        )
    else:
        out.write(steps.getvalue())
    out.write("    }\n")


def write_event_interface(out: TextIO, context: GenerationContext, interface: Interface) -> None:
    """The implementation of EventInterface for Event or an interface that inherits from it."""
    parent = context.interfaces.get(interface.parent_name)
    if parent is not None:
        parent_path = rust_interface_path(parent)
        out.write(
            f"""    const _: () = assert!(
        <Implementation as Inherits<{parent_path}>>::PARENT_IS_AT_START
            && Wrapped::<Implementation>::IMPLEMENTATION_OFFSET_IN_CELL
                == Wrapped::<{parent_path}>::IMPLEMENTATION_OFFSET_IN_CELL
    );

"""
        )
    out.write(
        """    // SAFETY: The implementation is an Event, or starts with one, as the assertions of the interfaces it inherits from
    //         check.
    unsafe impl crate::dom::event::EventInterface for Implementation {}
"""
    )


def write_this_implementation(out: TextIO, context: GenerationContext, interface: Interface) -> None:
    """The function that finds what an attribute or an operation of the interface runs on. For an interface that
    others inherit from, that is an object of any of them, which the implementation of each reaches the inherited
    part of through Inherits."""
    inheriting = inheriting_interfaces(interface, context)
    if not inheriting:
        out.write(
            """
    /// The object that an attribute or an operation runs on, and the context it runs in.
    fn this_implementation<'vm>(
        vm: &'vm Vm,
        identifier: &str,
        check_type: SecurityCheckType,
    ) -> ThrowCompletionOr<(Ref<Implementation>, CallContext<'vm>)> {
        let (object, realm) = this_object(vm, Implementation::wrapper_class(), Implementation::NAME, identifier, check_type)?;
        Ok((implementation_of(object), CallContext::new(vm, realm)))
    }
"""
        )
        return

    if is_event_interface(interface, context):
        out.write(
            """
    /// The object that an attribute or an operation runs on, and the context it runs in.
    fn this_implementation<'vm>(
        vm: &'vm Vm,
        identifier: &str,
        check_type: SecurityCheckType,
    ) -> ThrowCompletionOr<(Ref<Implementation>, CallContext<'vm>)> {
        let (object, realm) = this_object(vm, Implementation::wrapper_class(), Implementation::NAME, identifier, check_type)?;
        // SAFETY: The object is a wrapper of an object of the interface or of one that inherits from it.
        let event = unsafe { crate::dom::event::event_of_wrapper(object) };
        Ok((event, CallContext::new(vm, realm)))
    }
"""
        )
        return

    variants = f"        {interface.name}(Ref<Implementation>),\n"
    arms = f"""                Self::{interface.name}(object) => {{
                    let object: &Implementation = object;
                    object
                }}
"""
    choices = f"""        if let Some(object) = implementation_if::<Implementation>(object) {{
            return Receiver::{interface.name}(object);
        }}
"""
    for other in inheriting:
        path = rust_interface_path(other)
        variants += f"        {other.name}(Ref<{path}>),\n"
        # NB: An interface reaches the part of an interface it does not inherit from directly through the ones between.
        steps = f"                    let object: &{path} = object;\n"
        ancestor = other
        while ancestor.name != interface.name:
            next_ancestor = context.interfaces[ancestor.parent_name]
            next_path = "Implementation" if next_ancestor.name == interface.name else rust_interface_path(next_ancestor)
            step = f"<{rust_interface_path(ancestor)} as Inherits<{next_path}>>::parent(object)"
            # NB: The last step is the value of the arm.
            if next_ancestor.name == interface.name:
                steps += f"                    {step}\n"
            else:
                steps += f"                    let object = {step};\n"
            ancestor = next_ancestor
        arms += f"""                Self::{other.name}(object) => {{
{steps}                }}
"""
        choices += f"""        if let Some(object) = implementation_if::<{path}>(object) {{
            return Receiver::{other.name}(object);
        }}
"""
    out.write(
        f"""
    /// The object that an attribute or an operation of the interface runs on: an object of the interface, or of an
    /// interface that inherits from it.
    enum Receiver {{
{variants}    }}

    impl core::ops::Deref for Receiver {{
        type Target = Implementation;

        fn deref(&self) -> &Implementation {{
            match self {{
{arms}            }}
        }}
    }}

    /// The object that a wrapper of the interface wraps.
    fn receiver_of(object: Gc<Object>) -> Receiver {{
{choices}        unreachable!("a wrapper of the interface wraps an object of it or of an interface that inherits from it")
    }}

    /// The object that an attribute or an operation runs on, and the context it runs in.
    fn this_implementation<'vm>(
        vm: &'vm Vm,
        identifier: &str,
        check_type: SecurityCheckType,
    ) -> ThrowCompletionOr<(Receiver, CallContext<'vm>)> {{
        let (object, realm) = this_object(vm, Implementation::wrapper_class(), Implementation::NAME, identifier, check_type)?;
        Ok((receiver_of(object), CallContext::new(vm, realm)))
    }}
"""
    )


def write_rust_event_handler_attribute(out: TextIO, attribute: RustAttribute) -> None:
    """The getter and the setter of an event handler IDL attribute, which get and set the event handler of the C++
    EventTarget that the object owns, https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-idl-attributes
    The setter calls the method of the implementation that the IDL names instead, which sets the event handler itself
    and takes the value as a Value of the world of the call."""
    out.write(
        f"""
    pub(super) fn {attribute.getter_function}(vm: &Vm) -> ThrowCompletionOr<Value> {{
        let (implementation, _) = this_implementation(vm, "{attribute.attribute.name}", SecurityCheckType::Getter)?;
        let object: &Implementation = &implementation;
        Ok(event_handler_attribute(vm, object, "{attribute.event_type}"))
    }}
"""
    )
    if attribute.setter_method is not None:
        steps = with_branded_call_context(
            f"""        Implementation::{attribute.setter_method}(&implementation, cx, value);
""",
            [("value", "unsafe { cx.argument_unchecked(value) }")],
        )
        out.write(
            f"""
    fn {attribute.setter_function}(vm: &Vm) -> ThrowCompletionOr<Value> {{
        let value = vm.argument(0);
        let (implementation, cx) = this_implementation(vm, "{attribute.attribute.name}", SecurityCheckType::Setter)?;
{steps.rstrip()};
        Ok(Value::UNDEFINED)
    }}
"""
        )
        return
    out.write(
        f"""
    fn {attribute.setter_function}(vm: &Vm) -> ThrowCompletionOr<Value> {{
        let value = vm.argument(0);
        let (implementation, _) = this_implementation(vm, "{attribute.attribute.name}", SecurityCheckType::Setter)?;
        let object: &Implementation = &implementation;
        set_event_handler_attribute(vm, object, "{attribute.event_type}", value);
        Ok(Value::UNDEFINED)
    }}
"""
    )


def inherited_attribute_getter_call(context: GenerationContext, interface: Interface, attribute: RustAttribute) -> str:
    """The call of the getter of an attribute that the interface redeclares with inherit, whose getter is that of the
    interface it inherits the attribute from, https://webidl.spec.whatwg.org/#dfn-inherit-getter. The implementation
    reaches the part that the getter runs on through Inherits."""
    name = attribute.attribute.name
    receiver = "&*implementation"
    path = rust_interface_path(interface)
    ancestor = context.interfaces.get(interface.parent_name)
    while ancestor is not None:
        ancestor_path = rust_interface_path(ancestor)
        receiver = f"<{path} as Inherits<{ancestor_path}>>::parent({receiver})"
        for ancestor_attribute in rust_members(ancestor).attributes:
            if ancestor_attribute.attribute.name == name and not ancestor_attribute.attribute.inherit:
                return f"{ancestor_path}::{ancestor_attribute.getter_method}({receiver}, &cx)"
        path = ancestor_path
        ancestor = context.interfaces.get(ancestor.parent_name)
    raise UnsupportedByRustBindings(
        f"{interface.path}: {interface.name} inherits the attribute {name}, which no interface it inherits from declares"
    )


def write_css_property_accessors(out: TextIO) -> None:
    """The getter and the setter of the accessors of CSSStyleProperties, one for each CSS property, which behave as a
    [CEReactions, LegacyNullToEmptyString] attribute of type CSSOMString does:
    https://drafts.csswg.org/cssom/#dom-cssstyleproperties-camel_cased_attribute"""
    out.write(
        """
    fn property_getter(vm: &Vm, property: &crate::css::css_style_properties::CSSPropertyAccessor) -> ThrowCompletionOr<Value> {
        let (implementation, cx) = this_implementation(vm, property.property_name(), SecurityCheckType::Getter)?;
        let result = cx.with_brand(|cx| Implementation::property_value(&implementation, cx, property))
            .map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;
        cx.with_brand(|cx| result.to_js(cx))
    }

    fn property_setter(vm: &Vm, property: &crate::css::css_style_properties::CSSPropertyAccessor) -> ThrowCompletionOr<Value> {
        let value = vm.argument(0);
        let (implementation, cx) = this_implementation(vm, property.property_name(), SecurityCheckType::Setter)?;
        let idl_value = to_dom_string_treating_null_as_empty(vm, value)?;
        with_custom_element_reactions(|| cx.with_brand(|cx| Implementation::set_property_value(&implementation, cx, property, idl_value)))
            .map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;
        Ok(Value::UNDEFINED)
    }
"""
    )


def with_ce_reactions(call: str) -> str:
    """The call of the steps of a [CEReactions] construct, whose exception the caller rethrows after the reactions ran:
    https://html.spec.whatwg.org/multipage/custom-elements.html#cereactions"""
    return f"with_custom_element_reactions(|| {call})"


def write_rust_attribute_setter(
    out: TextIO, context: GenerationContext, interface: Interface, attribute: RustAttribute
) -> None:
    if has_cpp_steps(attribute.attribute):
        with cpp_steps_types():
            write_rust_attribute_setter_function(out, context, interface, attribute)
    else:
        write_rust_attribute_setter_function(out, context, interface, attribute)


def write_rust_attribute_setter_function(
    out: TextIO, context: GenerationContext, interface: Interface, attribute: RustAttribute
) -> None:
    """The native function of the setter of an attribute, in the order of the C++ bindings: the value is read before
    the this value is checked, and a missing value is undefined instead of an error."""
    name = attribute.attribute.name
    what = f"{interface.name}.{name}"
    branded = not has_cpp_steps(attribute.attribute) and brands_member(
        interface, [attribute.attribute.type], what, context
    )
    with stored_script_values(branded and is_stored_collection_type(attribute.attribute.type)):
        conversion = rust_to_idl_value(
            attribute.attribute.type,
            attribute.attribute.extended_attributes,
            "value",
            name,
            context,
            what,
            keeps_cells_alive=is_sequence_of_cells(attribute.attribute.type, context),
        )
    if context.enumeration(attribute.attribute.type) is not None:
        # NB: The setter of an attribute of an enumeration type ignores a value that is not one of the enumeration's,
        #     https://webidl.spec.whatwg.org/#dfn-attribute-setter, and, as the C++ bindings do, a value whose
        #     conversion throws.
        conversion = f"""let Ok(idl_value) = {conversion} else {{
            return Ok(Value::UNDEFINED);
        }};"""
    else:
        conversion = f"let idl_value = {conversion}?;"
    receiver = "(implementation, cx)"
    caller_realm_context = ""
    if "NeedsCallerRealm" in attribute.attribute.extended_attributes and not has_cpp_steps(attribute.attribute):
        receiver = "(implementation, _)"
        caller_realm_context = CALLER_REALM_CONTEXT
    call = f"Implementation::{attribute.setter_method}(&implementation, &cx, idl_value)"
    if has_cpp_steps(attribute.attribute):
        attribute_type = attribute.attribute.type
        call = rust_cpp_steps_call(
            context.interfaces[interface.name],
            context,
            key_of_member("setter", attribute.attribute),
            [(SlotValue(attribute_type, 1 if attribute_type.nullable else 0), "&idl_value", True)],
            what,
        )
    unbranded_call = call if has_cpp_steps(attribute.attribute) else call_with_branded_context(call)
    if "CEReactions" in attribute.attribute.extended_attributes:
        unbranded_call = with_ce_reactions(unbranded_call)
    steps = f"""        {unbranded_call}
            .map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;
        Ok(Value::UNDEFINED)
"""
    if branded:
        call = call.replace("&cx", "cx")
        if "CEReactions" in attribute.attribute.extended_attributes:
            call = with_ce_reactions(call)
        steps = with_branded_call_context(
            f"""        {call}
            .map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;
        Ok(Value::UNDEFINED)
""",
            branded_arguments([(attribute.attribute.type, "idl_value", False)], what),
        )
    out.write(
        f"""
    fn {attribute.setter_function}(vm: &Vm) -> ThrowCompletionOr<Value> {{
        let value = vm.argument(0);
        let {receiver} = {this_function(interface, attribute.attribute.name, "setter")}(vm, "{attribute.attribute.name}", SecurityCheckType::Setter)?;
{caller_realm_context}        {conversion}
{steps}    }}
"""
    )


def write_rust_put_forwards_setter(
    out: TextIO, interface: Interface, attribute: RustAttribute, implementation_is_rust_interface: bool
) -> None:
    """The native function of the setter of a [PutForwards] attribute, which sets the attribute that it names on the
    value of the attribute: https://webidl.spec.whatwg.org/#dfn-attribute-setter"""
    assert attribute.put_forwards is not None
    this_check = f'let (object, _) = this_object(vm, Implementation::wrapper_class(), Implementation::NAME, "{attribute.attribute.name}", SecurityCheckType::Setter)?;'
    if not implementation_is_rust_interface:
        # NB: The this value of a member of an interface implemented in C++, or of a node, is a wrapper that passed the
        #     check, or the global object it stands for where it is nullish.
        this_check = f"""{this_function(interface, attribute.attribute.name, "setter")}(vm, "{attribute.attribute.name}", SecurityCheckType::Setter)?;
        let this_value = vm.this_value();
        let object = match this_value.is_nullish() {{
            true => vm.current_realm().expect("a native function runs in a realm").global_object(),
            false => this_value.as_object(),
        }};"""
    out.write(
        f"""
    fn {attribute.setter_function}(vm: &Vm) -> ThrowCompletionOr<Value> {{
        let value = vm.argument(0);
        {this_check}
        let receiver = object.get(vm, {rust_property_key(attribute.attribute.name)})?;
        if !receiver.is_object() {{
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&"{attribute.attribute.name}"]);
        }}
        receiver.as_object().set(
            vm,
            {rust_property_key(attribute.put_forwards)},
            value,
            ShouldThrowExceptions::No,
        )?;
        Ok(Value::UNDEFINED)
    }}
"""
    )


def write_rust_replaceable_setter(
    out: TextIO, attribute: RustAttribute, implementation_is_rust_interface: bool
) -> None:
    """The native function of the setter of a read only [Replaceable] attribute, which creates an own data property of
    the this value with the attribute's identifier: https://webidl.spec.whatwg.org/#dfn-attribute-setter"""
    name = attribute.attribute.name
    this_check = (
        f'this_object(vm, Implementation::wrapper_class(), Implementation::NAME, "{name}", SecurityCheckType::Setter)?;'
    )
    if not implementation_is_rust_interface:
        this_check = f'this_implementation(vm, "{name}", SecurityCheckType::Setter)?;'
    out.write(
        f"""
    fn {attribute.setter_function}(vm: &Vm) -> ThrowCompletionOr<Value> {{
        let value = vm.argument(0);
        {this_check}
        let this_value = vm.this_value();
        let object = match this_value.is_nullish() {{
            true => vm.current_realm().expect("a native function runs in a realm").global_object(),
            false => this_value.as_object(),
        }};
        object.create_data_property_or_throw(vm, {rust_property_key(name)}, value)?;
        Ok(Value::UNDEFINED)
    }}
"""
    )


def write_rust_legacy_lenient_setter(
    out: TextIO, attribute: RustAttribute, implementation_is_rust_interface: bool
) -> None:
    """The native function of the setter of a read only [LegacyLenientSetter] attribute, which does nothing once it
    checks the this value: https://webidl.spec.whatwg.org/#dfn-attribute-setter"""
    name = attribute.attribute.name
    this_check = (
        f'this_object(vm, Implementation::wrapper_class(), Implementation::NAME, "{name}", SecurityCheckType::Setter)?;'
    )
    if not implementation_is_rust_interface:
        this_check = f'this_implementation(vm, "{name}", SecurityCheckType::Setter)?;'
    out.write(
        f"""
    fn {attribute.setter_function}(vm: &Vm) -> ThrowCompletionOr<Value> {{
        {this_check}
        Ok(Value::UNDEFINED)
    }}
"""
    )


def write_rust_operation(
    out: TextIO, context: GenerationContext, interface: Interface, name: str, function: str, overload: RustOperation
) -> None:
    if has_cpp_steps(overload.operation):
        with cpp_steps_types():
            write_rust_operation_function(out, context, interface, name, function, overload)
    else:
        write_rust_operation_function(out, context, interface, name, function, overload)


def write_rust_operation_function(
    out: TextIO, context: GenerationContext, interface: Interface, name: str, function: str, overload: RustOperation
) -> None:
    """The native function of the steps of an operation, in the order of the C++ bindings: the this value is checked,
    then the arguments are counted and converted, with the type errors of the conversions in the realm of the object."""
    operation = overload.operation
    what = f"{interface.name}.{name}()"
    branded = not has_cpp_steps(operation) and brands_member(interface, operation_value_types(operation), what, context)
    steps = StringIO()
    # NB: Every implementation takes a branded context, see with_branded_call_context().
    brands_context = not has_cpp_steps(operation)
    if "NeedsCallerRealm" in operation.extended_attributes and not has_cpp_steps(operation):
        steps.write(
            f'        let (implementation, _) = {this_function(interface, operation.name, "method", bool(operation.parameters))}(vm, "{operation.name}", SecurityCheckType::Method)?;\n'
            f"{CALLER_REALM_CONTEXT}"
        )
    else:
        receiver = "(implementation, cx)"
        steps.write(
            f'        let {receiver} = {this_function(interface, operation.name, "method", bool(operation.parameters))}(vm, "{operation.name}", SecurityCheckType::Method)?;\n'
        )
    write_argument_count_check(steps, name, overload.length)
    write_parameter_conversions(steps, what, operation.parameters, context, branded)
    call_steps = steps
    if brands_context:
        steps = StringIO()
    arguments = "".join(f", {rust_local_name(parameter.name)}" for parameter in operation.parameters)
    returns_promise = is_promise_type(operation.return_type) and not operation.return_type.nullable
    if overload.implementation_parameters is not None:
        arguments = ""
        for index, parameter in enumerate(overload.implementation_parameters):
            argument = rust_local_name(parameter.name)
            if index == overload.omitted_parameter_index:
                argument = f"Some({argument})" if parameter in operation.parameters else "None"
            arguments += f", {argument}"
    cpp_steps = has_cpp_steps(operation)
    creates_promise = "CreatesPromise" in operation.extended_attributes
    promise_argument = f", {STORED_PROMISE_ARGUMENT}" if creates_promise and not cpp_steps else ""
    call = f"Implementation::{overload.method}(&implementation, cx{promise_argument}{arguments})"
    promise_realm = "cx.realm()"
    if cpp_steps:
        values = rust_parameter_values(operation)
        if creates_promise:
            # NB: The C++ steps receive the promise in the slot after those of the arguments, in the realm that they
            #     run in.
            values.append((SlotValue(operation.return_type, 0), "&promise", True))
            if "NeedsCallerRealm" in operation.extended_attributes:
                promise_realm = 'vm.current_realm().expect("a native function runs in a realm")'
        call = rust_cpp_steps_call(
            context.interfaces[interface.name],
            context,
            key_of_member("operation", operation),
            values,
            what,
        )
    if "CEReactions" in operation.extended_attributes:
        if returns_promise:
            raise UnsupportedByRustBindings(f"{what} returns a promise and is [CEReactions]")
        call = with_ce_reactions(call)
    if creates_promise:
        conversion = rust_to_js_value(
            operation.return_type, "promise", "cx" if brands_context else "&cx", context, what
        )
        steps.write(
            f"""        let promise = crate::bindings::promise::create_promise(cx.vm(), {promise_realm});
        {call}
            .map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;
        {conversion}
"""
        )
    elif operation.return_type.name == "undefined" and not operation.return_type.nullable and not cpp_steps:
        # NB: An operation that returns nothing has no result to name, and the conversion of nothing is undefined.
        steps.write(
            f"""        {call}
            .map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;
        Ok(Value::UNDEFINED)
"""
        )
    else:
        conversion = (
            "Ok(result)"
            if "ReturnsJSValue" in operation.extended_attributes
            else rust_to_js_value(operation.return_type, "result", "cx" if brands_context else "&cx", context, what)
        )
        if branded and ("ReturnsJSValue" in operation.extended_attributes or is_branded_type(operation.return_type)):
            conversion = "Ok(cx.return_value(result))"
        if returns_values_of_other_worlds(operation, what):
            conversion = "Ok(result.into_value_for_script())"
        if cpp_steps:
            conversion = rust_cpp_steps_result(
                operation.return_type,
                operation.extended_attributes,
                "result",
                context,
                caller_realm="NeedsCallerRealm" in operation.extended_attributes,
            )
        steps.write(
            f"""        let result = {call}
            .map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;
        {conversion}
"""
        )
    if brands_context:
        parameters = [
            (parameter.type, rust_local_name(parameter.name), parameter.optional and parameter.default_value is None)
            for parameter in operation.parameters
            if not parameter.variadic
        ]
        arguments_to_brand = branded_arguments(parameters, what) if branded else []
        call_steps.write(with_branded_call_context(steps.getvalue(), arguments_to_brand))
        steps = call_steps

    out.write(f"\n    fn {function}(vm: &Vm) -> ThrowCompletionOr<Value> {{\n")
    if returns_promise:
        # NB: The C++ bindings run everything, the check of the this value included, inside these steps.
        out.write(
            f"""        // An exception that the steps of an operation with a promise type throw rejects a new promise,
        // https://webidl.spec.whatwg.org/#dfn-create-operation-function
        let steps = || -> ThrowCompletionOr<Value> {{
{textwrap.indent(steps.getvalue(), "    ")}        }};
        steps().or_else(|throw| {{
            let realm = vm.current_realm().expect("a native function runs in a realm");
            Ok(Value::from_object(create_rejected_promise(vm, realm, throw.value()).promise()))
        }})
"""
        )
    else:
        out.write(steps.getvalue())
    out.write("    }\n")


def write_rust_constructor(
    out: TextIO, context: GenerationContext, interface: Interface, constructor: RustConstructor
) -> None:
    """The steps of a constructor in the order of the C++ bindings: the prototype of the new object is read from the
    new target before the arguments are counted and converted, and the conversions throw in the current realm."""
    parameters = constructor.constructor.parameters
    out.write(
        f"""
    /// The constructor steps of the interface, which internally create a new object implementing the interface,
    /// https://webidl.spec.whatwg.org/#internally-create-a-new-object-implementing-the-interface
    fn {constructor.steps_function}(vm: &Vm, new_target: Gc<Object>) -> ThrowCompletionOr<Value> {{
        let realm = vm.current_realm().expect("a construction runs in a realm");
        let prototype = prototype_from_new_target(vm, new_target, INTERFACE_NAME)?;
"""
    )
    what = constructor_description(interface)
    write_argument_count_check(out, interface.name, constructor.length)
    branded = brands_member(interface, [parameter.type for parameter in parameters], what, context)
    write_parameter_conversions(out, what, parameters, context, branded)
    arguments = "".join(f", {rust_local_name(parameter.name)}" for parameter in parameters)
    call = f"Implementation::{constructor.method}(cx{arguments})"
    if not branded:
        call = f"cx.with_brand(|cx| {call})"
    steps = StringIO()
    steps.write(
        f"""        let implementation =
            {call}.map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;
"""
    )
    if is_event_interface(interface, context):
        steps.write(
            """        let implementation: crate::bindings::interface::Ref<Implementation> =
            crate::bindings::interface::ConstructedObject::into_object(implementation, vm);
        // https://dom.spec.whatwg.org/#dom-event-istrusted
        // When an event is created the attribute must be initialized to false.
        <Implementation as crate::dom::event::EventInterface>::event(&implementation).core().set_is_trusted(false);
"""
        )
    steps.write(
        """        Ok(Value::from_object(construct_wrapper::<Implementation>(vm, realm, prototype, implementation)))
"""
    )
    if branded:
        branded_parameters = [
            (parameter.type, rust_local_name(parameter.name), parameter.optional and parameter.default_value is None)
            for parameter in parameters
        ]
        out.write("        let cx = CallContext::new(vm, realm);\n")
        out.write(with_branded_call_context(steps.getvalue(), branded_arguments(branded_parameters, what)))
    else:
        out.write("        let cx = CallContext::new(vm, realm);\n")
        out.write(steps.getvalue())
    out.write("    }\n")


def write_rust_cpp_constructors(out: TextIO, context: GenerationContext, interface: Interface) -> None:
    """The bindings of the constructor of an interface implemented in C++, see cpp_constructors(), in the order of the
    C++ bindings: the prototype of the new object is read from the new target before the arguments are counted and
    converted, the conversions throw in the current realm, and the C++ steps create the object and its wrapper."""
    constructors = cpp_constructors(interface)
    if not constructors:
        return
    if len(constructors) > 1:
        raise without_rust_bindings(interface, "its overloaded constructor")
    constructor = constructors[0]
    what = constructor_description(interface)
    interface_name = cpp_interface_name_constant(interface)
    out.write(
        f"""
    /// The constructor steps of the interface, which internally create a new object implementing the interface,
    /// https://webidl.spec.whatwg.org/#internally-create-a-new-object-implementing-the-interface
    fn construct(vm: &Vm, new_target: Gc<Object>) -> ThrowCompletionOr<Value> {{
        let realm = vm.current_realm().expect("a construction runs in a realm");
        let prototype = prototype_from_new_target(vm, new_target, {interface_name})?;
"""
    )
    if is_constructor_implemented_in_rust(constructor):
        # NB: The Rust steps create the C++ object, and the bindings create its wrapper with the prototype, as the C++
        #     bindings of a constructor do.
        write_argument_count_check(out, interface.name, parameter_list_length(constructor.parameters))
        branded = brands_member(interface, [parameter.type for parameter in constructor.parameters], what, context)
        write_parameter_conversions(out, what, constructor.parameters, context, branded)
        arguments = "".join(f", {rust_local_name(parameter.name)}" for parameter in constructor.parameters)
        call = f"{rust_module_path(interface.path)}::construct(cx{arguments})"
        if not branded:
            call = f"cx.with_brand(|cx| {call})"
        steps = f"""        let object = {call}
            .map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;
        Ok(Value::from_object(construct_cpp_wrapper(realm, prototype, object, {interface_name})))
"""
        if branded:
            branded_parameters = [
                (
                    parameter.type,
                    rust_local_name(parameter.name),
                    parameter.optional and parameter.default_value is None,
                )
                for parameter in constructor.parameters
            ]
            out.write("        let cx = CallContext::new(vm, realm);\n")
            out.write(with_branded_call_context(steps, branded_arguments(branded_parameters, what)))
        else:
            out.write("        let cx = CallContext::new(vm, realm);\n")
            out.write(steps)
        out.write("    }\n")
    else:
        with cpp_steps_types():
            write_argument_count_check(out, interface.name, parameter_list_length(constructor.parameters))
            write_parameter_conversions(out, what, constructor.parameters, context)
            call = rust_cpp_steps_call(
                interface,
                context,
                key_of_member("constructor", constructor),
                rust_parameter_values(constructor),
                what,
            )
        out.write(
            f"""        let cx = CallContext::new(vm, realm);
        let object = {call}.map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;
        Ok(Value::from_object(construct_cpp_wrapper(realm, prototype, object, {interface_name})))
    }}
"""
        )
    out.write(
        f"""
    /// {interface.constructor_class}::construct() of LibWeb's C++ bindings.
    ///
    /// # Safety
    ///
    /// The pointers must be the interface object and the new target of a construction.
    pub(crate) unsafe extern "C" fn {rust_cpp_constructor_entry_point(interface)}(
        _constructor: *mut c_void,
        new_target: *mut c_void,
    ) -> RawNativeFunctionResult {{
        // SAFETY: The caller passes the new target.
        let (vm, new_target) = unsafe {{ construct_arguments(new_target) }};
        RawNativeFunctionResult::from_completion(construct(vm, new_target))
    }}
"""
    )


def write_rust_legacy_factory_function(out: TextIO, context: GenerationContext, interface: Interface) -> None:
    """The bindings of the legacy factory function of an interface implemented in C++, see legacy_factory_function(),
    in the order of the constructors' bindings: the prototype of the new object is read from the new target before the
    arguments are counted and converted, the conversions throw in the current realm, the Rust steps create the object,
    and the bindings create its wrapper with the prototype. https://webidl.spec.whatwg.org/#legacy-factory-functions"""
    legacy_factory = legacy_factory_function(interface)
    if legacy_factory is None:
        return
    name, parameters = legacy_factory
    interface_name = cpp_interface_name_constant(interface)
    steps = title_case_to_snake_case(name)
    out.write(
        f"""
    /// The steps of the legacy factory function {name}, which internally create a new object implementing the
    /// interface, https://webidl.spec.whatwg.org/#internally-create-a-new-object-implementing-the-interface
    fn legacy_factory_function(vm: &Vm, new_target: Gc<Object>) -> ThrowCompletionOr<Value> {{
        let realm = vm.current_realm().expect("a construction runs in a realm");
        let prototype = prototype_from_new_target(vm, new_target, {interface_name})?;
"""
    )
    what = f"the legacy factory function {name}"
    # NB: No legacy factory function takes script values, so the bindings brand none for its steps.
    if brands_member(interface, [parameter.type for parameter in parameters], what, context):
        raise UnsupportedByRustBindings(f"{what} takes script values, which the Rust bindings do not brand yet")
    write_argument_count_check(out, name, parameter_list_length(parameters))
    write_parameter_conversions(out, what, parameters, context)
    arguments = "".join(f", {rust_local_name(parameter.name)}" for parameter in parameters)
    out.write(
        f"""        let cx = CallContext::new(vm, realm);
        let object = cx.with_brand(|cx| {rust_module_path(interface.path)}::{steps}(cx{arguments}))
            .map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;
        Ok(Value::from_object(construct_cpp_wrapper(realm, prototype, object, {interface_name})))
    }}

    /// The construct() of the legacy factory function {name}, which LibWeb's C++ bindings define.
    ///
    /// # Safety
    ///
    /// The pointers must be the legacy factory function and the new target of a construction.
    pub(crate) unsafe extern "C" fn {rust_legacy_factory_function_entry_point(name)}(
        _constructor: *mut c_void,
        new_target: *mut c_void,
    ) -> RawNativeFunctionResult {{
        // SAFETY: The caller passes the new target.
        let (vm, new_target) = unsafe {{ construct_arguments(new_target) }};
        RawNativeFunctionResult::from_completion(legacy_factory_function(vm, new_target))
    }}
"""
    )


def write_cpp_interface_names(out: TextIO, usage: DefinitionUsage, interface_name_values: Dict[str, int]) -> None:
    """The values by which the bindings ask LibWeb whether an object implements an interface that it implements in
    C++."""
    if not usage.cpp_interfaces_named_by_rust:
        return
    out.write(
        """
/// Web::Bindings::InterfaceName of the interfaces that LibWeb implements in C++ and that the interfaces implemented in
/// Rust name.
pub(crate) mod cpp_interface_names {
"""
    )
    for name, interface in sorted(usage.cpp_interfaces_named_by_rust.items()):
        if name not in interface_name_values:
            raise UnsupportedByRustBindings(
                f"An interface implemented in Rust names {name}, which has no Web::Bindings::InterfaceName"
            )
        constant = cpp_interface_name_constant(interface).rpartition("::")[2]
        out.write(f"    pub(crate) const {constant}: u16 = {interface_name_values[name]};\n")
    out.write("}\n")


def write_rust_definitions(out: TextIO, context: GenerationContext, usage: DefinitionUsage) -> None:
    """The conversions of the dictionaries and unions that the interfaces implemented in Rust name, each written once,
    whichever interfaces name it."""
    if (
        not usage.rust_dictionaries
        and not usage.rust_unions
        and not usage.rust_enumerations
        and not usage.rust_any_interfaces
    ):
        return
    out.write(
        """
/// The conversions of the definitions that the interfaces implemented in Rust name, whose types the modules of their
/// IDL files define next to the implementations.
pub(crate) mod definitions {
    #![allow(unused_imports)]

    use ak::Utf16String;
    use libjs_rust::api::{
        ErrorKind, ErrorType, Gc, JSONObject, MarkedVec, Object, PropertyKey, ThrowCompletionOr, TypedArrayBase, TypedArrayKind, Utf16View,
        Value, Vm, is_host_instance_of,
    };

    use crate::bindings::CallContext;
    use crate::bindings::callback::{CallbackFunction, CallbackInterface, PromiseCallbackFunction};
    use crate::bindings::world::BrandedCallContext;
    use crate::bindings::dom_node::DomNode;
    use libweb_rust::dom::node_class::NodeClassId;
    use crate::bindings::conversions::{
        ArrayBufferView, BufferSource, BufferSourceRules, BufferSourceTypes, ByteString, CppInterface, EmptyDictionary, FromJs, ToJs, UsvString,
        buffer_source_if, dictionary_member, dictionary_object, EnumerationValue, enumeration_value_to_js, implements_cpp_interface,
        frozen_array_to_js, iterator_method, record_from_js, record_to_js, rooted_sequence_to_js, sequence_from_iterable, sequence_from_js,
        sequence_to_js, throw_no_union_types_matched, to_array_buffer_view, to_boolean, to_buffer_source,
        to_byte_string, to_cpp_interface, to_cpp_interface_in_union,
        to_dom_string, to_dom_string_treating_null_as_empty, to_double, to_enumeration_value, to_float, to_long,
        to_long_enforcing_range, to_long_long, to_long_long_enforcing_range, to_object, to_octet, to_octet_enforcing_range, to_promise, to_shared_array_buffer, to_short, to_typed_array,
        to_unrestricted_double, to_unrestricted_float, to_unsigned_long, to_unsigned_long_clamping, to_unsigned_short,
        to_unsigned_short_clamping, to_unsigned_short_enforcing_range,
        to_unsigned_long_enforcing_range,
        to_unsigned_long_long, to_unsigned_long_long_enforcing_range, to_usv_string, to_window_proxy,
        window_proxy_cell, window_proxy_from_object, window_proxy_to_js,
    };
    use crate::bindings::interface::{
        Interface, Ref, create_dictionary_object, implementation_if, implementation_of, set_dictionary_member,
        to_interface,
    };
    use crate::bindings::new_global_object::{run_in_a_new_global_object, serialize_to_json_in_a_new_global_object};
"""
    )
    write_rust_definition_conversions(out, context, usage.rust_dictionaries, usage.rust_enumerations, usage.rust_unions)
    with cpp_steps_types():
        for name in usage.cpp_steps_enumerations:
            write_generated_enumeration(out, context.enumerations[name])
        for name in usage.cpp_steps_dictionaries:
            write_generated_dictionary(out, context, context.dictionaries[name])
        for union_type in usage.cpp_steps_unions:
            path = rust_union_path(union_type, context, f"the union {union_type}")
            write_generated_union(out, context, union_type, path.removeprefix(f"{GENERATED_DEFINITIONS_MODULE}::"))
        write_rust_definition_conversions(
            out, context, usage.cpp_steps_dictionaries, usage.cpp_steps_enumerations, usage.cpp_steps_unions
        )
    for interface in usage.rust_any_interfaces.values():
        write_any_interface_from_js(out, interface, context)
    out.write("}\n")


def write_rust_definition_conversions(
    out: TextIO,
    context: GenerationContext,
    dictionaries: Dict[str, ConversionDirections],
    enumerations: Dict[str, ConversionDirections],
    unions: Dict[IDLUnionType, ConversionDirections],
) -> None:
    """The conversions of the dictionaries, enumerations and unions, in the directions that their uses need."""
    for name, directions in dictionaries.items():
        dictionary = context.dictionaries[name]
        with stored_script_values(dictionary_stores_script_values(dictionary, context)):
            if directions.from_js:
                write_dictionary_from_js(out, context, dictionary)
            if directions.to_js:
                write_dictionary_to_js(out, context, dictionary)
            write_rust_dictionary_json_conversions(out, context, dictionary)
    for name, directions in enumerations.items():
        enumeration = context.enumerations[name]
        if directions.from_js:
            write_enumeration_from_js(out, context, enumeration)
        if directions.to_js:
            write_enumeration_to_js(out, context, enumeration)
    for union_type, directions in unions.items():
        if directions.from_js:
            if is_dom_node_handle_union(union_type, context):
                with dom_node_handles():
                    write_union_from_js(out, context, union_type)
            else:
                write_union_from_js(out, context, union_type)
        if directions.to_js:
            write_union_to_js(out, context, union_type)


def write_generated_enumeration(out: TextIO, enumeration: Enumeration) -> None:
    """The enum of an enumeration whose type the bindings define, see rust_definition_is_generated()."""
    variants = "".join(f"        {rust_enumeration_variant(value, enumeration)},\n" for value in enumeration.values)
    out.write(
        f"""
    /// The enumeration {enumeration.name}, whose values the bindings hand to C++ steps.
    #[derive(Clone, Copy, PartialEq, Eq)]
    #[allow(non_camel_case_types)]
    pub(crate) enum {enumeration.name} {{
{variants}    }}
"""
    )


def write_generated_union(out: TextIO, context: GenerationContext, union_type: IDLUnionType, name: str) -> None:
    """The enum of a union whose type the bindings define, see rust_definition_is_generated()."""
    what = f"the union {union_type}"
    variants = []
    for member_type in union_member_types(union_type, context):
        if dom_node_interface(member_type, context) is not None:
            raise UnsupportedByRustBindings(f"{what} has a node member, which no generated enum holds yet")
        variants.append(
            f"        {rust_union_variant(member_type, context)}({generated_rust_type(member_type, context, what)}),\n"
        )
    lifetime = ""
    if union_holds_sequence_of_cells(union_type, context):
        # NB: The enum keeps the sequence alive in a MarkedVec for as long as the reference to the VM lives.
        lifetime = "<'vm>"
        variants = [variant.replace("'_", "'vm") for variant in variants]
    out.write(
        f"""
    /// The union {union_type}, whose values the bindings hand to C++ steps.
    pub(crate) enum {name}{lifetime} {{
{"".join(variants)}    }}
"""
    )


def generated_rust_type(idl_type: IDLType, context: GenerationContext, what: str) -> str:
    """The Rust type of a member of a generated union or dictionary, which keeps a sequence of values that are or can
    hold cells alive in a MarkedVec, as the conversions to it do."""
    if is_sequence_of_cells(idl_type, context):
        assert isinstance(idl_type, IDLParameterizedType)
        return f"MarkedVec<'_, {rust_type(idl_type.parameters[0], context, what)}>"
    return rust_type(idl_type, context, what)


def write_generated_dictionary(out: TextIO, context: GenerationContext, dictionary: Dictionary) -> None:
    """The struct of a dictionary whose type the bindings define, see rust_definition_is_generated()."""
    lifetime = ""
    if dictionary_holds_sequence_of_cells(dictionary, context):
        # NB: The struct keeps the sequences of its members alive in MarkedVecs for as long as the reference to the VM
        #     lives.
        lifetime = "<'vm>"
    fields = []
    if dictionary.parent_name:
        fields.append(
            f"        pub(crate) parent: {rust_dictionary_type(context.dictionaries[dictionary.parent_name], context)},\n"
        )
    for member in dictionary.members:
        member_type = generated_rust_type(member.type, context, f"{dictionary.name}.{member.name}")
        if not member.required and member.default_value is None:
            member_type = f"Option<{member_type}>"
        fields.append(f"        pub(crate) {rust_identifier(member.name)}: {member_type},\n")
    if lifetime:
        fields = [field.replace("'_", "'vm") for field in fields]
    out.write(
        f"""
    /// The dictionary {dictionary.name}, whose values the bindings hand to C++ steps.
    pub(crate) struct {dictionary.name}{lifetime} {{
{"".join(fields)}    }}
"""
    )


def write_rust_bindings(
    out: TextIO, context: GenerationContext, usage: DefinitionUsage, intrinsics: List[Interface]
) -> None:
    out.write(
        """// Generated by Meta/Generators/generate_libweb_bindings.py -- DO NOT EDIT
//
// The bindings of the interfaces that are implemented in Rust.
"""
    )
    values = interface_name_values(intrinsics)
    write_cpp_interface_names(out, usage, values)
    write_rust_definitions(out, context, usage)
    for module in context.modules:
        interface = module.interface
        if has_rust_bindings_module(interface):
            assert interface is not None
            write_rust_members_of_cpp_interface(out, context, interface)
            continue
        if interface is None or not is_implemented_in_rust(interface):
            continue
        if interface.is_namespace:
            write_rust_namespace(out, context, interface)
        else:
            with dom_node_handles() if holds_dom_node_handles(interface, context) else nullcontext():
                write_rust_interface(out, context, module, interface, values[interface.name])
    write_rust_serializable_dispatch(out, intrinsics, values)
    write_rust_wrap_for_cpp(out, context, usage)
    write_rust_wrapper_in_realm(out, context)
    write_rust_reflected_attributes(out, context)
    write_rust_event_handler_attributes(out, context)


def write_rust_members_of_cpp_interface(out: TextIO, context: GenerationContext, interface: Interface) -> None:
    """The bindings of the members of an interface implemented in C++ that are [ImplementedIn=Rust]. The functions of
    the Rust module of the interface's IDL file implement them, and receive the object they run on: the node itself
    for a node interface, and the wrapper of the object for any other. The C++ bindings call an entry point for each to
    define it on the interface prototype object, in the order of the IDL."""
    if holds_dom_node_handles(interface, context):
        with dom_node_handles():
            write_rust_members_of_cpp_interface_with_handles(out, context, interface)
        return
    write_rust_members_of_cpp_interface_with_handles(out, context, interface)


def write_rust_members_of_cpp_interface_with_handles(
    out: TextIO, context: GenerationContext, interface: Interface
) -> None:
    rust_members_of_interface = rust_implemented_members(interface)
    if rust_members_of_interface is None:
        # NB: Only the constructor or the legacy factory function of the interface has Rust bindings.
        steps_are_rust = all(
            is_constructor_implemented_in_rust(constructor) for constructor in cpp_constructors(interface)
        )
        out.write(
            f"""
/// The bindings of the constructor of {interface.name}, whose steps are {"Rust" if steps_are_rust else "C++"}.
pub(crate) mod {rust_module_name(interface)} {{
{RUST_BINDINGS_IMPORTS}
"""
        )
        if cpp_steps_members(interface):
            write_rust_cpp_steps_export_declaration(out, interface, None)
        write_rust_cpp_constructors(out, context, interface)
        write_rust_legacy_factory_function(out, context, interface)
        out.write("}\n")
        return
    members = rust_members(rust_members_of_interface)
    implementation = rust_module_path(interface.path)
    node_class = node_class_name(interface, context)
    is_event_target = interface.name == "EventTarget"
    global_scope_flag = global_scope_event_target_flag(interface)
    if node_class is not None:
        this_type = "DomNode"
    elif is_event_target or global_scope_flag is not None:
        this_type = "DomEventTarget"
    elif interface.name == "Location":
        this_type = "LocationReceiver"
    else:
        this_type = "CppInterface"
    cross_origin_methods = set()
    if interface.name == "Window":
        attributes = {attribute.attribute.name: attribute for attribute in members.attributes}
        operation_sets = {operation_set.name: operation_set for operation_set in members.operation_sets}
        for name, kind in cross_origin_functions("Window"):
            if kind == "getter":
                cross_origin_methods.add(attributes[name].getter_method)
            elif kind == "method":
                cross_origin_methods.update(overload.method for overload in operation_sets[name].overloads)

    def documented_signature(signature: str) -> str:
        method = signature.removeprefix("fn ").split("(", 1)[0]
        if method in cross_origin_methods:
            receiver_type = "WindowOrRemoteWindow"
        elif node_class is not None:
            receiver_type = f"DomNode<node_classes::{node_class}>"
        else:
            receiver_type = this_type
        return signature.replace("&self", f"this: &{receiver_type}")

    method_documentation = "".join(
        f"/// - `{documented_signature(signature)}`\n"
        for signature in implementation_method_signatures(context, rust_members_of_interface, members)
    )
    if is_event_target:
        this_implementation = """    /// The event target that an operation runs on, and the context it runs in.
    #[inline(always)]
    fn this_implementation<'vm>(
        vm: &'vm Vm,
        identifier: &str,
        check_type: SecurityCheckType,
    ) -> ThrowCompletionOr<(DomEventTarget, CallContext<'vm>)> {
        let (target, realm) = this_event_target(vm, identifier, check_type)?;
        Ok((target, CallContext::new(vm, realm)))
    }
"""
    elif interface.name == "Window":
        this_implementation = """    /// The Window that an attribute or an operation runs on, and the context it runs in.
    #[inline(always)]
    fn this_implementation<'vm>(
        vm: &'vm Vm,
        identifier: &str,
        check_type: SecurityCheckType,
    ) -> ThrowCompletionOr<(DomEventTarget, CallContext<'vm>)> {
        let (window, realm) = this_window(vm, identifier, check_type)?;
        Ok((window, CallContext::new(vm, realm)))
    }

    /// The Window, or the RemoteWindow that stands for a Window hosted by another process, that an attribute or an
    /// operation that cross-origin access allows runs on, and the context it runs in.
    #[inline(always)]
    fn this_cross_origin_implementation<'vm>(
        vm: &'vm Vm,
        identifier: &str,
        check_type: SecurityCheckType,
    ) -> ThrowCompletionOr<(WindowOrRemoteWindow, CallContext<'vm>)> {
        let (window, realm) = this_window_or_remote_window(vm, identifier, check_type)?;
        Ok((window, CallContext::new(vm, realm)))
    }
"""
    elif global_scope_flag is not None:
        this_implementation = f"""    /// The global scope that an attribute or an operation runs on, and the context it runs in.
    #[inline(always)]
    fn this_implementation<'vm>(
        vm: &'vm Vm,
        _identifier: &str,
        _check_type: SecurityCheckType,
    ) -> ThrowCompletionOr<(DomEventTarget, CallContext<'vm>)> {{
        let (global_scope, realm) = this_global_scope(vm, {global_scope_flag}, "{interface.namespaced_name}")?;
        Ok((global_scope, CallContext::new(vm, realm)))
    }}
"""
    elif interface.name == "Location":
        this_implementation = """    /// The Location that an attribute or an operation runs on, which passed the security check, and the context it
    /// runs in.
    #[inline(always)]
    fn this_implementation<'vm>(
        vm: &'vm Vm,
        identifier: &'static str,
        check_type: SecurityCheckType,
    ) -> ThrowCompletionOr<(LocationReceiver, CallContext<'vm>)> {
        let (location, realm) = this_location(vm, identifier, check_type, SecurityCheck::BeforeConvertingTheArgument)?;
        Ok((location, CallContext::new(vm, realm)))
    }

    /// The Location that an attribute or an operation that converts no arguments runs on, whose security check the
    /// C++ steps it calls perform first, and the context it runs in.
    #[inline(always)]
    fn this_implementation_deferring_the_security_check<'vm>(
        vm: &'vm Vm,
        identifier: &'static str,
        check_type: SecurityCheckType,
    ) -> ThrowCompletionOr<(LocationReceiver, CallContext<'vm>)> {
        let (location, realm) = this_location(vm, identifier, check_type, SecurityCheck::Deferred)?;
        Ok((location, CallContext::new(vm, realm)))
    }
"""
    elif wrapper_host_class_checks_this(interface, context):
        this_implementation = f"""    /// The wrapper of the object that an attribute or an operation runs on, and the context it runs in.
    #[inline(always)]
    fn this_implementation<'vm>(
        vm: &'vm Vm,
        identifier: &str,
        check_type: SecurityCheckType,
    ) -> ThrowCompletionOr<(CppInterface, CallContext<'vm>)> {{
        let host_class = &{wrapper_class_path(interface)};
        let (object, realm) = this_object_of_host_class(vm, host_class, "{interface.namespaced_name}", identifier, check_type)?;
        // SAFETY: Only a wrapper of an object of the interface has the host class.
        Ok((unsafe {{ CppInterface::from_wrapper(object) }}, CallContext::new(vm, realm)))
    }}
"""
    elif node_class is None:
        this_implementation = f"""    /// The wrapper of the object that an attribute or an operation runs on, and the context it runs in.
    fn this_implementation<'vm>(
        vm: &'vm Vm,
        identifier: &str,
        check_type: SecurityCheckType,
    ) -> ThrowCompletionOr<(CppInterface, CallContext<'vm>)> {{
        let (object, realm) = this_cpp_object(vm, {cpp_interface_name_constant(interface)}, "{interface.namespaced_name}", identifier, check_type)?;
        // SAFETY: The object is a wrapper of an object that implements the interface.
        Ok((unsafe {{ CppInterface::from_wrapper(object) }}, CallContext::new(vm, realm)))
    }}
"""
    else:
        this_implementation = f"""    /// The node that an attribute or an operation runs on, and the context it runs in.
    #[inline(always)]
    fn this_implementation<'vm>(
        vm: &'vm Vm,
        identifier: &str,
        check_type: SecurityCheckType,
    ) -> ThrowCompletionOr<(DomNode<node_classes::{node_class}>, CallContext<'vm>)> {{
        let (node, realm) = this_node_of_class(vm, "{interface.namespaced_name}", identifier, check_type)?;
        Ok((node, CallContext::new(vm, realm)))
    }}
"""
    if (
        any(
            not is_cpp_getter(attribute.attribute) and not has_cpp_steps(attribute.attribute)
            for attribute in members.attributes
        )
        or any(
            not has_cpp_steps(overload.operation)
            for operation_set in members.operation_sets + members.static_operation_sets
            for overload in operation_set.overloads
        )
        or members.stringifier is not None
    ):
        header = f"""/// The bindings of the members of {interface.name} that are implemented in Rust, which call these functions of
/// {implementation}:
{method_documentation}pub(crate) mod {rust_module_name(interface)} {{
{RUST_BINDINGS_IMPORTS}
    use {implementation} as Implementation;
"""
    else:
        header = f"""/// The bindings of the members of {interface.name} that are implemented in Rust, whose getters return the objects
/// that their C++ getters return, and whose other steps are C++.
pub(crate) mod {rust_module_name(interface)} {{
{RUST_BINDINGS_IMPORTS}
"""
    out.write(
        f"""
{header}
{this_implementation}"""
    )
    steps_members = cpp_steps_members(interface)
    if steps_members:
        # NB: The C++ steps of a constructor run on no object of the interface.
        runs_on_object = any(entry.kind != "constructor" for entry in steps_members)
        write_rust_cpp_steps_export_declaration(out, interface, this_type if runs_on_object else None)
    write_rust_attributes(
        out, context, rust_members_of_interface, members.attributes, implementation_is_rust_interface=False
    )
    for attribute in members.attributes:
        name = attribute.attribute.name
        if cpp_defines_rust_attribute(attribute.attribute):
            write_rust_attribute_functions(out, interface, attribute)
            continue
        out.write(
            f"""
    /// Defines {interface.name}.{name} on the interface prototype object.
    pub(crate) fn {rust_member_definition_entry_point(interface, attribute.attribute)}(vm: &Vm, realm: Gc<Realm>, prototype: Gc<Object>) {{
        {rust_attribute_definition(interface, attribute, context)}
    }}
"""
        )
    for operation_set in members.operation_sets:
        write_rust_operation_set(out, context, rust_members_of_interface, operation_set, write_rust_operation)
        out.write(
            f"""
    /// Defines {interface.name}.{operation_set.name}() on the interface prototype object.
    pub(crate) fn {rust_member_definition_entry_point(interface, operation_set.overloads[0].operation)}(vm: &Vm, realm: Gc<Realm>, prototype: Gc<Object>) {{
        {rust_operation_definition(interface, operation_set, context)}
    }}
"""
        )
    for operation_set in members.static_operation_sets:
        write_rust_operation_set(out, context, rust_members_of_interface, operation_set, write_rust_static_operation)
        out.write(
            f"""
    /// Defines {interface.name}.{operation_set.name}() on the interface object.
    pub(crate) fn {rust_static_operation_definition_entry_point(interface, operation_set.overloads[0].operation)}(vm: &Vm, realm: Gc<Realm>, constructor: Gc<Object>) {{
        define_operation(vm, realm, constructor, "{operation_set.name}", web_native!({operation_set.function}), {operation_set.length});
    }}
"""
        )
    if interface.name in ("Location", "Window"):
        write_rust_cross_origin_functions(out, interface, members)
    if members.stringifier is not None:
        write_rust_stringifier(
            out,
            members.stringifier.function,
            members.stringifier.method,
            this_function(interface, "toString", "method", converts_arguments=False),
        )
        out.write(
            f"""
    /// Defines {interface.name}.toString(), the stringifier, on the interface prototype object.
    pub(crate) fn {rust_member_definition_entry_point(interface, rust_members_of_interface.stringifier)}(vm: &Vm, realm: Gc<Realm>, prototype: Gc<Object>) {{
        {rust_stringifier_definition(members.stringifier)}
    }}
"""
        )
    write_rust_cpp_constructors(out, context, interface)
    write_rust_legacy_factory_function(out, context, interface)
    out.write("}\n")


def write_rust_attribute_functions(out: TextIO, interface: Interface, attribute: RustAttribute) -> None:
    """The statics that hold the functions of an attribute that the C++ bindings define, see
    cpp_defines_rust_attribute()."""
    functions = [("getter", attribute.getter_function)]
    if attribute.has_setter:
        functions.append(("setter", attribute.setter_function))
    out.writelines(
        f"""
    /// The {kind} of {interface.name}.{attribute.attribute.name}, with which the interface objects define the attribute.
    pub(crate) static {rust_attribute_function(interface, attribute.attribute, kind)}: RawNativeFunctionPointer = web_native!({function});
"""
        for kind, function in functions
    )


def returns_values_of_other_worlds(operation: Operation, what: str) -> bool:
    """Whether the operation is [ReturnsValuesOfOtherWorlds], whose implementation returns a script value of any wrapper
    world as a ValueOfOtherWorlds, which the bindings hand script as it is, see REALM_POLICY.md."""
    if "ReturnsValuesOfOtherWorlds" not in operation.extended_attributes:
        return False
    if operation.return_type.name != "any" or "CreatesPromise" in operation.extended_attributes:
        raise UnsupportedByRustBindings(
            f"{what} is [ReturnsValuesOfOtherWorlds], which only an operation returning any is"
        )
    return True


def native_function_of_operation_set(operation_set) -> str:
    """The native function of the operations of an overload set on the interface prototype object: one of
    web_native!(), which checks that what the operations return or throw is of the wrapper world of the realm of the
    function, unless they are [ReturnsValuesOfOtherWorlds], see REALM_POLICY.md."""
    if any(
        "ReturnsValuesOfOtherWorlds" in overload.operation.extended_attributes for overload in operation_set.overloads
    ):
        return f"raw_native!({operation_set.function})"
    return f"web_native!({operation_set.function})"


def write_rust_cross_origin_functions(out: TextIO, interface: Interface, members) -> None:
    """The functions of the cross-origin properties of a Window or a Location, by their identifier and kind, from
    which the cross-origin abstract operations create the functions of the descriptors they return:
    https://html.spec.whatwg.org/multipage/nav-history-apis.html#crossorigingetownpropertyhelper-(-o,-p-)"""
    attributes = {attribute.attribute.name: attribute for attribute in members.attributes}
    operation_sets = {operation_set.name: operation_set for operation_set in members.operation_sets}
    arms = []
    for name, kind in cross_origin_functions(interface.name):
        if kind == "method":
            function = operation_sets[name].function
        elif kind == "getter":
            function = attributes[name].getter_function
        else:
            function = attributes[name].setter_function
        arms.append(f'            ("{name}", SecurityCheckType::{kind.capitalize()}) => web_native!({function}),\n')
    out.write(
        f"""
    /// The native function of a cross-origin property of a {interface.name}, by its identifier and kind.
    pub(crate) fn cross_origin_function(identifier: &str, kind: SecurityCheckType) -> RawNativeFunctionPointer {{
        match (identifier, kind) {{
{"".join(arms)}            _ => unreachable!("{{identifier}} is no cross-origin property of a {interface.name}"),
        }}
    }}
"""
    )


def write_rust_wrap_for_cpp(out: TextIO, context: GenerationContext, usage: DefinitionUsage) -> None:
    """The function through which the Rust bindings wrap an object of an interface implemented in Rust that C++ code
    names, and hands to them as the cell of the object."""
    documentation = """
/// The wrapper of an object of an interface implemented in Rust that C++ code names in the wrapper world of the realm,
/// for the Rust bindings that receive the object from C++ as its cell.
///
/// # Safety
///
/// The pointers must be a live realm and the live cell of an object of the interface.
"""
    # NB: The C++ object that such an object owns is wrapped by the object's interface too.
    wrapped_interfaces = dict(usage.rust_interfaces_named_by_cpp)
    for interface in context.interfaces.values():
        if is_implemented_in_rust(interface) and cpp_ancestor(interface, context) is not None:
            wrapped_interfaces[interface.name] = interface

    if not wrapped_interfaces:
        out.write(
            f"""{documentation}pub(crate) unsafe fn wrap_rust_interface_object(
    _realm: *mut core::ffi::c_void,
    _interface_name: u16,
    _cell: *mut core::ffi::c_void,
) -> *mut core::ffi::c_void {{
    unreachable!("LibWeb's C++ code names no interface that is implemented in Rust")
}}
"""
        )
        return

    def arm(interface: Interface) -> str:
        inheriting = inheriting_interfaces(interface, context)
        if not inheriting:
            return f"""        {rust_module_name(interface)}::INTERFACE_NAME => {{
            // SAFETY: The caller passes the cell of an object of the interface.
            wrap(cx, unsafe {{ cell_from_abi::<{rust_interface_path(interface)}>(cell) }})
        }}
"""
        if is_event_interface(interface, context):
            return f"""        {rust_module_name(interface)}::INTERFACE_NAME => {{
            // SAFETY: The caller passes the live cell of an event.
            crate::dom::event::AnyEvent::of_cell(unsafe {{ &*cell.cast() }}).wrap(cx)
        }}
"""
        # NB: C++ names an object of an interface that others inherit from by that interface, whichever of them the
        #     object is.
        choices = "".join(
            f"""            // SAFETY: The caller passes a live cell.
            if let Some(object) = unsafe {{ cell_if_abi::<{rust_interface_path(candidate)}>(cell) }} {{
                break 'wrapper wrap(cx, object);
            }}
"""
            for candidate in [interface] + inheriting
        )
        return f"""        {rust_module_name(interface)}::INTERFACE_NAME => 'wrapper: {{
{choices}            unreachable!("C++ passes the cell of an object of the interface or of one that inherits from it")
        }}
"""

    arms = "".join(arm(interface) for _, interface in sorted(wrapped_interfaces.items()))
    out.write(
        f"""{documentation}pub(crate) unsafe fn wrap_rust_interface_object(
    realm: *mut core::ffi::c_void,
    interface_name: u16,
    cell: *mut core::ffi::c_void,
) -> *mut core::ffi::c_void {{
    use crate::bindings::CallContext;
    #[allow(unused_imports)]
    use crate::bindings::interface::{{cell_from_abi, cell_if_abi, realm_argument, wrap}};

    // SAFETY: The caller passes a live realm.
    let (vm, realm) = unsafe {{ realm_argument(realm) }};
    let wrapper = CallContext::new(vm, realm).with_brand(|cx| match interface_name {{
{arms}        _ => unreachable!("LibWeb's C++ code names no other interface that is implemented in Rust"),
    }});
    wrapper.as_ptr().cast()
}}
"""
    )


def write_rust_wrapper_in_realm(out: TextIO, context: GenerationContext) -> None:
    """Writes the function that finds the wrapper in the wrapper world of a realm of the object that a wrapper of an
    interface implemented in Rust wraps, for the values that an object keeps once for every world. An interface that
    is [NotSharedAcrossWorlds] has none there, so script of another world gets a clone of its object, or null."""
    interfaces = sorted(
        (
            interface
            for interface in context.interfaces.values()
            if is_implemented_in_rust(interface) and not interface.is_namespace and not interface.is_callback_interface
        ),
        key=lambda interface: interface.name,
    )
    not_shared = [interface for interface in interfaces if "NotSharedAcrossWorlds" in interface.extended_attributes]
    for interface in interfaces:
        if interface not in not_shared and any(
            "NotSharedAcrossWorlds" in base.extended_attributes for base in context.inheritance_stack(interface)[1:]
        ):
            raise UnsupportedByRustBindings(
                f"{interface.path}: {interface.name} inherits from a [NotSharedAcrossWorlds] interface, but is not"
            )
    interfaces = [interface for interface in interfaces if interface not in not_shared]
    out.write(
        """
/// The wrapper in the wrapper world of the realm of the call of the object that the object wraps, if it is a wrapper of
/// an interface implemented in Rust.
pub(in crate::bindings) fn wrapper_of_rust_interface_object_in_realm(
    cx: &crate::bindings::world::BrandedCallContext<'_>,
    object: libjs_rust::api::Gc<libjs_rust::api::Object>,
) -> Option<libjs_rust::api::Gc<libjs_rust::api::Object>> {
    use crate::bindings::interface::{implementation_of, is_exact_wrapper, wrap};

"""
    )
    for interface in interfaces:
        path = rust_interface_path(interface)
        out.write(
            f"""    if is_exact_wrapper::<{path}>(object) {{
        return Some(wrap(cx, implementation_of::<{path}>(object)));
    }}
"""
        )
    out.write(
        """    None
}

/// Whether the object is a wrapper of an interface that is [NotSharedAcrossWorlds].
pub(crate) fn is_wrapper_of_interface_not_shared_across_worlds(
    object: libjs_rust::api::Gc<libjs_rust::api::Object>,
) -> bool {
    use crate::bindings::interface::is_exact_wrapper;

"""
    )
    for interface in not_shared:
        out.write(
            f"""    if is_exact_wrapper::<{rust_interface_path(interface)}>(object) {{
        return true;
    }}
"""
        )
    out.write(
        """    false
}
"""
    )


def check_rust_bindings(context: GenerationContext, usage: DefinitionUsage, intrinsics: List[Interface]) -> None:
    """Raises an error for every use of [ImplementedIn] that the bindings do not handle, before anything is written.
    The functions that write the Rust bindings reject the types and the definitions that they do not handle
    themselves, so the bindings are written once to find those."""
    for module in context.modules:
        interface = module.interface
        if interface is None:
            continue
        implemented_in = interface.extended_attributes.get("ImplementedIn")
        if implemented_in is not None and implemented_in != "Rust":
            raise UnsupportedByRustBindings(
                f"{interface.path}: {interface.name} is [ImplementedIn={implemented_in}], but the only value is Rust"
            )
        if is_implemented_in_rust(interface):
            check_interface_is_supported(interface, module, context)
        check_rust_members_of_interface(interface, context)
    write_rust_bindings(StringIO(), context, usage, intrinsics)


def check_rust_members_of_interface(interface: Interface, context: GenerationContext) -> None:
    """Raises an error for a member marked [ImplementedIn] that the bindings do not handle: so far, only the regular
    attributes, the regular operations and the static operations of an interface implemented in C++ that is not a
    global interface can be."""

    def fail(member: str, message: str) -> None:
        raise UnsupportedByRustBindings(
            f"{interface.path}: {interface.name}.{member} is [ImplementedIn=Rust], but {message}"
        )

    for member in interface.static_attributes:
        if "ImplementedIn" in member.extended_attributes:
            fail(member.name, "the Rust bindings implement no static attribute of an interface implemented in C++ yet")
    has_default_to_json = any(operation_is_default_to_json(operation) for operation in interface.regular_operations)
    mixin_member_names = {
        member.name
        for mixin in context.mixins.values()
        for member in mixin.regular_attributes + mixin.regular_operations
    }
    rust_operation_names = set()
    for member in interface.regular_attributes + interface.regular_operations:
        implemented_in = member.extended_attributes.get("ImplementedIn")
        if has_cpp_steps(member):
            if implemented_in is not None:
                fail(member.name, "it is [RustBindings], whose steps are C++")
            implemented_in = "Rust"
        if implemented_in is None:
            continue
        if implemented_in == "Cpp" and isinstance(member, Attribute):
            check_implemented_in_cpp(interface, member, context)
            continue
        if implemented_in != "Rust":
            fail(member.name, "the only value is Rust")
        if is_implemented_in_rust(interface):
            # NB: A member of a mixin is [ImplementedIn=Rust] for the C++ interfaces that include the mixin.
            if member.name in mixin_member_names:
                continue
            fail(member.name, "the interface is implemented in Rust as a whole")
        if interface.is_namespace:
            fail(member.name, "the interface is a namespace")
        if isinstance(member, Attribute) and has_default_to_json:
            fail(member.name, "the default toJSON() of the interface reads its attributes through the C++ bindings")
        if not isinstance(member, Attribute):
            rust_operation_names.add(member.name)
    for operation in interface.regular_operations:
        # NB: An overload marked [FIXME] is left out of the overload set, whichever language implements the others.
        if "FIXME" in operation.extended_attributes:
            continue
        if operation.name in rust_operation_names and not is_member_implemented_in_rust(operation):
            fail(operation.name, "not all of its overloads are")
