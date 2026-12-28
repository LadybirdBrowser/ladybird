# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

# The interface objects, interface prototype objects, namespace objects and iterator prototype objects of every
# interface, and the properties of the global objects that expose them, which the Rust bindings create in a realm on
# first use. This module writes what each of them is to the module `interface_objects` of Bindings/RustBindings.rs: a
# static table of definitions by the value of Web::Bindings::InterfaceName, with the functions that define the
# properties of each object, which Libraries/LibWeb/Bindings/Rust/src/bindings/intrinsics.rs walks. It writes the host
# classes of the wrappers of every interface, and of the default iterator objects of the interfaces implemented in Rust,
# to the module `wrapper_classes`, with the tables by which the bindings create the wrappers of the interfaces
# implemented in C++ and find the interface of a node.

from typing import Dict
from typing import List
from typing import Optional
from typing import TextIO
from typing import Tuple

from Generators.libweb_bindings import overload_resolution
from Generators.libweb_bindings.constants import CONSTANT_CPP_TYPES
from Generators.libweb_bindings.context import GenerationContext
from Generators.libweb_bindings.intrinsics import InterfaceSets
from Generators.libweb_bindings.intrinsics import lookup_legacy_constructor
from Generators.libweb_bindings.intrinsics import should_have_interface_object
from Generators.libweb_bindings.named_and_indexed_properties import interface_supports_named_properties
from Generators.libweb_bindings.named_and_indexed_properties import verify_cpp_special_operations
from Generators.libweb_bindings.overload_resolution import parameter_list_length
from Generators.libweb_bindings.property_keys import legacy_window_aliases
from Generators.libweb_bindings.rust_bindings import VALUE_ITERATOR_PROPERTIES
from Generators.libweb_bindings.rust_bindings import rust_host_class_flag
from Generators.libweb_bindings.rust_bindings import write_rust_host_class
from Generators.libweb_bindings.rust_bindings import write_rust_interface_object_initialization
from Generators.libweb_bindings.rust_bindings import write_rust_wrapper_host_class
from Generators.libweb_bindings.rust_event_handlers import event_handler_attribute_number
from Generators.libweb_bindings.rust_event_handlers import is_event_handler_in_rust
from Generators.libweb_bindings.rust_members import rust_members
from Generators.libweb_bindings.rust_reflection import is_reflected_in_rust
from Generators.libweb_bindings.rust_reflection import reflected_attribute_number
from Generators.libweb_bindings.rust_static_properties import StaticProperties
from Generators.libweb_bindings.rust_static_properties import all_of
from Generators.libweb_bindings.rust_types import attribute_has_rust_steps
from Generators.libweb_bindings.rust_types import cpp_constructors
from Generators.libweb_bindings.rust_types import is_implemented_in_rust
from Generators.libweb_bindings.rust_types import node_class_name
from Generators.libweb_bindings.rust_types import rust_attribute_function
from Generators.libweb_bindings.rust_types import rust_attribute_has_definition_entry_point
from Generators.libweb_bindings.rust_types import rust_cpp_constructor_entry_point
from Generators.libweb_bindings.rust_types import rust_legacy_factory_function_entry_point
from Generators.libweb_bindings.rust_types import rust_member_definition_entry_point
from Generators.libweb_bindings.rust_types import rust_member_property
from Generators.libweb_bindings.rust_types import rust_static_member_property
from Generators.libweb_bindings.rust_types import without_rust_bindings
from Generators.libweb_bindings.wrappers import has_unforgeable_members
from Generators.libweb_bindings.wrappers import interface_needs_wrapper
from Generators.libweb_bindings.wrappers import interfaces_defining_unforgeable_members_on_wrapper
from Generators.libweb_bindings.wrappers import legacy_platform_object_info_fields
from Generators.libweb_bindings.wrappers import parent_interface
from Generators.libweb_bindings.wrappers import wrapper_host_class_flags
from Generators.libweb_bindings.wrappers import wrapper_host_class_hooks
from Generators.libweb_bindings.wrappers import wrapper_is_only_created_with_kept_shape
from Generators.libweb_bindings.wrappers import wrapper_name
from Utils.utils import title_case_to_snake_case
from Utils.webidl_parser import Interface

GLOBAL_INTERFACES = [
    "Window",
    "DedicatedWorkerGlobalScope",
    "SharedWorkerGlobalScope",
    "ServiceWorkerGlobalScope",
    "AudioWorkletGlobalScope",
]


def snake(interface: Interface) -> str:
    return title_case_to_snake_case(interface.name)


def upper(interface: Interface) -> str:
    return snake(interface).upper()


def integer_constant_value(token: str) -> int:
    """The value of the integer token of a constant, whose leading 0 means octal and leading 0x hexadecimal."""
    sign = -1 if token.startswith("-") else 1
    digits = token.removeprefix("-")
    if len(digits) > 1 and digits.startswith("0") and digits[1] not in "xX":
        return sign * int(digits, 8)
    return sign * int(digits, 0)


