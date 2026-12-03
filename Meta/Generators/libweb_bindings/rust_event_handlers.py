# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

# The event handler IDL attributes of the event target interfaces implemented in C++, which the Rust bindings implement
# without the IDL saying so: https://html.spec.whatwg.org/multipage/webappapis.html#event-handler-idl-attributes
#
# Every event handler IDL attribute of such an interface whose shape the Rust bindings handle is one. Its getter and
# setter get and set the event handler of the C++ EventTarget, as the C++ implementations of the mixins and interfaces
# did. The Rust bindings number the attributes in the order of the modules and of the attributes of each interface,
# and the C++ bindings define each on its interface prototype object, or on the global object for a global interface,
# through one entry point that takes that number, at the place of the attribute. For an interface that is neither a
# node interface nor a global interface, it also takes the wrapper host class of the interface, by which the getter
# and the setter check the this value.

from typing import Dict
from typing import List
from typing import Optional
from typing import Tuple

from Generators.libweb_bindings.context import GenerationContext
from Generators.libweb_bindings.rust_reflection import is_element_interface
from Generators.libweb_bindings.rust_reflection import rust_string_literal
from Generators.libweb_bindings.rust_types import global_scope_event_target_flag
from Generators.libweb_bindings.rust_types import node_class_name
from Generators.libweb_bindings.wrappers import wrapper_host_class_name
from Utils.webidl_parser import Attribute
from Utils.webidl_parser import Interface

# The C++ entry point that defines an event handler IDL attribute on an interface prototype object or a global object,
# given its number.
DEFINE_EVENT_HANDLER_ATTRIBUTE_ENTRY_POINT = "web_rust_define_event_handler_attribute"

# The types of event handler IDL attributes, as the typedefs EventHandler, OnErrorEventHandler and
# OnBeforeUnloadEventHandler resolve.
EVENT_HANDLER_TYPES = {"EventHandlerNonNull", "OnErrorEventHandlerNonNull", "OnBeforeUnloadEventHandlerNonNull"}

# The extended attributes that an event handler IDL attribute implemented in Rust can have.
SUPPORTED_EXTENDED_ATTRIBUTES = {"Exposed", "LegacyLenientThis", "SecureContext"}

# The event handler event types that are not the name of their event handler IDL attribute without its "on" prefix.
EVENT_TYPES = {
    "onwebkitanimationend": "webkitAnimationEnd",
    "onwebkitanimationiteration": "webkitAnimationIteration",
    "onwebkitanimationstart": "webkitAnimationStart",
    "onwebkittransitionend": "webkitTransitionEnd",
}

# The event handler event types of the attributes of particular interfaces that are not the name of their attribute
# without its "on" prefix.
INTERFACE_EVENT_TYPES = {
    ("SVGAnimationElement", "onbegin"): "beginEvent",
    ("SVGAnimationElement", "onend"): "endEvent",
    ("SVGAnimationElement", "onrepeat"): "repeatEvent",
}


def is_event_handler_in_rust(interface: Interface, attribute: Attribute, context: GenerationContext) -> bool:
    """Whether the Rust bindings implement an event handler IDL attribute of an interface implemented in C++."""
    if attribute.type.name not in EVENT_HANDLER_TYPES or not attribute.type.nullable or attribute.readonly:
        return False
    if not attribute.name.startswith("on") or set(attribute.extended_attributes) - SUPPORTED_EXTENDED_ATTRIBUTES:
        return False
    if interface.extended_attributes.get("ImplementedIn") == "Rust":
        return False
    return is_event_target_interface(interface, context)


def is_event_target_interface(interface: Interface, context: GenerationContext) -> bool:
    ancestor: Optional[Interface] = interface
    while ancestor is not None:
        if ancestor.name == "EventTarget":
            return True
        ancestor = context.interfaces.get(ancestor.parent_name)
    return False


def checks_host_class(interface: Interface, context: GenerationContext) -> bool:
    """Whether the getter and the setter of the event handler IDL attributes of an interface check the this value by
    the wrapper host class of the interface, which the C++ bindings pass when they define the attribute."""
    return node_class_name(interface, context) is None and global_scope_event_target_flag(interface) is None


def define_event_handler_attribute_call(interface: Interface, attribute: Attribute, context: GenerationContext) -> str:
    """The C++ call that defines an event handler IDL attribute on `object`."""
    number = event_handler_attribute_number(interface, attribute, context)
    host_class = f"&{wrapper_host_class_name(interface)}" if checks_host_class(interface, context) else "nullptr"
    return f"{DEFINE_EVENT_HANDLER_ATTRIBUTE_ENTRY_POINT}(&vm, &realm, &object, {number}, {host_class});"


