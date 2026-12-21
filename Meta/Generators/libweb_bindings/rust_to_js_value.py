# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

# The Rust expressions that convert IDL values to JS values, https://webidl.spec.whatwg.org/#js-type-mapping, for the
# Rust bindings of the interfaces implemented in Rust, as to_js_value.py writes the C++ ones. The bindings runtime
# implements ToJs for the types whose conversion does not depend on the IDL type, and this module writes the
# implementations for the definitions of the IDL.

from typing import TextIO

from Generators.libweb_bindings.context import GenerationContext
from Generators.libweb_bindings.property_keys import rust_property_key
from Generators.libweb_bindings.rust_names import rust_identifier
from Generators.libweb_bindings.rust_names import rust_local_name
from Generators.libweb_bindings.rust_types import UnsupportedByRustBindings
from Generators.libweb_bindings.rust_types import dictionary_holds_sequence_of_cells
from Generators.libweb_bindings.rust_types import holds_cells
from Generators.libweb_bindings.rust_types import is_sequence_of_cells
from Generators.libweb_bindings.rust_types import is_window_proxy
from Generators.libweb_bindings.rust_types import member_other_than_undefined
from Generators.libweb_bindings.rust_types import rust_dictionary_path
from Generators.libweb_bindings.rust_types import rust_enumeration_path
from Generators.libweb_bindings.rust_types import rust_enumeration_variant
from Generators.libweb_bindings.rust_types import rust_type
from Generators.libweb_bindings.rust_types import rust_union_path
from Generators.libweb_bindings.rust_types import rust_union_variant
from Utils.webidl_parser import Dictionary
from Utils.webidl_parser import Enumeration
from Utils.webidl_parser import IDLParameterizedType
from Utils.webidl_parser import IDLType
from Utils.webidl_parser import IDLUnionType


def rust_to_js_value(
    idl_type: IDLType, expression: str, call_context: str, context: GenerationContext, what: str
) -> str:
    """An expression of type ThrowCompletionOr<Value> that converts the IDL value to a JS value. The call context is an
    expression of type &BrandedCallContext, or `&cx` for a CallContext named `cx`, which the conversion brands."""
    if call_context == "&cx":
        return f"cx.with_brand(|cx| {converted_to_js_value(idl_type, expression, 'cx', context, what)})"
    return converted_to_js_value(idl_type, expression, call_context, context, what)


def converted_to_js_value(
    idl_type: IDLType, expression: str, call_context: str, context: GenerationContext, what: str
) -> str:
    """rust_to_js_value() with a call context that is an expression of type &BrandedCallContext. Nullable types and
    unions with undefined both have an Option as their Rust type, so the conversion follows from the IDL type and not
    from the Rust one."""
    rust_type(idl_type, context, what, is_result=True)

    def inner(inner_type: IDLType) -> str:
        return rust_to_js_value(inner_type, "value", call_context, context, what)

    # https://webidl.spec.whatwg.org/#js-nullable-type
    if idl_type.nullable:
        return f"""match {expression} {{
            Some(value) => {inner(idl_type.without_nullable())},
            None => Ok(Value::NULL),
        }}"""
    optional_member = member_other_than_undefined(idl_type)
    if optional_member is not None:
        return f"""match {expression} {{
            Some(value) => {inner(optional_member)},
            None => Ok(Value::UNDEFINED),
        }}"""
    if isinstance(idl_type, IDLParameterizedType) and idl_type.name in ("sequence", "FrozenArray"):
        element_type = idl_type.parameters[0]
        # NB: The conversion of an element can allocate, as that of an object of an interface does for its wrapper,
        #     and the elements after it must live through that, in the MarkedVec that holds them (see rust_type()).
        if holds_cells(element_type, context):
            dictionary = context.dictionaries.get(element_type.without_nullable().name)
            if dictionary is not None and dictionary_holds_sequence_of_cells(dictionary, context):
                conversion = rust_to_js_value(element_type, "value", call_context, context, what)
            else:
                conversion = rust_to_js_value(element_type, "ToOwned::to_owned(value)", call_context, context, what)
            array = f"rooted_sequence_to_js({call_context}, {expression}, |value| {conversion})"
        else:
            array = f"sequence_to_js({call_context}, {expression}, |value| {inner(element_type)})"
        if idl_type.name == "FrozenArray":
            return f"frozen_array_to_js({call_context}, {array})"
        return array
    if isinstance(idl_type, IDLParameterizedType) and idl_type.name == "record":
        value_type = idl_type.parameters[1]
        if holds_cells(value_type, context):
            # NB: The entries are in a Vec, which hides the values from the collector while those before them are
            #     converted.
            raise UnsupportedByRustBindings(
                f"{what} has the type {idl_type}, a record of values that are or can hold cells, which the Rust "
                "bindings do not convert yet"
            )
        return f"record_to_js({call_context}, {expression}, |value| {inner(value_type)})"
    if is_window_proxy(idl_type):
        return f"Ok(window_proxy_to_js({call_context}, {expression}))"
    return f"{expression}.to_js({call_context})"