class Writer:
    def __init__(
        self,
        out: TextIO,
        context: GenerationContext,
        values: Dict[str, int],
        exposed_by_global: Dict[str, List[Interface]],
    ):
        self.out = out
        self.exposed_by_global = exposed_by_global
        self.context = context
        self.values = values
        self.immutable_prototypes = {
            ancestor.name
            for interface in context.interfaces.values()
            if "Global" in interface.extended_attributes
            for ancestor in context.inheritance_stack(interface)
        }

    def value(self, name: str) -> int:
        return self.values[name]

    def interface_name_of(self, name: Optional[str]) -> str:
        if not name:
            return "None"
        return f"Some({self.value(name)})"

    @staticmethod
    def exposure_condition(extended_attributes: dict, experimental_name: Optional[str]) -> Optional[str]:
        """The condition on the realm that the extended attributes expose a member, an interface or a namespace under:
        [Experimental], [NavigatorCompatibilityMode], [Exposed=Window] and [SecureContext], checked in that order."""
        conditions = []
        if "Experimental" in extended_attributes:
            if experimental_name is None:
                raise ValueError("[Experimental] members need a name for site-compatibility rules")
            conditions.append(f'realm_exposes_experimental_member(realm, "{experimental_name}")')
        if "NavigatorCompatibilityMode" in extended_attributes:
            mode = extended_attributes["NavigatorCompatibilityMode"]
            conditions.append(f"navigator_compatibility_mode_is(NavigatorCompatibilityMode::{mode})")
        if extended_attributes.get("Exposed") == "Window":
            conditions.append("realm_is_window(realm)")
        if "SecureContext" in extended_attributes:
            conditions.append("realm_is_secure_context(realm)")
        return all_of(conditions)

    def module_of(self, interface: Interface) -> str:
        return f"super::{snake(interface)}"

    def unforgeable_attribute_definition(self, interface: Interface, attribute) -> str:
        """The statement that defines an unforgeable attribute on a wrapper."""
        if not attribute_has_rust_steps(attribute):
            raise without_rust_bindings(interface, attribute.name)
        module = self.module_of(interface)
        getter = f"{module}::{rust_attribute_function(interface, attribute, 'getter')}"
        has_setter = (
            not attribute.readonly
            or "LegacyLenientSetter" in attribute.extended_attributes
            or "PutForwards" in attribute.extended_attributes
            or "Replaceable" in attribute.extended_attributes
        )
        setter = f"{module}::{rust_attribute_function(interface, attribute, 'setter')}" if has_setter else "None"
        if "CachedAccessor" in attribute.extended_attributes:
            raise RuntimeError(f"Unsupported [CachedAccessor] on '{interface.name}.{attribute.name}'")
        cached = "true" if "CachedAttribute" in attribute.extended_attributes else "false"
        return (
            f'define_unforgeable_attribute(vm, realm, object, {self.value(interface.name)}, "{attribute.name}", '
            f"{getter}, {setter}, {cached}, None);"
        )

    def member_definition(self, interface: Interface, member) -> str:
        """The statement that calls the function of the module of the interface that defines the member."""
        return (
            f"{self.module_of(interface)}::{rust_member_definition_entry_point(interface, member)}(vm, realm, object);"
        )

    def add_attributes(self, properties: StaticProperties, interface: Interface) -> None:
        for attribute in interface.regular_attributes:
            if "LegacyUnforgeable" in attribute.extended_attributes:
                continue
            condition = self.exposure_condition(attribute.extended_attributes, f"{interface.name}.{attribute.name}")
            if attribute_has_rust_steps(attribute):
                statement = None
                if rust_attribute_has_definition_entry_point(attribute):
                    statement = self.member_definition(interface, attribute)
                properties.add(f"{self.module_of(interface)}::{rust_member_property(attribute)}", condition, statement)
            elif is_reflected_in_rust(interface, attribute, self.context):
                number = reflected_attribute_number(interface, attribute, self.context)
                properties.add(f"reflected_attribute({number})", condition)
            elif is_event_handler_in_rust(interface, attribute, self.context):
                number = event_handler_attribute_number(interface, attribute, self.context)
                properties.add(f"event_handler_attribute({number})", condition)
            elif "FIXME" in attribute.extended_attributes:
                properties.add_unimplemented(attribute.name, condition)
            else:
                raise without_rust_bindings(interface, attribute.name)

    def add_operations(self, properties: StaticProperties, interface: Interface) -> None:
        for name, operations in overload_resolution.operation_overload_sets(interface).items():
            if any("LegacyUnforgeable" in operation.extended_attributes for operation in operations):
                continue
            operation = operations[0]
            properties.add(
                f"{self.module_of(interface)}::{rust_member_property(operation)}",
                self.exposure_condition(operation.extended_attributes, f"{interface.name}.{name}"),
            )
        for name, extended_attributes in self.unimplemented_operations(interface, unforgeable=False):
            properties.add_unimplemented(name, self.exposure_condition(extended_attributes, f"{interface.name}.{name}"))

    @staticmethod
    def unimplemented_operations(interface: Interface, unforgeable: bool) -> List[Tuple[str, dict]]:
        """The names and the extended attributes of the regular operations that are only marked [FIXME]."""
        unimplemented = {}
        implemented = overload_resolution.operation_overload_sets(interface).keys()
        for operation in interface.regular_operations:
            if (
                "FIXME" in operation.extended_attributes
                and ("LegacyUnforgeable" in operation.extended_attributes) == unforgeable
                and operation.name not in implemented
            ):
                unimplemented.setdefault(operation.name, operation.extended_attributes)
        return list(unimplemented.items())

    def add_stringifier(self, properties: StaticProperties, interface: Interface) -> None:
        if interface.stringifier is None or "LegacyUnforgeable" in interface.stringifier.extended_attributes:
            return
        properties.add(
            f"{self.module_of(interface)}::{rust_member_property(interface.stringifier)}",
            self.exposure_condition(interface.stringifier.extended_attributes, f"{interface.name}.toString"),
        )

    def unforgeable_member_definitions(self, interface: Interface) -> List[Tuple[Optional[str], str]]:
        """The statements that define the unforgeable members of the interface on a wrapper, each with the condition on
        the realm that it is exposed under, if there is one."""
        definitions = []
        for attribute in interface.regular_attributes:
            if "LegacyUnforgeable" not in attribute.extended_attributes:
                continue
            if "FIXME" in attribute.extended_attributes:
                definition = f'define_unimplemented_property(vm, object, "{attribute.name}");'
            else:
                definition = self.unforgeable_attribute_definition(interface, attribute)
            condition = self.exposure_condition(attribute.extended_attributes, f"{interface.name}.{attribute.name}")
            definitions.append((condition, definition))
        for name, operations in overload_resolution.operation_overload_sets(interface).items():
            if any("LegacyUnforgeable" in operation.extended_attributes for operation in operations):
                condition = self.exposure_condition(operations[0].extended_attributes, f"{interface.name}.{name}")
                definitions.append((condition, self.member_definition(interface, operations[0])))
        for name, extended_attributes in self.unimplemented_operations(interface, unforgeable=True):
            condition = self.exposure_condition(extended_attributes, f"{interface.name}.{name}")
            definitions.append((condition, f'define_unimplemented_property(vm, object, "{name}");'))
        stringifier = interface.stringifier
        if stringifier is not None and "LegacyUnforgeable" in stringifier.extended_attributes:
            condition = self.exposure_condition(stringifier.extended_attributes, f"{interface.name}.toString")
            definitions.append((condition, self.member_definition(interface, stringifier)))
        return definitions

    def add_special_operations(self, properties: StaticProperties, interface: Interface) -> None:
        def add(operation) -> None:
            if operation is not None and operation.name:
                properties.add(f"{self.module_of(interface)}::{rust_member_property(operation)}")

        if interface.indexed_property_getter is not None:
            add(interface.indexed_property_getter)
        add(interface.named_property_getter)
        if interface.indexed_property_getter is not None:
            properties.add("INDEXED_PROPERTIES_ITERATOR")
            if interface.iterable is not None and interface.iterable.key_type is None:
                for definition in VALUE_ITERATOR_PROPERTIES:
                    properties.add(definition)
        add(interface.named_property_setter)
        add(interface.named_property_deleter)

    @staticmethod
    def add_constants(properties: StaticProperties, interface: Interface) -> None:
        # https://webidl.spec.whatwg.org/#define-the-constants
        for constant in interface.constants:
            if constant.type.nullable or constant.type.name not in CONSTANT_CPP_TYPES:
                raise RuntimeError(f"Unsupported type '{constant.type.name}' of a constant")
            value = float(integer_constant_value(constant.value))
            properties.add(f'constant("{constant.name}", {value!r})')

    @staticmethod
    def add_unscopables(properties: StaticProperties, interface: Interface) -> None:
        names = []
        for attribute in interface.regular_attributes:
            if "FIXME" not in attribute.extended_attributes and "Unscopable" in attribute.extended_attributes:
                names.append(attribute.name)
        for name, operations in overload_resolution.operation_overload_sets(interface).items():
            if all("Unscopable" in operation.extended_attributes for operation in operations):
                names.append(name)
        if names:
            quoted = ", ".join(f'"{name}"' for name in names)
            properties.add(
                f'intrinsic("@@unscopables", |vm, realm| unscopables(vm, realm, &[{quoted}]))'
                ".with_attributes(Attribute::CONFIGURABLE)"
            )

    def add_members(self, properties: StaticProperties, interface: Interface) -> None:
        self.add_attributes(properties, interface)
        self.add_operations(properties, interface)
        self.add_stringifier(properties, interface)

    def write_cpp_interface(self, interface: Interface) -> None:
        """The functions that define the properties of the interface objects of an interface implemented in C++."""
        out = self.out
        name = snake(interface)
        id = self.value(interface.name)
        out.write(f"\n// {interface.name}\n\n")
        constructor_properties = StaticProperties("constructor")
        if interface.is_callback_interface:
            # https://webidl.spec.whatwg.org/#legacy-callback-interface-object
            constructor_properties.add("interface_object_length(0)")
            constructor_properties.add(f'interface_object_name("{interface.name}")')
            self.add_constants(constructor_properties, interface)
            properties = StaticProperties("object")
            properties.add(f'intrinsic("constructor", interface_object_accessor::<{id}>)')
            out.write(
                f"""fn initialize_{name}_prototype(vm: &Vm, realm: Gc<Realm>, object: Gc<Object>) {{
    set_interface_prototype_object_prototype(vm, realm, object, None);
{properties}}}
"""
            )
            write_rust_interface_object_initialization(
                out, f"initialize_{name}_constructor", None, constructor_properties
            )
            return

        properties = StaticProperties("object")
        if "Global" not in interface.extended_attributes:
            self.add_members(properties, interface)
            self.add_special_operations(properties, interface)
            if (
                (interface.iterable is not None and interface.iterable.key_type is not None)
                or interface.maplike
                or interface.setlike
            ):
                raise without_rust_bindings(interface, "the declarations of its pair iterable, maplike or setlike")
            self.add_constants(properties, interface)
            self.add_unscopables(properties, interface)
        properties.add(f'to_string_tag("{interface.namespaced_name}")')
        properties.add(f'intrinsic("constructor", interface_object_accessor::<{id}>)')
        out.write(f"fn initialize_{name}_prototype(vm: &Vm, realm: Gc<Realm>, object: Gc<Object>) {{\n")
        out.write(
            f"    set_interface_prototype_object_prototype(vm, realm, object, {self.interface_name_of(interface.parent_name)});\n"
        )
        if interface_supports_named_properties(interface):
            out.write(f"    object.set_prototype(vm, Some(named_properties_object(vm, realm, {id})));\n")
        out.write(f"{properties}}}\n")

        constructor_length = 0
        if interface.constructors:
            constructor_length = min(
                parameter_list_length(constructor.parameters) for constructor in interface.constructors
            )
        properties = constructor_properties
        properties.add(f"interface_object_length({constructor_length})")
        properties.add(f'interface_object_name("{interface.name}")')
        properties.add(f"interface_object_prototype::<{id}>()")
        self.add_constants(properties, interface)
        for attribute in interface.static_attributes:
            if "FIXME" not in attribute.extended_attributes:
                raise without_rust_bindings(interface, attribute.name)
            properties.add_unimplemented(
                attribute.name,
                self.exposure_condition(attribute.extended_attributes, f"{interface.name}.{attribute.name}"),
            )
        implemented = overload_resolution.operation_overload_sets(interface, static=True)
        for operation_name, operations in implemented.items():
            operation = operations[0]
            properties.add(
                f"{self.module_of(interface)}::{rust_static_member_property(operation)}",
                self.exposure_condition(operation.extended_attributes, f"{interface.name}.{operation_name}"),
            )
        defined = set()
        for operation in interface.static_operations:
            if (
                "FIXME" not in operation.extended_attributes
                or operation.name in implemented
                or operation.name in defined
            ):
                continue
            defined.add(operation.name)
            properties.add_unimplemented(operation.name, self.exposure_condition(operation.extended_attributes, None))
        parent = str(self.value(interface.parent_name)) if interface.parent_name else None
        write_rust_interface_object_initialization(out, f"initialize_{name}_constructor", parent, properties)

        if "Global" in interface.extended_attributes:
            self.write_global_object_initialization(interface)
        elif has_unforgeable_members(interface):
            out.write(f"\nfn define_{name}_unforgeable_members(vm: &Vm, realm: Gc<Realm>, object: Gc<Object>) {{\n")
            for condition, definition in self.unforgeable_member_definitions(interface):
                out.write(f"    {definition}\n" if condition is None else f"    if {condition} {{ {definition} }}\n")
            out.write("}\n")

    def write_global_object_initialization(self, interface: Interface) -> None:
        """Sets up the global object of a realm, a wrapper of the global: the members of the global's interface, which
        are properties of the global object itself, and the interfaces exposed on it."""
        out = self.out
        name = snake(interface)
        id = self.value(interface.name)
        properties = StaticProperties("object", is_global_object=True)
        visibility = ""
        if interface.name == "Window":
            visibility = "pub(crate) "
            for attribute in interface.regular_attributes:
                if "LegacyUnforgeable" in attribute.extended_attributes:
                    properties.add(
                        f'filled("{attribute.name}").with_attributes(UNFORGEABLE)',
                        self.exposure_condition(attribute.extended_attributes, f"{interface.name}.{attribute.name}"),
                        self.unforgeable_attribute_definition(interface, attribute),
                    )
            assert len(self.unforgeable_member_definitions(interface)) == len(properties.properties), (
                "the bindings only handle unforgeable attributes of a window"
            )
        else:
            assert not has_unforgeable_members(interface)
            self.add_exposed_interfaces(properties, interface.name)
        self.add_members(properties, interface)
        self.add_constants(properties, interface)
        if interface.name == "Window":
            # NB: Pages can see the order, and can take a chrome property at the end as a sign of a spoofed browser.
            properties.add(
                'intrinsic("chrome", make_chrome_object).with_attributes(OPERATION)',
                "realm_has_chrome_object(vm, realm)",
            )
            self.add_exposed_interfaces(properties, interface.name)

        out.write(
            f"\n{visibility}fn initialize_{name}_global_object(vm: &Vm, realm: Gc<Realm>, object: Gc<Object>) {{\n"
        )
        out.write(f"    object.set_prototype(vm, Some(interface_prototype_object(realm, {id})));\n")
        if interface.name == "Window":
            out.write(
                """
    // OPTIMIZATION: The Window wrapper becomes the internal prototype of its WindowProxy. Mark it as a prototype before
    //               it gets its many own properties so that attaching it does not copy them.
    object.convert_to_prototype_if_needed(vm);

"""
            )
        out.write(f"{properties}}}\n")

    def unforgeable_members_function(self, interface: Interface) -> Optional[str]:
        """The function that defines the unforgeable members of an interface and of the interfaces it inherits from on a
        new wrapper, which the bindings write for each interface whose chain has such members."""
        chain = interfaces_defining_unforgeable_members_on_wrapper(self.context, interface)
        if not chain:
            return None
        if len(chain) == 1:
            return f"define_{snake(chain[0])}_unforgeable_members"
        function = f"define_{snake(interface)}_and_inherited_unforgeable_members"
        self.out.write(f"\nfn {function}(vm: &Vm, realm: Gc<Realm>, object: Gc<Object>) {{\n")
        for ancestor in chain:
            self.out.write(f"    define_{snake(ancestor)}_unforgeable_members(vm, realm, object);\n")
        self.out.write("}\n")
        return function

    def write_html_constructor(self, interface: Interface) -> str:
        if interface.constructors[0].parameters:
            raise RuntimeError(f"Unsupported [HTMLConstructor] with parameters on '{interface.name}'")
        constant = f"{upper(interface)}_HTML_CONSTRUCTOR_INTERFACE"
        function = f"construct_{snake(interface)}"
        self.out.write(
            f"""
static {constant}: HtmlConstructorInterface = HtmlConstructorInterface {{
    name: "{interface.name}",
    interface_name: {self.value(interface.name)},
    element_class: NodeClassId::{interface.name},
}};

unsafe extern "C" fn {function}(_constructor: *mut c_void, new_target: *mut c_void) -> RawNativeFunctionResult {{
    // SAFETY: The runtime passes the new target of a construction, and the interface is this one.
    unsafe {{ construct_with_html_constructor(new_target, &{constant}) }}
}}
"""
        )
        return function

    def construct_steps(self, interface: Interface) -> str:
        if not interface.constructors or interface.is_callback_interface:
            return "None"
        module = self.module_of(interface)
        if is_implemented_in_rust(interface):
            return f"Some({module}::interface_object_construct_steps)"
        if cpp_constructors(interface):
            return f"Some({module}::{rust_cpp_constructor_entry_point(interface)})"
        return f"Some({self.write_html_constructor(interface)})"

    def write_definition(self, interface: Interface) -> None:
        out = self.out
        name = snake(interface)
        constant = upper(interface)
        if is_implemented_in_rust(interface):
            module = self.module_of(interface)
            initialize_prototype = f"{module}::initialize_prototype"
            initialize_constructor = f"{module}::initialize_constructor"
        else:
            initialize_prototype = f"initialize_{name}_prototype"
            initialize_constructor = f"initialize_{name}_constructor"
        construct = self.construct_steps(interface)
        immutable = "true" if interface.name in self.immutable_prototypes else "false"
        named_properties = "None"
        if interface_supports_named_properties(interface):
            named_properties = f"Some(create_{name}_named_properties_object)"
            self.write_named_properties_object(interface)
        legacy_factory_function = "None"
        legacy_constructor = lookup_legacy_constructor(interface)
        if legacy_constructor is not None:
            entry_point = rust_legacy_factory_function_entry_point(legacy_constructor.name)
            out.write(
                f"""
static {constant}_LEGACY_FACTORY_FUNCTION_METADATA: InterfaceObjectMetadata = InterfaceObjectMetadata {{
    namespaced_name: "{legacy_constructor.name}",
    construct: Some({self.module_of(interface)}::{entry_point}),
}};
static {constant}_LEGACY_FACTORY_FUNCTION_HOST_CLASS: JSHostClass =
    interface_object_host_class("{legacy_constructor.name}", &{constant}_LEGACY_FACTORY_FUNCTION_METADATA);
static {constant}_LEGACY_FACTORY_FUNCTION: LegacyFactoryFunctionDefinition = LegacyFactoryFunctionDefinition {{
    name: "{legacy_constructor.name}",
    length: {legacy_constructor.length},
    host_class: &{constant}_LEGACY_FACTORY_FUNCTION_HOST_CLASS,
}};
"""
            )
            legacy_factory_function = f"Some(&{constant}_LEGACY_FACTORY_FUNCTION)"
        unforgeable = "None"
        if not is_implemented_in_rust(interface):
            function = self.unforgeable_members_function(interface)
            if function is not None:
                unforgeable = f"Some({function})"
        elif has_unforgeable_members(interface):
            unforgeable = f"Some({self.module_of(interface)}::define_unforgeable_members)"
        out.write(
            f"""
static {constant}_METADATA: InterfaceObjectMetadata = InterfaceObjectMetadata {{
    namespaced_name: "{interface.namespaced_name}",
    construct: {construct},
}};
static {constant}_PROTOTYPE_HOST_CLASS: JSHostClass = interface_prototype_object_host_class("{interface.name}", {immutable});
static {constant}_CONSTRUCTOR_HOST_CLASS: JSHostClass = interface_object_host_class("{interface.name}", &{constant}_METADATA);
static {constant}: InterfaceDefinition = InterfaceDefinition {{
    name: "{interface.name}",
    prototype_host_class: &{constant}_PROTOTYPE_HOST_CLASS,
    constructor_host_class: &{constant}_CONSTRUCTOR_HOST_CLASS,
    initialize_prototype: {initialize_prototype},
    initialize_constructor: {initialize_constructor},
    create_named_properties_object: {named_properties},
    legacy_factory_function: {legacy_factory_function},
    define_unforgeable_members: {unforgeable},
}};
"""
        )

    def write_named_properties_object(self, interface: Interface) -> None:
        # NB: Window is the only [Global] interface with a named property getter, see
        #     crate::bindings::platform_object::create_window_named_properties_object().
        if interface.name != "Window":
            raise RuntimeError(f"{interface.name} would need a named properties object, which only Window has")
        name = snake(interface)
        self.out.write(
            f"""
/// https://webidl.spec.whatwg.org/#named-properties-object
fn create_{name}_named_properties_object(vm: &Vm, realm: Gc<Realm>) -> Gc<Object> {{
    let prototype = interface_prototype_object(realm, {self.value(interface.parent_name)});
    crate::bindings::platform_object::create_window_named_properties_object(vm, realm, prototype)
}}
"""
        )

    def write_namespace(self, interface: Interface, interfaces: List[Interface]) -> None:
        constant = upper(interface)
        owned = [
            owned_interface
            for owned_interface in interfaces
            if owned_interface.extended_attributes.get("LegacyNamespace") == interface.name
        ]
        entries = "".join(
            f'        ("{owned_interface.name}", interface_object_accessor::<{self.value(owned_interface.name)}>),\n'
            for owned_interface in owned
        )
        self.out.write(
            f"""
static {constant}: NamespaceDefinition = NamespaceDefinition {{
    initialize: {self.module_of(interface)}::initialize_namespace,
    interfaces: &[
{entries}    ],
}};
"""
        )

    def write_interface_exposures(self, interfaces: List[Interface]) -> None:
        """Writes the exposure set and the exposure conditions of every interface and namespace."""

        def entry(globals: List[int], extended_attributes: dict, name: str) -> str:
            secure_context = "true" if "SecureContext" in extended_attributes else "false"
            experimental = f'Some("{name}")' if "Experimental" in extended_attributes else "None"
            mode = "None"
            if "NavigatorCompatibilityMode" in extended_attributes:
                mode = f"Some(NavigatorCompatibilityMode::{extended_attributes['NavigatorCompatibilityMode']})"
            return f"""    InterfaceExposure {{
        globals: &[{", ".join(str(value) for value in globals)}],
        conditions: ExposureConditions {{ secure_context: {secure_context}, experimental_name: {experimental}, navigator_compatibility_mode: {mode} }},
    }},
"""

        exposed_names = {
            global_name: {interface.name for interface in exposed}
            for global_name, exposed in self.exposed_by_global.items()
        }
        entries = [entry([], {}, "")]
        for interface in interfaces:
            globals = [self.value(name) for name, exposed in exposed_names.items() if interface.name in exposed]
            entries.append(entry(globals, interface.extended_attributes, interface.name))
        self.out.write(
            f"""
/// Where each interface and namespace is exposed, by the value of its Web::Bindings::InterfaceName.
pub(crate) static INTERFACE_EXPOSURES: [InterfaceExposure; {len(entries)}] = [
{"".join(entries)}];
"""
        )

    def add_exposed_interfaces(self, properties: StaticProperties, global_name: str) -> None:
        """The properties of a global object that hold the interfaces and the namespaces exposed on it, which create
        their objects on the first get. The conditions are what the settings object of the realm has, which is the same
        in every world."""
        for interface in self.exposed_by_global[global_name]:
            id = self.value(interface.name)
            condition = self.exposure_condition(
                {name: value for name, value in interface.extended_attributes.items() if name != "Exposed"},
                interface.name,
            )
            if interface.is_namespace:
                properties.add(f'intrinsic("{interface.name}", namespace_object_accessor::<{id}>)', condition)
                continue
            if "LegacyNamespace" in interface.extended_attributes:
                continue
            if "LegacyNoInterfaceObject" in interface.extended_attributes:
                continue
            if not should_have_interface_object(interface):
                continue
            names = [interface.namespaced_name]
            if global_name == "Window":
                names.extend(legacy_window_aliases(interface))
            for name in names:
                properties.add(f'intrinsic("{name}", interface_object_accessor::<{id}>)', condition)
            legacy_constructor = lookup_legacy_constructor(interface)
            if legacy_constructor is not None:
                properties.add(
                    f'intrinsic("{legacy_constructor.name}", legacy_factory_function_accessor::<{id}>)', condition
                )


