/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <AK/Atomic.h>
#include <LibGC/WeakInlines.h>
#include <LibWeb/Fetch/Infrastructure/FetchController.h>
#include <LibWeb/Fetch/Infrastructure/FetchControllerRegistry.h>

namespace Web::Fetch::Infrastructure {

static Atomic<u64> s_next_registry_id { 1 };
static Atomic<u64> s_next_serial { 1 };

FetchControllerRegistry::FetchControllerRegistry()
    : m_id(s_next_registry_id.fetch_add(1))
{
}

FetchControllerToken FetchControllerRegistry::add(Badge<FetchController>, FetchController& controller)
{
    FetchControllerToken token { m_id, s_next_serial.fetch_add(1) };
    m_controllers.set(token.serial(), controller);
    return token;
}

void FetchControllerRegistry::remove(Badge<FetchController>, FetchControllerToken token)
{
    VERIFY(token.registry_id() == m_id);
    m_controllers.remove(token.serial());
}

GC::Ptr<FetchController> FetchControllerRegistry::find(FetchControllerToken token) const
{
    VERIFY(token.registry_id() == m_id);
    auto controller = m_controllers.get(token.serial());
    if (!controller.has_value())
        return nullptr;
    return controller->ptr();
}

Vector<GC::Root<FetchController>> FetchControllerRegistry::controllers() const
{
    Vector<GC::Root<FetchController>> controllers;
    controllers.ensure_capacity(m_controllers.size());
    for (auto const& entry : m_controllers) {
        if (auto controller = entry.value.ptr())
            controllers.unchecked_append(GC::make_root(*controller));
    }
    return controllers;
}

bool FetchControllerRegistry::has_unfinished_keepalive_fetch() const
{
    return any_of(m_controllers, [](auto const& entry) {
        auto controller = entry.value.ptr();
        return controller && controller->is_keepalive_and_unfinished();
    });
}

void FetchControllerRegistry::root_fetch(Engine::FetchId fetch_id, GC::Ref<FetchController> controller)
{
    auto result = m_rooted_fetches.set(fetch_id, GC::make_root(controller));
    VERIFY(result == HashSetResult::InsertedNewEntry);
}

void FetchControllerRegistry::release_fetch(Engine::FetchId fetch_id)
{
    m_rooted_fetches.remove(fetch_id);
}

bool FetchControllerRegistry::roots(FetchControllerToken token) const
{
    VERIFY(token.registry_id() == m_id);
    for (auto const& [fetch_id, controller] : m_rooted_fetches) {
        if (controller->token() == token)
            return true;
    }
    return false;
}

}
