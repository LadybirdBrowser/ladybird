# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

# The objects that the bindings create in each realm on first use, which the Rust bindings keep by their kind and name
# (Libraries/LibWeb/Bindings/Rust/src/bindings/intrinsics.rs): the interface prototype objects and the interface
# objects of the interfaces implemented in C++, the namespace objects and the iterator prototype objects. The generated
# create function of each remembers it in the realm the first time the Rust bindings are asked for it.


def ensure_intrinsic_call(kind: str, create_function: str, name: str, realm_pointer: str = "&realm") -> str:
    """The C++ call that returns the JSObject* of the kind and name in the realm, created by the create function."""
    return (
        f'web_bindings_ensure_intrinsic({realm_pointer}, IntrinsicKind::{kind}, "{name}"_utf16_fly_string.raw_identity(), '
        f"{create_function})"
    )


def ensure_prototype(prototype_class: str, name: str, realm_pointer: str = "&realm") -> str:
    """The C++ expression that is the JS::Object& of the interface prototype object, or the iterator prototype object, of
    the generated prototype class in the realm."""
    call = ensure_intrinsic_call(
        "Prototype", f"create_web_prototype_and_constructor<{prototype_class}>", name, realm_pointer
    )
    return f"(*JS::HostABI::object_from_abi({call}))"


def ensure_constructor(prototype_class: str, name: str, realm_pointer: str = "&realm") -> str:
    """The C++ expression that is the JS::FunctionObject& of the interface object of the interface of the generated
    prototype class in the realm."""
    call = ensure_intrinsic_call(
        "Constructor", f"create_web_prototype_and_constructor<{prototype_class}>", name, realm_pointer
    )
    return f"static_cast<JS::FunctionObject&>(*JS::HostABI::object_from_abi({call}))"


def ensure_namespace(namespace_class: str, name: str, realm_pointer: str = "&realm") -> str:
    """The C++ expression that is the JS::Object& of the namespace object of the namespace class in the realm."""
    call = ensure_intrinsic_call("Namespace", f"create_web_namespace<{namespace_class}>", name, realm_pointer)
    return f"(*JS::HostABI::object_from_abi({call}))"