IMPORTS = """    use core::ffi::c_void;

    use libjs_rust::api::static_properties::{filled, intrinsic, static_property_table};
    use libjs_rust::api::{
        Attribute, Gc, JSHostClass, JSObject, Object, RawNativeFunctionResult, Realm, Vm, global_property_table,
        object_from_abi,
    };
    use libweb_rust::dom::node_class::NodeClassId;

    use crate::bindings::event_handlers::event_handler_attribute;
    use crate::bindings::interface::{
        NavigatorCompatibilityMode, define_unimplemented_property, interface_prototype_object,
        navigator_compatibility_mode_is, realm_exposes_experimental_member, realm_is_secure_context, realm_is_window,
        set_interface_object_prototype, set_interface_prototype_object_prototype,
    };
    use crate::bindings::intrinsics::{
        ExposureConditions, InterfaceDefinition, InterfaceExposure, InterfaceObjectMetadata,
        IntrinsicDefinition, IteratorPrototypeDefinition, LegacyFactoryFunctionDefinition, NamespaceDefinition,
        define_unforgeable_attribute, interface_object_accessor, interface_object_host_class,
        interface_prototype_object_host_class, legacy_factory_function_accessor, named_properties_object,
        namespace_object_accessor,
    };
    use crate::bindings::reflection::reflected_attribute;
    use crate::bindings::static_properties::{
        INDEXED_PROPERTIES_ITERATOR, OPERATION, UNFORGEABLE, VALUE_ITERATOR_ENTRIES, VALUE_ITERATOR_FOR_EACH, VALUE_ITERATOR_KEYS,
        VALUE_ITERATOR_VALUES, constant, global_object_exposes_shared_array_buffer, interface_object_length,
        interface_object_name, interface_object_prototype, to_string_tag, unscopables,
    };
    use crate::html::chrome_object::{make_chrome_object, realm_has_chrome_object};
    use crate::html::html_constructor::{HtmlConstructorInterface, construct_with_html_constructor};
"""


