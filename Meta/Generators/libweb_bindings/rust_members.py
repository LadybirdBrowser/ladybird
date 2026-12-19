# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

# The members of an interface implemented in Rust, as the Rust bindings handle them: which attributes and operations
# the implementation has methods for and what those methods are called. Everything that asks about the members of such
# an interface asks here, so that what the checks accept, what the definitions are collected from and what the writer
# emits cannot differ. A member that the Rust bindings do not handle is an error that names it.

import re

from dataclasses import dataclass
from dataclasses import field
from typing import List
from typing import Optional
from typing import Union

from Generators.libweb_bindings.overload_resolution import operation_length
from Generators.libweb_bindings.overload_resolution import operation_overload_sets
from Generators.libweb_bindings.overload_resolution import parameter_list_length
from Generators.libweb_bindings.rust_names import rust_identifier
from Generators.libweb_bindings.rust_types import INTEGER_TYPES
from Generators.libweb_bindings.rust_types import UnsupportedByRustBindings
from Generators.libweb_bindings.rust_types import idl_integer_value
from Generators.libweb_bindings.rust_types import is_implemented_in_rust
from Utils.webidl_parser import Attribute
from Utils.webidl_parser import Constructor
from Utils.webidl_parser import IDLType
from Utils.webidl_parser import Interface
from Utils.webidl_parser import Operation
from Utils.webidl_parser import OperationParameter
from Utils.webidl_parser import SpecialOperation

RUST_METHOD_NAME = re.compile(r"[a-z][a-z0-9_]*")

# The extended attributes of the members of an interface that the Rust bindings handle.
# NB: The context of an attribute or an operation that is [NeedsCallerRealm] has the current realm, not the realm of
#     the object.
SUPPORTED_ATTRIBUTE_EXTENDED_ATTRIBUTES = {
    "AttributeCallbackName",
    "CachedAccessor",
    # NB: Only an unforgeable attribute of an interface implemented in C++ can be [CachedAttribute], whose getter the
    #     main world wrapper caches on itself.
    "CachedAttribute",
    "CEReactions",
    # NB: The getter of a [CppGetter] attribute returns the object that its C++ getter returns, see is_cpp_getter().
    "CppGetter",
    # NB: The setter converts the value of an attribute of an integer type with [Clamp] or [EnforceRange] as it does a
    #     parameter with it.
    "Clamp",
    "DirectGetter",
    "EnforceRange",
    "Experimental",
    "Exposed",
    "FIXME",
    "ImplementedAs",
    # NB: A member of a mixin is [ImplementedIn=Rust] for the C++ interfaces that include the mixin, which says nothing
    #     more for an interface implemented in Rust.
    "ImplementedIn",
    "LegacyNullToEmptyString",
    # NB: An unforgeable attribute of an interface implemented in C++ is defined on the object itself.
    "LegacyUnforgeable",
    # NB: The member is exposed only in that navigator compatibility mode.
    "NavigatorCompatibilityMode",
    "NeedsCallerRealm",
    "NewObject",
    "PutForwards",
    # NB: The setter of a read only [LegacyLenientSetter] attribute does nothing once it checks the this value.
    "LegacyLenientSetter",
    # NB: The setter of a read only [Replaceable] attribute defines an own data property on the this value.
    "Replaceable",
    "ReturnsJSValue",
    # NB: The steps of a [RustBindings] member are its C++ method, see has_cpp_steps().
    "RustBindings",
    "SameObject",
    "SecureContext",
    # NB: See SUPPORTED_OPERATION_EXTENDED_ATTRIBUTES.
    "Unscopable",
}
SUPPORTED_OPERATION_EXTENDED_ATTRIBUTES = {
    "CreatesPromise",
    "CEReactions",
    "Default",
    "DirectGetter",
    "Experimental",
    "Exposed",
    "FIXME",
    "ImplementedAs",
    # NB: See SUPPORTED_ATTRIBUTE_EXTENDED_ATTRIBUTES.
    "ImplementedIn",
    "LegacyUnforgeable",
    "NavigatorCompatibilityMode",
    "NeedsCallerRealm",
    "NewObject",
    # NB: The implementation returns the JS value of the result, as it does for an attribute.
    "ReturnsJSValue",
    # NB: The native function of the operation is no web_native!(), see native_function_of_operation_set().
    "ReturnsValuesOfOtherWorlds",
    "RustBindings",
    "SameObject",
    "SecureContext",
    # NB: The C++ bindings define @@unscopables on the interface prototype object, whichever language implements the
    #     member.
    "Unscopable",
}
# NB: A stringifier converts no arguments and returns a string, which the realm of the call does not change.
SUPPORTED_STRINGIFIER_EXTENDED_ATTRIBUTES = {"Exposed", "LegacyUnforgeable", "NeedsCallerRealm"}

