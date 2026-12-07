/*
 * Copyright (c) 2024, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/RefPtr.h>
#include <LibGC/Cell.h>
#include <LibGC/CellAllocator.h>
#include <LibGC/Ptr.h>
#include <LibJS/Runtime/Realm.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::Bindings {

class PrincipalHostDefined;

class WEB_API HostDefined : public GC::Cell {
    GC_CELL(HostDefined, GC::Cell);
    GC_DECLARE_ALLOCATOR(HostDefined);

public:
    virtual ~HostDefined() override;

    template<typename T>
    bool fast_is() const = delete;

    virtual bool is_principal_host_defined() const { return false; }

    GC::Ref<WrapperWorld> wrapper_world;

    // NB: The host defined data of the principal realm of the realm,
    //     https://whatpr.org/html/9893/webappapis.html#concept-realm-principal-realm, which is the realm itself for a
    //     principal realm.
    [[nodiscard]] PrincipalHostDefined& principal_host_defined();

protected:
    HostDefined(GC::Ref<WrapperWorld>, GC::Ref<PrincipalHostDefined> principal_host_defined);
    // NB: For a PrincipalHostDefined, which is the host defined data of its own principal realm.
    explicit HostDefined(GC::Ref<WrapperWorld>);

    virtual void visit_edges(Cell::Visitor&) override;

private:
    // NB: Null for the host defined data of a principal realm.
    GC::Ptr<PrincipalHostDefined> m_principal_host_defined;
};

// LibWeb is the only producer of a realm's [[HostDefined]] field, and it always stores a HostDefined there.
[[nodiscard]] inline HostDefined& host_defined_of(JS::Realm& realm)
{
    auto host_defined = realm.host_defined();
    VERIFY(host_defined);
    return static_cast<HostDefined&>(*host_defined);
}

}