def write_rust_interface_objects(
    out: TextIO, context: GenerationContext, interface_sets: InterfaceSets, values: Dict[str, int]
) -> None:
    exposed_by_global = {
        "Window": interface_sets.window_exposed,
        "DedicatedWorkerGlobalScope": interface_sets.dedicated_worker_exposed,
        "SharedWorkerGlobalScope": interface_sets.shared_worker_exposed,
        "ServiceWorkerGlobalScope": interface_sets.service_worker_exposed,
        "AudioWorkletGlobalScope": interface_sets.audio_worklet_exposed,
    }
    writer = Writer(out, context, values, exposed_by_global)
    intrinsics = interface_sets.intrinsics
    out.write(
        f"""
/// The interface objects, interface prototype objects, namespace objects and iterator prototype objects of the
/// interfaces, by the value of their Web::Bindings::InterfaceName, which crate::bindings::intrinsics creates in a realm
/// on first use, and the setup of the global objects.
#[allow(
    clippy::too_many_lines,
    clippy::unreadable_literal,
    unused_imports,
    reason = "the generated tables and setups are long and hold the values of the IDL, and not every IDL uses every import"
)]
pub(crate) mod interface_objects {{
{IMPORTS}"""
    )
    for interface in intrinsics:
        if interface.is_namespace or is_implemented_in_rust(interface):
            continue
        writer.write_cpp_interface(interface)

    definitions = ["    IntrinsicDefinition::None,\n"]
    for interface in intrinsics:
        if interface.is_namespace:
            writer.write_namespace(interface, intrinsics)
            definitions.append(f"    IntrinsicDefinition::Namespace(&{upper(interface)}),\n")
        else:
            writer.write_definition(interface)
            definitions.append(f"    IntrinsicDefinition::Interface(&{upper(interface)}),\n")
    for index, interface in enumerate(intrinsics):
        assert values[interface.name] == index + 1
    out.write(
        f"""
/// The definitions by the value of Web::Bindings::InterfaceName.
pub(crate) static INTRINSIC_DEFINITIONS: [IntrinsicDefinition; {len(definitions)}] = [
{"".join(definitions)}];
"""
    )

    iterator_arms = []
    for interface in intrinsics:
        if not is_implemented_in_rust(interface) or interface.is_namespace:
            continue
        members = rust_members(interface)
        if members.pair_iterator is not None:
            iterator_arms.append(
                f"        {values[interface.name]} => &IteratorPrototypeDefinition {{ is_async: false, initialize: {writer.module_of(interface)}::initialize_iterator_prototype }},\n"
            )
        elif members.async_iterator is not None:
            iterator_arms.append(
                f"        {values[interface.name]} => &IteratorPrototypeDefinition {{ is_async: true, initialize: {writer.module_of(interface)}::initialize_async_iterator_prototype }},\n"
            )
    out.write(
        f"""
/// The definition of the iterator prototype object of the interface with a pair iterator or an asynchronously iterable
/// declaration that the value of Web::Bindings::InterfaceName names.
pub(crate) fn iterator_prototype_definition(interface_name: u16) -> &'static IteratorPrototypeDefinition {{
    match interface_name {{
{"".join(iterator_arms)}        _ => unreachable!("the interface has an iterator prototype object"),
    }}
}}
"""
    )

    writer.write_interface_exposures(intrinsics)

    arms = "".join(
        f"        {values[name]} => initialize_{title_case_to_snake_case(name)}_global_object(vm, realm, global),\n"
        for name in GLOBAL_INTERFACES
        if name != "Window"
    )
    out.write(
        f"""
/// The value of Web::Bindings::InterfaceName of CSSStyleSheet.
pub(crate) const CSS_STYLE_SHEET_INTERFACE_NAME: u16 = {values["CSSStyleSheet"]};

/// Sets up the global object of the realm, a wrapper of the global other than a window whose interface the value of
/// Web::Bindings::InterfaceName names: the interfaces exposed on it, and the members of that interface.
pub(crate) fn initialize_global_object(vm: &Vm, realm: Gc<Realm>, global: Gc<Object>, interface_name: u16) {{
    match interface_name {{
{arms}        _ => unreachable!("the interface is that of a global other than a window"),
    }}
}}
}}
"""
    )