def write_enumeration_to_js(out: TextIO, context: GenerationContext, enumeration: Enumeration) -> None:
    """The conversion of the enum of an enumeration, which matches every variant, so that an enum that does not match
    the values of the enumeration does not compile."""
    arms = "".join(
        f'                Self::{rust_enumeration_variant(value, enumeration)} => const {{ EnumerationValue::new("{value}") }},\n'
        for value in enumeration.values
    )
    out.write(
        f"""
    /// The conversion of the enumeration {enumeration.name}, https://webidl.spec.whatwg.org/#js-enumeration
    impl ToJs for {rust_enumeration_path(enumeration, context)} {{
        fn to_js(self, cx: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {{
            let enumeration_value = match self {{
{arms}            }};
            Ok(enumeration_value_to_js(cx, enumeration_value))
        }}
    }}
"""
    )


def write_union_to_js(out: TextIO, context: GenerationContext, union_type: IDLUnionType) -> None:
    """The conversion of the enum of a union, which the module of its typedef defines with a variant for each member,
    named as the type of the member and holding its IDL value."""
    what = f"the union {union_type}"
    path = rust_union_path(union_type, context, what)
    arms = "".join(
        f"""                Self::{rust_union_variant(member_type)}(value) => {rust_to_js_value(member_type, "value", "cx", context, what)},
"""
        for member_type in union_type.flattened_member_types()
    )
    out.write(
        f"""
    /// The conversion of the union {union_type}, https://webidl.spec.whatwg.org/#js-union
    impl ToJs for {path} {{
        fn to_js(self, cx: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {{
            match self {{
{arms}            }}
        }}
    }}
"""
    )


def has_sequence_of_cells(idl_type: IDLType, context: GenerationContext) -> bool:
    """Whether the IDL values of the type have a sequence of values that are or can hold cells, however deep in the
    type the sequence is."""
    return any(
        isinstance(nested_type, IDLParameterizedType)
        and nested_type.name == "sequence"
        and holds_cells(nested_type, context)
        for nested_type in idl_type.nested_types()
    )


