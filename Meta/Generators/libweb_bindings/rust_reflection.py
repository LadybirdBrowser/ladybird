# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

# The IDL attributes of the element interfaces that reflect a content attribute, which the Rust bindings implement
# without the IDL saying so: https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#reflecting-content-attributes-in-idl-attributes
#
# Every [Reflect] attribute of Element and of the interfaces that inherit from it whose shape the Rust bindings handle
# is one, unless it is [ImplementedIn=Cpp], which leaves its getter and setter to the C++ implementation of the
# interface. So is every nullable DOMString [Reflect] attribute of ElementInternals, whose reflected target is the
# ElementInternals object itself. The C++ bindings reflect only element references. The Rust bindings number the reflected attributes in the
# order of the modules and of the attributes of each interface, and the C++ bindings define each on its interface
# prototype object through one entry point that takes that number, at the place of the attribute.

from dataclasses import replace
from typing import Dict
from typing import List
from typing import Optional
from typing import Tuple

from Generators.libweb_bindings.context import GenerationContext
from Generators.libweb_bindings.rust_types import UnsupportedByRustBindings
from Utils.webidl_parser import Attribute
from Utils.webidl_parser import IDLParameterizedType
from Utils.webidl_parser import IDLType
from Utils.webidl_parser import Interface

# The C++ entry point that defines a reflected attribute on an interface prototype object, given its number.
DEFINE_REFLECTED_ATTRIBUTE_ENTRY_POINT = "web_rust_define_reflected_attribute"

# The extended attributes that a reflected attribute implemented in Rust can have.
SUPPORTED_EXTENDED_ATTRIBUTES = {
    "CEReactions",
    "Enumerated",
    "LegacyNullToEmptyString",
    "Reflect",
    "ReflectDefault",
    "ReflectRange",
    "ReflectNonNegative",
    "ReflectPositive",
    "ReflectPositiveWithFallback",
    "URL",
    "Unscopable",
}

# The functions of crate::bindings::reflection::ReflectedAttribute that make the entry of each type that the Rust
# bindings reflect, by the name of the type.
REFLECTED_TYPES = {
    "CSSOMString": "string",
    "DOMString": "string",
    "USVString": "usv_string",
    "boolean": "boolean",
    "long": "long",
    "unsigned long": "unsigned_long",
}


def reflected_content_attribute_name(attribute: Attribute) -> str:
    """The local name of the content attribute that an attribute reflects: [Reflect=name], or its identifier in
    lowercase."""
    reflected = attribute.extended_attributes.get("Reflect")
    if reflected:
        return reflected.strip('"')
    return attribute.name.lower()


def is_element_interface(interface: Interface, context: GenerationContext) -> bool:
    ancestor: Optional[Interface] = interface
    while ancestor is not None:
        if ancestor.name == "Element":
            return True
        ancestor = context.interfaces.get(ancestor.parent_name)
    return False


def is_reflected_in_rust(interface: Interface, attribute: Attribute, context: GenerationContext) -> bool:
    """Whether the Rust bindings implement an attribute of an interface implemented in C++ as reflecting its content
    attribute."""
    extended_attributes = attribute.extended_attributes
    if "Reflect" not in extended_attributes or "ImplementedIn" in extended_attributes:
        return False
    if attribute.readonly or set(extended_attributes) - SUPPORTED_EXTENDED_ATTRIBUTES:
        return False
    # NB: The Rust bindings reflect the Element? and FrozenArray<Element>? attributes of the element interfaces and of
    #     ElementInternals, which reflect element references.
    if element_reference_function(attribute) is not None:
        if set(extended_attributes) - {"CEReactions", "Reflect"}:
            return False
        return interface.name == "ElementInternals" or is_element_interface(interface, context)
    # NB: The only nullable reflected attributes that the Rust bindings handle are enumerated ones and DOMString ones.
    if (
        attribute.type.nullable
        and "Enumerated" not in extended_attributes
        and (attribute.type.name != "DOMString" or set(extended_attributes) - {"CEReactions", "Reflect"})
    ):
        return False
    if attribute.type.name not in REFLECTED_TYPES or attribute.type.extended_attributes:
        return False
    # NB: Of the reflected targets that are not elements, the Rust bindings handle ElementInternals, whose only
    #     reflected attributes they reflect are nullable DOMString ones.
    if interface.name == "ElementInternals":
        return (
            attribute.type.nullable and attribute.type.name == "DOMString" and "Enumerated" not in extended_attributes
        )
    if "Enumerated" in extended_attributes and attribute.type.name not in ("CSSOMString", "DOMString"):
        return False
    if "LegacyNullToEmptyString" in extended_attributes and attribute.type.name not in ("CSSOMString", "DOMString"):
        return False
    if "URL" in extended_attributes and attribute.type.name != "USVString":
        return False
    if "ReflectDefault" in extended_attributes and attribute.type.name not in ("long", "unsigned long"):
        return False
    if "ReflectRange" in extended_attributes and attribute.type.name != "unsigned long":
        return False
    if "ReflectNonNegative" in extended_attributes and attribute.type.name != "long":
        return False
    if (
        "ReflectPositive" in extended_attributes or "ReflectPositiveWithFallback" in extended_attributes
    ) and attribute.type.name != "unsigned long":
        return False
    return is_element_interface(interface, context)