WRAPPER_CLASSES_IMPORTS = """    use core::ffi::c_void;

    use libjs_rust::api::{
        JS_HOST_CLASS_IMMUTABLE_PROTOTYPE, JS_HOST_CLASS_IS_GLOBAL_OBJECT, JS_HOST_CLASS_IS_PLATFORM_OBJECT,
        JS_HOST_CLASS_NOT_CACHEABLE_FOR_INDEXED_PROPERTY_ABSENCE,
        JS_HOST_CLASS_NOT_CACHEABLE_FOR_PROPERTY_ABSENCE, JS_HOST_CLASS_OBJECT,
        JS_HOST_CLASS_REQUIRES_SLOW_ADD_OWN_PROPERTY, JSHostClass,
    };
    use libweb_rust::dom::event_target;
    use libweb_rust::dom::node_class::{NODE_CLASS_ID_COUNT, NodeClassId};

    use crate::bindings::interface::wrapper_host_class;
    use crate::bindings::platform_object::{
        LegacyPlatformObjectInfo, PLATFORM_OBJECT_HOST_CLASS_FLAGS, web_bindings_dom_exception_wrapper_hooks,
        web_bindings_global_platform_object_hooks, web_bindings_indexed_legacy_platform_object_hooks,
        web_bindings_legacy_platform_object_hooks, web_bindings_platform_object_hooks,
    };
"""


