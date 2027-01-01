/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Badge.h>
#include <AK/HashMap.h>
#include <AK/Noncopyable.h>
#include <AK/Vector.h>
#include <AK/Weakable.h>
#include <LibFetch/Fetch/Engine/FetchEngineRecord.h>
#include <LibGC/Function.h>
#include <LibGC/Ptr.h>
#include <LibGC/Root.h>
#include <LibGC/Weak.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWebCommon/Fetch/Engine/Ids.h>
#include <LibWebCommon/Fetch/Infrastructure/FetchControllerToken.h>

namespace Web::Fetch::Infrastructure {

// Tracks one agent's controllers by token and roots each started fetch's controller until the fetch ends.
class WEB_API FetchControllerRegistry : public Weakable<FetchControllerRegistry> {
    AK_MAKE_NONCOPYABLE(FetchControllerRegistry);
    AK_MAKE_NONMOVABLE(FetchControllerRegistry);

public:
    FetchControllerRegistry();

    [[nodiscard]] u64 id() const { return m_id; }

    [[nodiscard]] FetchControllerToken add(Badge<FetchController>, FetchController&);
    void remove(Badge<FetchController>, FetchControllerToken);

    [[nodiscard]] GC::Ptr<FetchController> find(FetchControllerToken) const;

    [[nodiscard]] Vector<GC::Root<FetchController>> controllers() const;
    [[nodiscard]] bool has_unfinished_keepalive_fetch() const;

    // Keeps the controller of a fetch that has started alive until the fetch is released.
    void root_fetch(Engine::FetchId, GC::Ref<FetchController>);
    // Does nothing for a fetch it does not root.
    void release_fetch(Engine::FetchId);
    [[nodiscard]] bool roots(FetchControllerToken) const;

private:
    u64 m_id { 0 };
    HashMap<u64, GC::Weak<FetchController>> m_controllers;

    HashMap<Engine::FetchId, GC::Root<FetchController>> m_rooted_fetches;
};

}