# The values of [Exposed] that the Rust bindings handle on a member, without spaces, with the condition on the realm
# under which the member is exposed.
MEMBER_EXPOSURE_CONDITIONS = {
    "Window": "realm_is_window(realm)",
    "(Window,Worker)": "window_or_worker_global_scope_from_global_object(realm.global_object()).is_some()",
    "DedicatedWorker": "is_dedicated_worker_global_scope(realm.global_object())",
}


def member_exposure_condition(extended_attributes: dict) -> Optional[str]:
    """The condition on the realm under which a member is exposed, if it names the globals that expose it or the
    navigator compatibility mode that exposes it."""
    conditions = []
    exposure = extended_attributes.get("Exposed")
    if exposure is not None:
        condition = MEMBER_EXPOSURE_CONDITIONS.get(exposure.replace(" ", ""))
        if condition is not None:
            conditions.append(condition)
    mode = extended_attributes.get("NavigatorCompatibilityMode")
    if mode is not None:
        conditions.append(f"navigator_compatibility_mode_is(NavigatorCompatibilityMode::{mode})")
    if not conditions:
        return None
    return " && ".join(conditions)


def experimental_member_name(interface: Interface, member_name: str, extended_attributes: dict) -> Optional[str]:
    """The name of an [Experimental] member, which must match the name the C++ bindings give it."""
    if "Experimental" not in extended_attributes:
        return None
    return f"{interface.name}.{member_name}"


def generated_function_stem(method: str) -> str:
    """What the names of the generated functions of a member start with: the method without what makes a reserved
    name usable as an identifier, which a longer name does not need."""
    return method.removeprefix("r#").removesuffix("_")


@dataclass
class RustAttribute:
    attribute: Attribute
    # The method of the implementation that the getter calls.
    getter_method: str
    # The method of the implementation that the setter calls, for an attribute that is not read only. An event handler
    # IDL attribute has one only when the IDL names it with [ImplementedAs]: the setter of an interface that does more
    # than set the event handler, which the method does itself.
    setter_method: Optional[str]
    # The event type of an event handler IDL attribute, whose getter and setter work on the C++ EventTarget that the
    # object owns: https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-idl-attributes
    event_type: Optional[str] = None

    @property
    def put_forwards(self) -> Optional[str]:
        """The attribute of the attribute's value that the setter of a read only attribute forwards to: [PutForwards],
        https://webidl.spec.whatwg.org/#PutForwards"""
        return self.attribute.extended_attributes.get("PutForwards")

    @property
    def is_replaceable(self) -> bool:
        """Whether the setter of the read only attribute replaces it with an own data property of the this value:
        [Replaceable], https://webidl.spec.whatwg.org/#Replaceable"""
        return self.attribute.readonly and "Replaceable" in self.attribute.extended_attributes

    @property
    def is_legacy_lenient_setter(self) -> bool:
        """Whether the read only attribute has a setter that does nothing once it checks the this value:
        [LegacyLenientSetter], https://webidl.spec.whatwg.org/#LegacyLenientSetter"""
        return self.attribute.readonly and "LegacyLenientSetter" in self.attribute.extended_attributes

    @property
    def has_setter(self) -> bool:
        """Whether the attribute has a setter, which a read only attribute has only where an extended attribute gives it
        one."""
        return (
            not self.attribute.readonly
            or self.put_forwards is not None
            or self.is_replaceable
            or self.is_legacy_lenient_setter
        )

    @property
    def is_cached(self) -> bool:
        """Whether the getter returns the same value for as long as the object lives, which the engine then caches on
        the object: [CachedAccessor]."""
        return "CachedAccessor" in self.attribute.extended_attributes

    @property
    def returns_js_value(self) -> bool:
        return "ReturnsJSValue" in self.attribute.extended_attributes

    @property
    def exposure_condition(self) -> Optional[str]:
        return member_exposure_condition(self.attribute.extended_attributes)

    @property
    def function_stem(self) -> str:
        """What the generated native functions are named after: the identifier of the attribute, which several
        attributes that name the same method with [ImplementedAs] do not share. [AttributeCallbackName] tells apart the
        attributes whose identifiers are the same Rust identifier."""
        callback_name = self.attribute.extended_attributes.get("AttributeCallbackName")
        return callback_name or generated_function_stem(rust_identifier(self.attribute.name))

    @property
    def getter_function(self) -> str:
        """The generated native function of the getter."""
        return f"{self.function_stem}_getter"

    @property
    def setter_function(self) -> str:
        """The generated native function of the setter."""
        return f"{self.function_stem}_setter"


