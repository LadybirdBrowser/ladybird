# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause


from Utils.webidl_parser import Interface


def interface_supports_named_properties(interface: Interface) -> bool:
    return interface.named_property_getter is not None and "Global" in interface.extended_attributes


def verify_cpp_special_operations(interface: Interface) -> None:
    """crate::bindings::platform_object finds the indexed properties of a form element and of a select element, and runs
    the indexed property setter of a select element, the only interfaces implemented in C++ with them."""
    if interface.indexed_property_getter is not None and interface.name not in ("HTMLFormElement", "HTMLSelectElement"):
        raise RuntimeError(f"Unsupported indexed property getter on '{interface.name}', which is implemented in C++")
    setter = interface.indexed_property_setter
    if setter is not None:
        if interface.name != "HTMLSelectElement":
            raise RuntimeError(
                f"Unsupported indexed property setter on '{interface.name}', which is implemented in C++"
            )
        if setter.name:
            raise RuntimeError(f"Unsupported indexed property setter with an identifier on '{interface.name}'")
    if interface.named_property_setter is not None:
        raise RuntimeError(f"Unsupported named property setter on '{interface.name}', which is implemented in C++")
    if interface.named_property_deleter is not None:
        raise RuntimeError(f"Unsupported named property deleter on '{interface.name}', which is implemented in C++")