def write_cpp_wrapper_host_class(out: TextIO, context: GenerationContext, interface: Interface) -> None:
    """The class of the wrappers of an interface implemented in C++, with the LegacyPlatformObjectInfo of a legacy
    platform object."""
    verify_cpp_special_operations(interface)
    fields = legacy_platform_object_info_fields(context, interface)
    info_fields = [(field, "true") for field in fields] if fields is not None else None
    parent = parent_interface(context, interface)
    write_rust_host_class(
        out,
        f"{wrapper_name(interface).upper()}_HOST_CLASS",
        interface,
        f"&{wrapper_name(parent).upper()}_HOST_CLASS" if parent is not None else None,
        f"(&raw const {wrapper_host_class_hooks(context, interface)}).cast()",
        info_fields,
        " | ".join(rust_host_class_flag(flag) for flag in wrapper_host_class_flags(context, interface)),
        "",
    )


def write_node_interface_names(
    out: TextIO, table: str, documentation: str, interfaces: List[Interface], values: Dict[str, int]
) -> None:
    # NB: The C++ class of an interface's nodes has the interface's name, see node_class_name().
    rows = "".join(
        f"    table[NodeClassId::{interface.name}.index()] = {values[interface.name]};\n" for interface in interfaces
    )
    out.write(
        f"""
{documentation}pub(crate) static {table}: [u16; NODE_CLASS_ID_COUNT] = {{
    let mut table = [0; NODE_CLASS_ID_COUNT];
{rows}    table
}};
"""
    )


