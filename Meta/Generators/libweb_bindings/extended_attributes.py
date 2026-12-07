# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

from __future__ import annotations

from Generators.libweb_bindings.includes import GeneratedIncludes


def wrap_with_extended_attribute_exposure_checks(
    includes: GeneratedIncludes,
    extended_attributes: dict[str, str],
    text: str,
    experimental_name: str | None = None,
) -> str:
    if "SecureContext" in extended_attributes:
        includes.add("LibWeb/Bindings/PrincipalHostDefined.h")
        text = text.replace("\n", "\n    ")
        text = f"""    if (HTML::is_secure_context(Bindings::principal_host_defined_environment_settings_object(realm))) {{
    {text}    }}
"""

    if extended_attributes.get("Exposed") == "Window":
        includes.add("LibWeb/HTML/Scripting/Environments.h")
        includes.add("LibWeb/HTML/Window.h")
        text = text.replace("\n", "\n    ")
        text = f"""    if (is<HTML::Window>(HTML::principal_realm_settings_object(realm).global_object_impl())) {{
    {text}    }}
"""

    if "NavigatorCompatibilityMode" in extended_attributes:
        # Only the named engine has this member, so it exists only while the navigator claims to be that engine.
        includes.add("LibWeb/Loader/ResourceLoader.h")
        includes.add("LibWebCommon/Loader/NavigatorCompatibilityMode.h")
        mode = extended_attributes["NavigatorCompatibilityMode"]
        text = text.replace("\n", "\n    ")
        text = f"""    if (ResourceLoader::navigator_compatibility_mode() == NavigatorCompatibilityMode::{mode}) {{
    {text}    }}
"""

    if "Experimental" in extended_attributes:
        # The name is what a site-compatibility rule lists to expose this member for the sites it matches.
        if experimental_name is None:
            raise ValueError("[Experimental] members need a name for site-compatibility rules")
        includes.add("LibWeb/Bindings/PrincipalHostDefined.h")
        includes.add("LibWeb/HTML/WindowOrWorkerGlobalScope.h")
        text = text.replace("\n", "\n    ")
        text = f"""    if (HTML::WindowOrWorkerGlobalScopeMixin::expose_experimental_interface(Bindings::principal_host_defined_environment_settings_object(realm), "{experimental_name}"sv)) {{
    {text}    }}
"""

    return text