# The reflected attributes of the context that the generator runs with, with the number of each by its interface and
# its name, which are worked out once.
_reflected_attributes: Optional[
    Tuple[GenerationContext, List[Tuple[Interface, Attribute]], Dict[Tuple[str, str], int]]
] = None


def _reflected_attributes_of(
    context: GenerationContext,
) -> Tuple[List[Tuple[Interface, Attribute]], Dict[Tuple[str, str], int]]:
    global _reflected_attributes
    if _reflected_attributes is None or _reflected_attributes[0] is not context:
        attributes = []
        for module in context.modules:
            interface = module.interface
            if interface is None or interface.extended_attributes.get("ImplementedIn") == "Rust":
                continue
            for attribute in interface.regular_attributes:
                if is_reflected_in_rust(interface, attribute, context):
                    attributes.append((interface, attribute))
        numbers = {(interface.name, attribute.name): number for number, (interface, attribute) in enumerate(attributes)}
        _reflected_attributes = (context, attributes, numbers)
    return _reflected_attributes[1], _reflected_attributes[2]


def element_reference_function(attribute: Attribute) -> Optional[str]:
    """The ReflectedAttribute constructor of a reflected attribute of type Element? or FrozenArray<Element>?, if it has
    one of these types."""
    idl_type = attribute.type
    if not idl_type.nullable or idl_type.extended_attributes:
        return None
    if isinstance(idl_type, IDLParameterizedType):
        parameters = idl_type.parameters
        if (
            idl_type.name == "FrozenArray"
            and len(parameters) == 1
            and parameters[0].name == "Element"
            and not parameters[0].nullable
            and not isinstance(parameters[0], IDLParameterizedType)
        ):
            return "elements"
        return None
    return "element" if idl_type.name == "Element" else None


def reflected_attributes(context: GenerationContext) -> List[Tuple[Interface, Attribute]]:
    """The attributes that the Rust bindings reflect, in the order of their numbers."""
    return _reflected_attributes_of(context)[0]


def reflected_attribute_number(interface: Interface, attribute: Attribute, context: GenerationContext) -> int:
    return _reflected_attributes_of(context)[1][(interface.name, attribute.name)]


def check_implemented_in_cpp(interface: Interface, attribute: Attribute, context: GenerationContext) -> None:
    """Raises an error for an [ImplementedIn=Cpp] attribute that the Rust bindings would not reflect without it."""
    without = dict(attribute.extended_attributes)
    del without["ImplementedIn"]
    if attribute.extended_attributes["ImplementedIn"] != "Cpp" or not is_reflected_in_rust(
        interface, replace(attribute, extended_attributes=without), context
    ):
        raise UnsupportedByRustBindings(
            f"{interface.path}: {interface.name}.{attribute.name} is [ImplementedIn=Cpp], which only a reflected "
            "attribute of an element interface that the Rust bindings would reflect can be"
        )


def reflect_range(interface: Interface, attribute: Attribute) -> Tuple[int, int]:
    """The clampedMin and clampedMax of the [ReflectRange] of an attribute, which takes a list of two integers."""
    value = attribute.extended_attributes["ReflectRange"].strip()
    bounds = value[1:-1].split(",") if value.startswith("(") and value.endswith(")") else []
    if len(bounds) != 2:
        raise UnsupportedByRustBindings(
            f"{interface.path}: {interface.name}.{attribute.name} has a [ReflectRange] that is not two integers"
        )
    return int(bounds[0]), int(bounds[1])