DEFINE_EVENT_HANDLER_ATTRIBUTE_DECLARATION = (
    f'extern "C" void {DEFINE_EVENT_HANDLER_ATTRIBUTE_ENTRY_POINT}(void* vm, void* realm, void* object, size_t number, '
    "JSHostClass const* host_class);\n\n"
)


def event_type(interface: Interface, attribute: Attribute) -> str:
    """The event handler event type of an event handler IDL attribute."""
    return INTERFACE_EVENT_TYPES.get(
        (interface.name, attribute.name), EVENT_TYPES.get(attribute.name, attribute.name.removeprefix("on"))
    )


def mixin_attribute_names(context: GenerationContext, name: str) -> set[str]:
    mixin = context.mixins.get(name)
    if mixin is None:
        return set()
    return {attribute.name for attribute in mixin.regular_attributes}


def event_handler_owner(interface: Interface, attribute: Attribute, context: GenerationContext) -> str:
    """The libweb_bindings_rust EventHandlerOwner of an attribute: the event target whose event handler it gets and
    sets, given the object it is on."""
    if interface.name == "HTMLElement" and attribute.name in mixin_attribute_names(context, "GlobalEventHandlers"):
        return "HTMLElement"
    if is_element_interface(interface, context) and attribute.name in mixin_attribute_names(
        context, "WindowEventHandlers"
    ):
        return "BodyOrFrameSet"
    if interface.name == "DedicatedWorkerGlobalScope" and attribute.name == "onmessage":
        return "DedicatedWorkerGlobalScopeMessage"
    return "Object"


# The event handler IDL attributes of the context that the generator runs with, with the number of each by its
# interface and its name, which are worked out once.
_event_handler_attributes: Optional[
    Tuple[GenerationContext, List[Tuple[Interface, Attribute]], Dict[Tuple[str, str], int]]
] = None


def _event_handler_attributes_of(
    context: GenerationContext,
) -> Tuple[List[Tuple[Interface, Attribute]], Dict[Tuple[str, str], int]]:
    global _event_handler_attributes
    if _event_handler_attributes is None or _event_handler_attributes[0] is not context:
        attributes = []
        for module in context.modules:
            interface = module.interface
            if interface is None:
                continue
            for attribute in interface.regular_attributes:
                if is_event_handler_in_rust(interface, attribute, context):
                    attributes.append((interface, attribute))
        numbers = {(interface.name, attribute.name): number for number, (interface, attribute) in enumerate(attributes)}
        _event_handler_attributes = (context, attributes, numbers)
    return _event_handler_attributes[1], _event_handler_attributes[2]


def event_handler_attribute_number(interface: Interface, attribute: Attribute, context: GenerationContext) -> int:
    return _event_handler_attributes_of(context)[1][(interface.name, attribute.name)]


def write_rust_event_handler_attributes(out, context: GenerationContext) -> None:
    """The table of the event handler IDL attributes, crate::bindings::event_handlers::EVENT_HANDLER_ATTRIBUTES, with a
    line for each."""
    lines = []
    for number, (interface, attribute) in enumerate(_event_handler_attributes_of(context)[0]):
        class_name = node_class_name(interface, context)
        flag = global_scope_event_target_flag(interface)
        if class_name is not None:
            receiver = f"Node(C::{class_name})"
        elif interface.name == "Window":
            receiver = "Window"
        elif flag is not None:
            receiver = f"GlobalScope(F::{flag})"
        else:
            receiver = "Object"
        arguments = [
            receiver,
            rust_string_literal(interface.namespaced_name),
            rust_string_literal(attribute.name),
            rust_string_literal(event_type(interface, attribute)),
            f"O::{event_handler_owner(interface, attribute, context)}",
        ]
        entry = f"E::new({', '.join(arguments)})"
        if "LegacyLenientThis" in attribute.extended_attributes:
            entry += ".with_legacy_lenient_this()"
        lines.append(f"        {number} => {entry},\n")

    out.write(
        """
/// The event handler IDL attributes of the event target interfaces implemented in C++, by the numbers by which the C++
/// bindings define them (see bindings/event_handlers.rs).
pub(crate) mod event_handler_attributes {
    use crate::bindings::event_handlers::EventHandlerAttribute as E;
    use crate::bindings::event_handlers::EventHandlerOwner as O;
    use crate::bindings::event_handlers::EventHandlerReceiver::{GlobalScope, Node, Object, Window};
    use libweb_rust::dom::event_target as F;
    use crate::bindings::event_handlers::event_handler_attributes;
    use libweb_rust::dom::node_class::NodeClassId as C;

    event_handler_attributes! {
"""
    )
    out.write("".join(lines))
    out.write("    }\n}\n")