def write_dictionary_to_js(out: TextIO, context: GenerationContext, dictionary: Dictionary, from_js: bool) -> None:
    """The conversion of the dictionary's struct, which the implementation defines with a field per member: the type
    of a required member or of one with a default value, and an Option of it otherwise. The fields are bound to locals
    with names of their own, so that a member can have any name. A dictionary that is also converted from JS keeps its
    sequences of values that are or can hold cells in MarkedVecs, see write_dictionary_from_js()."""
    path = rust_dictionary_path(dictionary, context)
    fields = []
    conversions = []
    prepared_members = []
    borrows_dictionary = dictionary_holds_sequence_of_cells(dictionary, context)
    marks_sequences = borrows_dictionary and from_js
    impl_type = f"&{path}<'_>" if marks_sequences else f"&{path}" if borrows_dictionary else path
    # NB: The least-derived dictionary comes first, as in the C++ bindings.
    inheritance_chain = list(reversed(context.dictionary_inheritance_stack(dictionary)))
    if any(dictionary_holds_sequence_of_cells(ancestor, context) for ancestor in inheritance_chain[:-1]):
        raise UnsupportedByRustBindings(
            f"the dictionary {dictionary.name} inherits from a dictionary that holds a sequence of values that are or "
            "can hold cells, which the Rust bindings do not convert to a JS value yet"
        )
    if len(inheritance_chain) > 1:
        fields.append(f"    //   parent: {rust_dictionary_path(inheritance_chain[-2], context)},\n")
    for member, is_own_member in [
        (member, item is dictionary) for item in inheritance_chain for member in item.members
    ]:
        what = f"{dictionary.name}.{member.name}"
        member_type = rust_type(member.type, context, what)
        field = rust_identifier(member.name)
        local = rust_local_name(member.name)
        if has_sequence_of_cells(member.type, context):
            if not is_sequence_of_cells(member.type, context):
                raise UnsupportedByRustBindings(
                    f"{what} has the type {member.type}, with a nested sequence of values that are or can hold cells, "
                    "which the Rust bindings do not convert from a member of a dictionary yet"
                )
            mark_sequence = "crate::bindings::conversions::mark_sequence"
            if marks_sequences:
                assert isinstance(member.type, IDLParameterizedType)
                member_type = f"MarkedVec<'vm, {rust_type(member.type.parameters[0], context, what)}>"
                sequence = f"&{local}.values()"
                optional_sequence = f"{local}.as_ref().map(|value| {mark_sequence}(cx, &value.values()))"
            else:
                sequence = f"{local}.as_slice()"
                optional_sequence = f"{local}.as_deref().map(|value| {mark_sequence}(cx, value))"
            # Keep the original dictionary in its root while copying its sequence into a MarkedVec.
            if member.required or member.default_value is not None:
                prepared_members.append(f"            let {local} = {mark_sequence}(cx, {sequence});\n")
            else:
                prepared_members.append(f"            let {local} = {optional_sequence};\n")
        elif borrows_dictionary:
            prepared_members.append(f"            let {local} = ToOwned::to_owned({local});\n")
        key = rust_property_key(member.name)
        always_present = member.required or member.default_value is not None
        field_type = member_type if always_present else f"Option<{member_type}>"
        if is_own_member:
            fields.append(f"    //   {field}: {field_type},\n")
        if always_present:
            conversion = rust_to_js_value(member.type, local, "cx", context, what)
            conversions.append(f"            set_dictionary_member(cx, object, {key}, {conversion}?)?;\n")
        else:
            conversion = rust_to_js_value(member.type, "value", "cx", context, what)
            conversions.append(
                f"""            if let Some(value) = {local} {{
                set_dictionary_member(cx, object, {key}, {conversion}?)?;
            }}
"""
            )

    pattern = None
    for item in inheritance_chain:
        bindings = [f"{rust_identifier(member.name)}: {rust_local_name(member.name)}" for member in item.members]
        if pattern is not None:
            bindings.insert(0, f"parent: {pattern}")
        pattern = f"{rust_dictionary_path(item, context)} {{ {', '.join(bindings)} }}"
    out.write(
        f"""
    /// The conversion of the dictionary {dictionary.name}, a struct with the fields:
{"".join(fields)}    impl ToJs for {impl_type} {{
        fn to_js(self, cx: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {{
            let {pattern} = self;
{"".join(prepared_members)}            let object = create_dictionary_object(cx);
{"".join(conversions)}            Ok(Value::from_object(object))
        }}
    }}
"""
    )