@dataclass
class RustOperation:
    operation: Operation
    # The method of the implementation that the steps of the operation call, which the implementation does not define
    # for a [Default] toJSON operation: the bindings run the default toJSON steps instead,
    # https://webidl.spec.whatwg.org/#default-tojson-steps
    method: str
    omitted_parameter: Optional[OperationParameter] = None
    omitted_parameter_index: Optional[int] = None
    implementation_parameters: Optional[List[OperationParameter]] = None

    @property
    def length(self) -> int:
        return operation_length(self.operation)

    @property
    def is_default_to_json(self) -> bool:
        return "Default" in self.operation.extended_attributes

    @property
    def steps_function(self) -> str:
        """The generated function of the steps of the operation, when the operation is one of several overloads that
        the function of the prototype chooses between."""
        suffix = f"_{len(self.operation.parameters)}" if self.omitted_parameter is not None else ""
        stem = generated_function_stem(rust_identifier(self.operation.name))
        method_stem = generated_function_stem(self.method)
        # NB: The overloads of several operations can name the same methods with [ImplementedAs].
        if not method_stem.startswith(stem):
            method_stem = f"{stem}_as_{method_stem}"
        return f"{method_stem}{suffix}_steps"


@dataclass
class RustOperationSet:
    """The operations of an interface that share an identifier, which are one function of the prototype."""

    name: str
    overloads: List[RustOperation]
    # NB: A static operation can share its identifier with a regular one, so its function is named apart.
    is_static: bool = False

    @property
    def function(self) -> str:
        """The generated native function that the prototype or the interface object holds."""
        prefix = "static_" if self.is_static else ""
        return f"{prefix}{generated_function_stem(rust_identifier(self.name))}_function"

    @property
    def length(self) -> int:
        return min(overload.length for overload in self.overloads)

    @property
    def is_unforgeable(self) -> bool:
        """Whether the operations are [LegacyUnforgeable], which the bindings define on the object itself."""
        return any("LegacyUnforgeable" in overload.operation.extended_attributes for overload in self.overloads)

    @property
    def is_secure_context_only(self) -> bool:
        return "SecureContext" in self.overloads[0].operation.extended_attributes

    @property
    def exposure_condition(self) -> Optional[str]:
        return member_exposure_condition(self.overloads[0].operation.extended_attributes)


@dataclass
class RustStringifier:
    """The stringifier of an interface, https://webidl.spec.whatwg.org/#es-stringifier: an operation, which the
    implementation runs through its method to_string, or an attribute, whose getter method it runs."""

    # The condition on the realm under which the stringifier is exposed, if it names the globals that expose it.
    exposure_condition: Optional[str]
    # Whether it is [LegacyUnforgeable], which the bindings define on the object itself.
    is_unforgeable: bool
    # The getter method of the attribute, for a stringifier that is an attribute.
    attribute_getter_method: Optional[str] = None

    function = "to_string_function"

    @property
    def method(self) -> str:
        return self.attribute_getter_method or "to_string"

    @property
    def defines_method(self) -> bool:
        """Whether the implementation has a method for the stringifier of its own, rather than an attribute getter."""
        return self.attribute_getter_method is None


@dataclass
class RustIndexedPropertyGetter:
    """The indexed property getter of an interface, which has an identifier: the operation of that identifier, whose
    method the getter steps of a supported property index call as well, https://webidl.spec.whatwg.org/#idl-indexed-properties
    An index for which a nullable method returns nothing is not a supported property index, nor is an index that is not
    less than the length attribute of an interface whose method does not return a nullable type. An unnamed getter
    defines no operation, and the method of the implementation is item() unless the IDL names it."""

    operation: RustOperation
    # The getter of the length attribute of the interface.
    length_method: str
    # Whether the interface declares a value iterator, which it implements through the indexed properties,
    # https://webidl.spec.whatwg.org/#dfn-value-iterator
    has_value_iterator: bool


@dataclass
class RustIndexedPropertySetter:
    """The unnamed indexed property setter of an interface, whose steps the implementation defines as the methods
    set_value_of_new_indexed_property() and set_value_of_existing_indexed_property(),
    https://webidl.spec.whatwg.org/#legacy-platform-object-set"""

    value_parameter: OperationParameter
    has_ce_reactions: bool


@dataclass
class RustNamedProperties:
    """The named property getter of an interface and its named property setter and deleter, if it has them,
    https://webidl.spec.whatwg.org/#idl-named-properties. One declared with an identifier is the operation of that
    identifier, whose method the legacy platform object algorithms call as well. The implementation defines the steps of
    one declared without an identifier as the methods determine_value_of_named_property(),
    set_value_of_new_named_property() and set_value_of_existing_named_property(), or delete_existing_named_property().
    The implementation gives its supported property names through its method supported_property_names()."""

    getter: RustOperation
    setter: Optional[RustOperation]
    deleter: Optional[RustOperation]

    @property
    def operations(self) -> List[RustOperation]:
        """The operations declared with an identifier, which the interface prototype object holds as well."""
        return [
            operation
            for operation in (self.getter, self.setter, self.deleter)
            if operation is not None and operation.operation.name
        ]


