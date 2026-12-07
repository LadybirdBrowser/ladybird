/*
 * Copyright (c) 2024, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/Bindings/HostDefined.h>
#include <LibWeb/Bindings/PrincipalHostDefined.h>
#include <LibWeb/Bindings/WrapperWorld.h>

namespace Web::Bindings {

GC_DEFINE_ALLOCATOR(HostDefined);

HostDefined::HostDefined(GC::Ref<WrapperWorld> wrapper_world, GC::Ref<PrincipalHostDefined> principal_host_defined)
    : wrapper_world(wrapper_world)
    , m_principal_host_defined(principal_host_defined)
{
}

HostDefined::HostDefined(GC::Ref<WrapperWorld> wrapper_world)
    : wrapper_world(wrapper_world)
{
}

HostDefined::~HostDefined() = default;

PrincipalHostDefined& HostDefined::principal_host_defined()
{
    if (!m_principal_host_defined)
        return as<PrincipalHostDefined>(*this);
    return *m_principal_host_defined;
}

void HostDefined::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(wrapper_world);
    visitor.visit(m_principal_host_defined);
}

}