def write_rust_wrapper_classes(
    out: TextIO, context: GenerationContext, interface_sets: InterfaceSets, values: Dict[str, int]
) -> None:
    out.write(
        f"""
/// The host classes of the wrappers of the interfaces and of the default iterator objects of the interfaces implemented
/// in Rust, the table by which crate::bindings::intrinsics creates the wrappers of the interfaces implemented in C++,
/// and the tables by which crate::bindings::wrapper finds the interface of a node or a global.
#[allow(
    clippy::too_many_lines,
    unused_imports,
    reason = "the generated table is long, and not every IDL uses every import"
)]
pub(crate) mod wrapper_classes {{
{WRAPPER_CLASSES_IMPORTS}"""
    )
    interfaces = [module.interface for module in context.modules if module.interface is not None]
    cpp_interfaces = [
        interface
        for interface in interfaces
        if interface_needs_wrapper(interface) and not is_implemented_in_rust(interface)
    ]

    for interface in cpp_interfaces:
        write_cpp_wrapper_host_class(out, context, interface)
    for interface in interfaces:
        if is_implemented_in_rust(interface):
            write_rust_wrapper_host_class(out, context, interface)

    entries = ["None"] * (len(interface_sets.intrinsics) + 1)
    for interface in cpp_interfaces:
        entries[values[interface.name]] = f"Some(&{wrapper_name(interface).upper()}_HOST_CLASS)"
    rows = "".join(f"    {entry},\n" for entry in entries)
    out.write(
        f"""/// The wrapper classes of the interfaces implemented in C++, by the value of their Web::Bindings::InterfaceName.
pub(crate) static CPP_WRAPPER_CLASSES: [Option<&JSHostClass>; {len(entries)}] = [
{rows}];
"""
    )

    node_interfaces = [interface for interface in cpp_interfaces if node_class_name(interface, context) is not None]
    write_node_interface_names(
        out,
        "NODE_INTERFACE_NAMES",
        """/// The Web::Bindings::InterfaceName of the nodes of each class, by class id, or 0 for a class whose nodes do not
/// implement an interface of their own.
""",
        node_interfaces,
        values,
    )
    write_node_interface_names(
        out,
        "NODE_WRAPPER_INTERFACE_NAMES",
        """/// The Web::Bindings::InterfaceName of the wrappers of the nodes of each class, by class id, for a class whose
/// wrappers are created with nothing beyond the shape that their realm keeps for the wrappers of the interface,
/// once it keeps one, or 0 for any other class.
""",
        [interface for interface in node_interfaces if wrapper_is_only_created_with_kept_shape(context, interface)],
        values,
    )
    rows = "".join(
        f"    (event_target::EVENT_TARGET_IS_{title_case_to_snake_case(name).upper()}, {values[name]}),\n"
        for name in GLOBAL_INTERFACES
    )
    out.write(
        f"""
/// The EVENT_TARGET_* flag of the global objects of each interface, with its Web::Bindings::InterfaceName.
pub(crate) static GLOBAL_INTERFACE_NAMES: [(u8, u16); {len(GLOBAL_INTERFACES)}] = [
{rows}];

/// The value of Web::Bindings::InterfaceName of EventTarget.
pub(crate) const EVENT_TARGET_INTERFACE_NAME: u16 = {values["EventTarget"]};
}}
"""
    )