@dataclass
class RustPairIterator:
    """The pair iterator of an interface, https://webidl.spec.whatwg.org/#dfn-pair-iterator, whose value pairs to
    iterate over the implementation gives through its implementation of PairIterable."""

    key_type: IDLType
    value_type: IDLType

    # The names of the functions that the interface prototype object holds, in the order of the C++ bindings.
    function_names = ["entries", "forEach", "keys", "values"]


@dataclass
class RustSetlike:
    """The setlike declaration of an interface, https://webidl.spec.whatwg.org/#idl-setlike. The names say which
    operations of a read-write declaration the bindings define, as the interface can declare them itself."""

    value_type: IDLType
    writable_operations: list[str]

    function_names = ["size", "entries", "values", "keys", "forEach", "has"]


@dataclass
class RustMaplike:
    """The maplike declaration of an interface, whose keys are strings, https://webidl.spec.whatwg.org/#idl-maplike.
    The names say which operations of a read-write declaration the bindings define, as the interface can declare them
    itself."""

    value_type: IDLType
    writable_operations: list[str]

    function_names = ["size", "entries", "keys", "values", "forEach", "get", "has"]


@dataclass
class RustAsyncIterator:
    """The asynchronously iterable declaration of an interface, https://webidl.spec.whatwg.org/#idl-async-iterable,
    whose asynchronous iterator initialization steps the implementation runs through its method
    asynchronous_iterator_initialization_steps, and whose other steps it gives through its implementation of
    AsyncIterable."""

    parameters: List[OperationParameter]
    # Whether the asynchronous iterator prototype object has a "return" method: [DefinesAsyncIteratorReturn].
    defines_return: bool
    # Whether the declaration is a pair asynchronously iterable declaration.
    is_pair: bool

    method = "asynchronous_iterator_initialization_steps"

    @property
    def function_names(self) -> List[str]:
        """The asynchronous iteration methods of the interface prototype object."""
        return ["entries", "keys", "values"] if self.is_pair else ["values"]

    @property
    def length(self) -> int:
        return parameter_list_length(self.parameters)


@dataclass
class RustConstant:
    name: str
    value: int


@dataclass
class RustConstructor:
    constructor: Constructor
    # The method of the implementation that the steps of the constructor call. The constructors of an overloaded set
    # name theirs in the IDL.
    method: str
    # The generated function of the steps of the constructor. The function `construct` is what the entry point of a
    # construction calls: the steps of the only constructor, or the choice between the overloads.
    steps_function: str

    @property
    def length(self) -> int:
        return parameter_list_length(self.constructor.parameters)


@dataclass
class RustReflectedAttribute:
    """An attribute that reflects a content attribute, see rust_reflection.py."""

    attribute: Attribute


@dataclass
class RustMembers:
    # The attributes and the operations that the implementation has methods for.
    attributes: List[RustAttribute] = field(default_factory=list)
    # The static attributes, which the interface object has.
    static_attributes: List[RustAttribute] = field(default_factory=list)
    operation_sets: List[RustOperationSet] = field(default_factory=list)
    # The static operations, which the interface object has.
    static_operation_sets: List[RustOperationSet] = field(default_factory=list)
    stringifier: Optional[RustStringifier] = None
    indexed_property_getter: Optional[RustIndexedPropertyGetter] = None
    indexed_property_setter: Optional[RustIndexedPropertySetter] = None
    named_properties: Optional[RustNamedProperties] = None
    pair_iterator: Optional[RustPairIterator] = None
    setlike: Optional[RustSetlike] = None
    maplike: Optional[RustMaplike] = None
    async_iterator: Optional[RustAsyncIterator] = None
    constructors: List[RustConstructor] = field(default_factory=list)
    constants: List[RustConstant] = field(default_factory=list)
    # The regular attributes in the order of the IDL, as the prototype defines them: an attribute of `attributes`, or
    # one that the bindings reflect without a method of the implementation, or the identifier of one marked [FIXME].
    attributes_in_order: List[Union[RustAttribute, RustReflectedAttribute, str]] = field(default_factory=list)
    # The identifiers of the operations marked [FIXME] that have no implemented overload, each once.
    unimplemented_operation_names: List[str] = field(default_factory=list)

    @property
    def constructor_length(self) -> int:
        if not self.constructors:
            return 0
        return min(constructor.length for constructor in self.constructors)

    def property_names(self) -> List[str]:
        """The identifiers of the members that the interface prototype object has a property for, in the order of
        their definition."""
        names = [
            attribute.attribute.name
            for attribute in self.attributes_in_order
            if not isinstance(attribute, str) and "LegacyUnforgeable" not in attribute.attribute.extended_attributes
        ]
        names.extend(operation_set.name for operation_set in self.operation_sets if not operation_set.is_unforgeable)
        if self.stringifier is not None and not self.stringifier.is_unforgeable:
            names.append("toString")
        if self.indexed_property_getter is not None and self.indexed_property_getter.operation.operation.name:
            names.append(self.indexed_property_getter.operation.operation.name)
        if self.pair_iterator is not None:
            names.extend(self.pair_iterator.function_names)
        if self.setlike is not None:
            names.extend(self.setlike.function_names + self.setlike.writable_operations)
        if self.maplike is not None:
            names.extend(self.maplike.function_names + self.maplike.writable_operations)
        if self.async_iterator is not None:
            names.extend(self.async_iterator.function_names)
        names.extend(constant.name for constant in self.constants)
        return names

    def unimplemented_property_names(self) -> List[str]:
        """The identifiers of the members that the interface prototype object records as not implemented."""
        names = [attribute for attribute in self.attributes_in_order if isinstance(attribute, str)]
        names.extend(self.unimplemented_operation_names)
        return names