def rust_string_literal(value: str) -> str:
    return '"' + value.replace("\\", "\\\\").replace('"', '\\"') + '"'


def enumeration_constant_name(name: str) -> str:
    snake = "".join(f"_{character}" if character.isupper() else character for character in name).lstrip("_")
    return snake.upper()


def write_rust_reflected_attributes(out, context: GenerationContext) -> None:
    """The table of the reflected attributes, crate::bindings::reflection::REFLECTED_ATTRIBUTES, with a line for each."""
    attributes = reflected_attributes(context)
    enumerations = {}
    lines = []
    for number, (interface, attribute) in enumerate(attributes):
        extended_attributes = attribute.extended_attributes
        function = element_reference_function(attribute) or REFLECTED_TYPES[attribute.type.name]
        if attribute.type.nullable and attribute.type.name == "DOMString":
            function = "nullable_string"
        target = "T::ElementInternals" if interface.name == "ElementInternals" else f"T::Element(C::{interface.name})"
        arguments = [
            target,
            rust_string_literal(interface.namespaced_name),
            rust_string_literal(attribute.name),
            rust_string_literal(reflected_content_attribute_name(attribute)),
        ]
        if "Enumerated" in extended_attributes:
            enumeration = context.enumeration(IDLType(extended_attributes["Enumerated"]))
            if enumeration is None:
                raise UnsupportedByRustBindings(
                    f"{interface.path}: {interface.name}.{attribute.name} is [Enumerated] by an unknown enumeration"
                )
            enumerations[enumeration.name] = enumeration
            function = "nullable_enumerated" if attribute.type.nullable else "enumerated"
            arguments.append(f"&{enumeration_constant_name(enumeration.name)}")
        elif "URL" in extended_attributes:
            function = "url"
        elif "LegacyNullToEmptyString" in extended_attributes:
            function = "string_treating_null_as_empty"
        entry = f"R::{function}({', '.join(arguments)})"
        if "ReflectDefault" in extended_attributes:
            entry += f".with_default_value({int(extended_attributes['ReflectDefault'])})"
        if "ReflectRange" in extended_attributes:
            clamped_min, clamped_max = reflect_range(interface, attribute)
            entry += f".clamped_to_range({clamped_min}, {clamped_max})"
        if "ReflectNonNegative" in extended_attributes:
            entry += ".limited_to_only_non_negative_numbers()"
        if "ReflectPositive" in extended_attributes:
            entry += ".limited_to_only_positive_numbers()"
        if "ReflectPositiveWithFallback" in extended_attributes:
            entry += ".limited_to_only_positive_numbers_with_fallback()"
        if "CEReactions" not in extended_attributes:
            entry += ".without_custom_element_reactions()"
        lines.append(f"        {number} => {entry},\n")

    out.write(
        """
/// The IDL attributes of the element interfaces that reflect a content attribute, by the numbers by which the C++
/// bindings define them on the interface prototype objects (see bindings/reflection.rs).
pub(crate) mod reflected_attributes {
    use crate::bindings::reflection::{ReflectedAttribute as R, ReflectedEnumeration, ReflectedTarget as T, reflected_attributes};
    use libweb_rust::dom::node_class::NodeClassId as C;

"""
    )
    for name, enumeration in sorted(enumerations.items()):
        # NB: The keywords of the enumeration are its values. An enumeration without a missing value default has the
        #     empty string as one, and one without an invalid value default has its missing value default as one.
        missing_value_default = enumeration.extended_attributes.get("MissingValueDefault", "")
        invalid_value_default = enumeration.extended_attributes.get("InvalidValueDefault", missing_value_default)
        keywords = ", ".join(rust_string_literal(value) for value in enumeration.values)
        out.write(
            f"    const {enumeration_constant_name(name)}: ReflectedEnumeration = ReflectedEnumeration::new(&[{keywords}], "
            f"{rust_string_literal(missing_value_default)}, {rust_string_literal(invalid_value_default)});\n"
        )
    out.write("\n    reflected_attributes! {\n")
    out.write("".join(lines))
    out.write("    }\n}\n")
