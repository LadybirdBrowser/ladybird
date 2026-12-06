/*
 * Copyright (c) 2025, Miguel Sacristán Izcue <miguel_tete17@hotmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/TrustedTypes/TrustedTypePolicy.h>
#include <LibWeb/TrustedTypes/TrustedTypePolicyFactory.h>

namespace Web::TrustedTypes {

extern "C" {
// Defined in Bindings/Rust/src/trusted_types/trusted_type_policy_factory.rs.
TrustedTypePolicyFactory* web_rust_trusted_types_create_trusted_type_policy_factory(HTML::EnvironmentSettingsObject&);
TrustedTypePolicy* web_rust_trusted_types_trusted_type_policy_factory_default_policy(TrustedTypePolicyFactory*);
}

GC::Ref<TrustedTypePolicyFactory> TrustedTypePolicyFactory::create(HTML::EnvironmentSettingsObject& settings_object)
{
    return *web_rust_trusted_types_create_trusted_type_policy_factory(settings_object);
}

GC::Ptr<TrustedTypePolicy> TrustedTypePolicyFactory::default_policy() const
{
    return web_rust_trusted_types_trusted_type_policy_factory_default_policy(const_cast<TrustedTypePolicyFactory*>(this));
}

}