def rust_members(interface: Interface) -> RustMembers:
    """Raises an error that names the member for every member that the Rust bindings do not handle yet."""

    def fail(message: str) -> None:
        raise UnsupportedByRustBindings(f"{interface.path}: {interface.name} is [ImplementedIn=Rust], but {message}")

    def check_extended_attributes(member_name: str, extended_attributes: dict, supported: set) -> None:
        if "RustBindings" in extended_attributes:
            # NB: The C++ steps of a [RustBindings] member call the function of the bindings glue that implements it,
            #     with the settings object of the realm of the call if it takes that.
            supported = supported | {"ImplementedInBindings", "NeedsSettingsObject"}
        unsupported = set(extended_attributes) - supported
        if unsupported:
            fail(f"the Rust bindings do not handle the extended attributes {sorted(unsupported)} of {member_name}")

    def method_of(member_name: str, extended_attributes: dict) -> str:
        """The method of the implementation for a member, which the IDL can name with [ImplementedAs]. A member whose
        steps are C++ names the C++ method with it, and the generated functions of its bindings are named after its
        identifier."""
        method = extended_attributes.get("ImplementedAs")
        if "RustBindings" in extended_attributes:
            method = None
        if method is None:
            return rust_identifier(member_name)
        if not RUST_METHOD_NAME.fullmatch(method):
            fail(f"[ImplementedAs={method}] of {member_name} does not name a Rust method")
        return rust_identifier(method)

    def event_handler_attribute(attribute: Attribute) -> RustAttribute:
        """An event handler IDL attribute, which the bindings get and set on the EventTarget that the object owns. The
        IDL names the method of its setter with [ImplementedAs] when the interface's setter does more than set the
        event handler."""
        if attribute.readonly or not attribute.name.startswith("on"):
            fail(f"its event handler IDL attribute {attribute.name} is not a plain attribute named on<event type>")
        check_extended_attributes(
            attribute.name, attribute.extended_attributes, {"Experimental", "Exposed", "ImplementedAs", "SecureContext"}
        )
        check_exposure(attribute.name, attribute.extended_attributes)
        setter_method = None
        if "ImplementedAs" in attribute.extended_attributes:
            setter_method = method_of(attribute.name, attribute.extended_attributes)
        event_type = attribute.name.removeprefix("on")
        return RustAttribute(attribute, rust_identifier(attribute.name), setter_method, event_type)

    has_value_iterator = interface.iterable is not None and interface.iterable.key_type is None

    members = RustMembers()
    if interface.async_iterable is not None:
        members.async_iterator = RustAsyncIterator(
            interface.async_iterable.parameters,
            "DefinesAsyncIteratorReturn" in interface.extended_attributes,
            interface.async_iterable.key_type is not None,
        )
    if interface.iterable is not None and interface.iterable.key_type is not None:
        members.pair_iterator = RustPairIterator(interface.iterable.key_type, interface.iterable.value_type)

    def writable_operations(declaration, names: list[str]) -> list[str]:
        """The operations of a read-write declaration that the interface does not declare itself."""
        if declaration.readonly:
            return []
        declared = set(operation_overload_sets(interface))
        return [name for name in names if name not in declared]

    if interface.setlike is not None:
        members.setlike = RustSetlike(
            interface.setlike.value_type, writable_operations(interface.setlike, ["add", "delete", "clear"])
        )
    if interface.maplike is not None:
        if interface.maplike.key_type.name not in ("DOMString", "CSSOMString"):
            fail("its maplike declaration has keys that are not strings")
        members.maplike = RustMaplike(
            interface.maplike.value_type, writable_operations(interface.maplike, ["set", "delete", "clear"])
        )

    getter = interface.indexed_property_getter
    if has_value_iterator and getter is None:
        fail("it declares a value iterator and supports no indexed properties")
    if getter is not None:
        length_attribute = next(
            (attribute for attribute in interface.regular_attributes if attribute.name == "length"), None
        )
        if length_attribute is None:
            fail("it supports indexed properties and has no length attribute")
        assert length_attribute is not None
        check_extended_attributes(getter.name, getter.extended_attributes, {"ImplementedAs"})
        getter_operation = Operation(getter.name, getter.return_type, getter.parameters, getter.extended_attributes)
        members.indexed_property_getter = RustIndexedPropertyGetter(
            RustOperation(getter_operation, method_of(getter.name or "item", getter.extended_attributes)),
            method_of(length_attribute.name, length_attribute.extended_attributes),
            has_value_iterator,
        )

    setter = interface.indexed_property_setter
    if setter is not None:
        if getter is None:
            fail("it has an indexed property setter and no indexed property getter")
        if setter.name:
            fail("its indexed property setter has an identifier, which the Rust bindings do not handle yet")
        check_extended_attributes("its indexed property setter", setter.extended_attributes, {"CEReactions"})
        members.indexed_property_setter = RustIndexedPropertySetter(
            setter.parameters[1], "CEReactions" in setter.extended_attributes
        )

    def named_property_operation(
        special_operation: Optional[SpecialOperation], kind: str, anonymous_method: str
    ) -> Optional[RustOperation]:
        if special_operation is None:
            return None
        operation = Operation(
            special_operation.name,
            special_operation.return_type,
            special_operation.parameters,
            special_operation.extended_attributes,
        )
        if not special_operation.name:
            supported = set() if kind == "getter" else {"CEReactions"}
            check_extended_attributes(f"its named property {kind}", special_operation.extended_attributes, supported)
            return RustOperation(operation, anonymous_method)
        check_extended_attributes(special_operation.name, special_operation.extended_attributes, {"ImplementedAs"})
        return RustOperation(operation, method_of(special_operation.name, special_operation.extended_attributes))

    named_getter = named_property_operation(
        interface.named_property_getter, "getter", "determine_value_of_named_property"
    )
    # NB: An anonymous setter has two methods, set_value_of_new_named_property() and
    #     set_value_of_existing_named_property(), which the bindings name themselves.
    named_setter = named_property_operation(interface.named_property_setter, "setter", "")
    named_deleter = named_property_operation(
        interface.named_property_deleter, "deleter", "delete_existing_named_property"
    )
    if named_getter is None and (named_setter is not None or named_deleter is not None):
        fail("it has a named property setter or deleter and no named property getter")
    if named_getter is not None:
        if named_getter.operation.name and not named_getter.operation.return_type.nullable:
            fail(
                "its named property getter has an identifier and does not return a nullable type, by which the Rust "
                "bindings tell the names that are not supported property names"
            )
        if named_deleter is not None and named_deleter.operation.return_type.name != "undefined":
            fail("its named property deleter returns a value, which the Rust bindings do not handle yet")
        members.named_properties = RustNamedProperties(named_getter, named_setter, named_deleter)

    def check_exposure(member_name: str, extended_attributes: dict) -> None:
        exposure = extended_attributes.get("Exposed")
        interface_exposure = interface.extended_attributes.get("Exposed", "")
        if exposure is None or exposure.replace(" ", "") == interface_exposure.replace(" ", ""):
            return
        if exposure.replace(" ", "") not in MEMBER_EXPOSURE_CONDITIONS:
            fail(
                f"{member_name} is [Exposed={exposure}], and the Rust bindings only handle [Exposed=Window], "
                "[Exposed=(Window,Worker)], [Exposed=DedicatedWorker], or the exposure of the interface on members"
            )

    if interface.stringifier is not None:
        stringifier = interface.stringifier
        supported_attributes = SUPPORTED_STRINGIFIER_EXTENDED_ATTRIBUTES
        if stringifier.attribute is not None:
            # The attribute setter handles [CEReactions], including for a stringifier attribute.
            supported_attributes = supported_attributes | {"CEReactions"}
        check_extended_attributes("its stringifier", stringifier.extended_attributes, supported_attributes)
        check_exposure("its stringifier", stringifier.extended_attributes)
        attribute_getter_method = None
        if stringifier.attribute is not None:
            attribute_getter_method = method_of(stringifier.attribute.name, stringifier.attribute.extended_attributes)
        members.stringifier = RustStringifier(
            member_exposure_condition(stringifier.extended_attributes),
            "LegacyUnforgeable" in stringifier.extended_attributes,
            attribute_getter_method,
        )

    constructor_attributes = {"ImplementedAs"} if len(interface.constructors) > 1 else set()
    for constructor in interface.constructors:
        unsupported_attributes = set(constructor.extended_attributes) - constructor_attributes
        if unsupported_attributes:
            fail(
                "the Rust bindings do not handle the extended attributes "
                f"{sorted(unsupported_attributes)} of its constructor"
            )
    if len(interface.constructors) > 1:
        # NB: Rust has no overloading, and a name made up from the position of a constructor in the IDL would swap
        #     two overloads silently when the IDL is reordered, so the IDL names the method of every overload.
        methods = [constructor.extended_attributes.get("ImplementedAs") for constructor in interface.constructors]
        if not all(method is not None and RUST_METHOD_NAME.fullmatch(method) for method in methods):
            fail("its constructors are overloaded, and not all of them name their Rust method with [ImplementedAs]")
        if len(set(methods)) != len(methods):
            fail(f"its constructors name the same Rust method with [ImplementedAs] more than once: {methods}")
        for constructor in interface.constructors:
            method = constructor.extended_attributes["ImplementedAs"]
            members.constructors.append(RustConstructor(constructor, method, f"{method}_steps"))
    else:
        for constructor in interface.constructors:
            members.constructors.append(RustConstructor(constructor, "construct", "construct"))

    for attribute in interface.regular_attributes:
        if "Reflect" in attribute.extended_attributes:
            members.attributes_in_order.append(RustReflectedAttribute(attribute))
            continue
        check_extended_attributes(
            attribute.name, attribute.extended_attributes, SUPPORTED_ATTRIBUTE_EXTENDED_ATTRIBUTES
        )
        check_exposure(attribute.name, attribute.extended_attributes)
        if "FIXME" in attribute.extended_attributes:
            members.attributes_in_order.append(attribute.name)
            continue
        if "CachedAccessor" in attribute.extended_attributes and not attribute.readonly:
            fail(f"its attribute {attribute.name} is [CachedAccessor] and not read only")
        if "CachedAttribute" in attribute.extended_attributes and (
            "LegacyUnforgeable" not in attribute.extended_attributes or not attribute.readonly
        ):
            fail(f"its attribute {attribute.name} is [CachedAttribute] and not a read only [LegacyUnforgeable] one")
        if "PutForwards" in attribute.extended_attributes and not attribute.readonly:
            fail(f"its attribute {attribute.name} is [PutForwards] and not read only")
        if "CppGetter" in attribute.extended_attributes and (
            is_implemented_in_rust(interface)
            or not attribute.readonly
            or set(attribute.extended_attributes) - {"CppGetter", "ImplementedAs", "ImplementedIn", "SameObject"}
        ):
            fail(
                f"its attribute {attribute.name} is [CppGetter], which only a read only attribute of a C++ interface "
                "without other extended attributes than [ImplementedAs] and [SameObject] can be"
            )
        if "Unscopable" in attribute.extended_attributes and is_implemented_in_rust(interface):
            fail(f"its attribute {attribute.name} is [Unscopable], which only a member of a C++ interface can be")
        if attribute.type.name in ("EventHandler", "EventHandlerNonNull"):
            rust_attribute = event_handler_attribute(attribute)
        else:
            getter_method = method_of(attribute.name, attribute.extended_attributes)
            setter_method = None if attribute.readonly else f"set_{generated_function_stem(getter_method)}"
            rust_attribute = RustAttribute(attribute, getter_method, setter_method)
        members.attributes.append(rust_attribute)
        members.attributes_in_order.append(rust_attribute)

    for attribute in interface.static_attributes:
        check_extended_attributes(
            attribute.name, attribute.extended_attributes, SUPPORTED_ATTRIBUTE_EXTENDED_ATTRIBUTES - {"FIXME"}
        )
        check_exposure(attribute.name, attribute.extended_attributes)
        if not attribute.readonly:
            fail(f"its static attribute {attribute.name} is not read only, which the Rust bindings do not handle yet")
        members.static_attributes.append(
            RustAttribute(attribute, method_of(attribute.name, attribute.extended_attributes), None)
        )

    def operation_sets(static: bool) -> List[RustOperationSet]:
        operations_of_interface = interface.static_operations if static else interface.regular_operations
        for operation in operations_of_interface:
            check_extended_attributes(
                operation.name, operation.extended_attributes, SUPPORTED_OPERATION_EXTENDED_ATTRIBUTES
            )
            if "CreatesPromise" in operation.extended_attributes and (
                not operation.return_type_is_promise() or operation.return_type.nullable
            ):
                fail(f"its operation {operation.name} is [CreatesPromise] but does not return a non-nullable promise")
            check_exposure(operation.name, operation.extended_attributes)
            if "Unscopable" in operation.extended_attributes and is_implemented_in_rust(interface):
                fail(f"its operation {operation.name} is [Unscopable], which only a member of a C++ interface can be")
            if "LegacyUnforgeable" in operation.extended_attributes and static:
                fail(f"its operation {operation.name} is [LegacyUnforgeable], which only a regular operation can be")
            if "Default" in operation.extended_attributes and (
                static or operation.name != "toJSON" or operation.return_type.name != "object" or operation.parameters
            ):
                fail(
                    f"its operation {operation.name} is [Default], which only a regular toJSON() that returns an object can be"
                )

        sets = []
        # NB: operation_overload_sets() leaves out the operations marked [FIXME], which the prototype records as not
        #     implemented unless another overload of theirs is.
        overload_sets = operation_overload_sets(interface, static=static)
        for name, operations in overload_sets.items():
            cpp_steps = all("RustBindings" in operation.extended_attributes for operation in operations)
            if len(operations) > 1:
                # NB: As for constructors, the IDL names the Rust method of every overload whose steps are Rust.
                if not cpp_steps and not all(
                    "ImplementedAs" in operation.extended_attributes for operation in operations
                ):
                    fail(
                        f"its operation {name} is overloaded, and not all of the overloads name their Rust method with "
                        "[ImplementedAs]"
                    )
                if len({operation.return_type_is_promise() for operation in operations}) > 1:
                    fail(f"some overloads of its operation {name} return a promise type and others do not")
                exposure = {
                    (
                        operation.extended_attributes.get("Exposed"),
                        "SecureContext" in operation.extended_attributes,
                        "Experimental" in operation.extended_attributes,
                    )
                    for operation in operations
                }
                if len(exposure) > 1:
                    fail(f"the overloads of its operation {name} are exposed differently")
            overloads = [
                RustOperation(operation, method_of(name, operation.extended_attributes)) for operation in operations
            ]
            if cpp_steps and len(overloads) > 1:
                # NB: The generated functions of the overloads are named after the number of each.
                for index, overload in enumerate(overloads):
                    overload.method = f"{overload.method}_{index}"
            for method in {overload.method for overload in overloads}:
                shared = [overload for overload in overloads if overload.method == method]
                if len(shared) == 1:
                    continue
                if static or len(shared) != 2:
                    fail(f"the overloads sharing the Rust method {method} must differ by one required parameter")
                shorter, longer = sorted(shared, key=lambda overload: len(overload.operation.parameters))
                short_parameters = shorter.operation.parameters
                long_parameters = longer.operation.parameters
                if len(long_parameters) != len(short_parameters) + 1:
                    fail(f"the overloads sharing the Rust method {method} must differ by one required parameter")
                indices = [
                    index
                    for index, parameter in enumerate(long_parameters)
                    if not parameter.optional
                    and not parameter.variadic
                    and long_parameters[:index] + long_parameters[index + 1 :] == short_parameters
                ]
                if len(indices) != 1 or shorter.operation.return_type != longer.operation.return_type:
                    fail(f"the overloads sharing the Rust method {method} must differ by one required parameter")
                index = indices[0]
                for overload in shared:
                    overload.omitted_parameter = long_parameters[index]
                    overload.omitted_parameter_index = index
                    overload.implementation_parameters = long_parameters
            sets.append(RustOperationSet(name, overloads, is_static=static))
        if static and any("FIXME" in operation.extended_attributes for operation in operations_of_interface):
            fail("it has static operations marked [FIXME], which the Rust bindings do not record yet")
        if not static:
            for operation in operations_of_interface:
                is_unimplemented = "FIXME" in operation.extended_attributes and operation.name not in overload_sets
                if is_unimplemented and operation.name not in members.unimplemented_operation_names:
                    members.unimplemented_operation_names.append(operation.name)
        return sets

    members.operation_sets = operation_sets(static=False)
    if members.named_properties is not None:
        members.operation_sets.extend(
            RustOperationSet(operation.operation.name, [operation]) for operation in members.named_properties.operations
        )
    members.static_operation_sets = operation_sets(static=True)

    for constant in interface.constants:
        value = idl_integer_value(constant.value, constant.type.name) if constant.type.name in INTEGER_TYPES else None
        if value is None:
            fail(f"its constant {constant.name} is not an integer of the type {constant.type}")
        else:
            members.constants.append(RustConstant(constant.name, value))

    # NB: The spellings of a CSS descriptor or property are attributes with the same steps, which name the same methods.
    attribute_methods = {attribute.getter_method for attribute in members.attributes if attribute.event_type is None}
    attribute_methods.update(attribute.getter_method for attribute in members.static_attributes)
    attribute_methods.update(
        attribute.setter_method for attribute in members.attributes if attribute.setter_method is not None
    )
    methods = sorted(attribute_methods)
    # NB: An operation that acts as another, like Window.scrollTo() and scroll(), names its methods with [ImplementedAs].
    for sets in (members.operation_sets, members.static_operation_sets):
        methods.extend(
            sorted(
                {
                    overload.method
                    for operation_set in sets
                    for overload in operation_set.overloads
                    if not overload.is_default_to_json
                }
            )
        )
    if members.stringifier is not None and members.stringifier.defines_method:
        methods.append(members.stringifier.method)
    if members.indexed_property_getter is not None:
        methods.append(members.indexed_property_getter.operation.method)
    if members.indexed_property_setter is not None:
        methods.extend(["set_value_of_new_indexed_property", "set_value_of_existing_indexed_property"])
    methods.extend(constructor.method for constructor in members.constructors)
    repeated_methods = sorted({method for method in methods if methods.count(method) > 1})
    if repeated_methods:
        fail(f"more than one of its members has the Rust method {repeated_methods}")

    return members
