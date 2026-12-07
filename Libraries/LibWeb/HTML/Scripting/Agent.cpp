/*
 * Copyright (c) 2025, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/Scripting/Agent.h>
#include <LibWeb/HTML/Scripting/Environments.h>

namespace Web::HTML {

Bindings::WrapperWorld& Agent::main_world()
{
    if (!m_main_world)
        m_main_world = GC::Heap::the().allocate<Bindings::WrapperWorld>(Bindings::WrapperWorld::Type::Main);
    return *m_main_world;
}

Bindings::WrapperWorld const& Agent::main_world() const
{
    return const_cast<Agent&>(*this).main_world();
}

void Agent::spin_event_loop_until(GC::Root<GC::Function<bool()>> goal_condition)
{
    event_loop->spin_until(*goal_condition);
}

NonnullRefPtr<ScriptAbortHandle> Agent::script_abort_handle()
{
    if (!m_script_abort_handle)
        m_script_abort_handle = ScriptAbortHandle::create();
    return *m_script_abort_handle;
}

void Agent::detach_script_abort_handle()
{
    if (m_script_abort_handle)
        m_script_abort_handle->detach();
}

// NB: Every agent has a thread of its own, which runs no other agent while it has one.
static thread_local Agent* s_surrounding_agent;

Agent& surrounding_agent()
{
    VERIFY(s_surrounding_agent);
    return *s_surrounding_agent;
}

void set_surrounding_agent(Agent* agent)
{
    s_surrounding_agent = agent;
}

// https://html.spec.whatwg.org/multipage/webappapis.html#relevant-agent
// NB: Every agent has a thread and a heap of its own, so an object of a heap is only ever reached on the thread of its
//     agent, and its relevant agent is the surrounding agent.
Agent& relevant_agent(WindowOrWorkerGlobalScopeMixin const&)
{
    // The relevant agent for a platform object platformObject is platformObject's relevant Realm's agent.
    // Spec Note: This pointer is not yet defined in the JavaScript specification; see tc39/ecma262#1357.
    return surrounding_agent();
}

// NB: The agent of the realm of the settings object, which is the relevant agent of its global object.
Agent& relevant_agent(EnvironmentSettingsObject const&)
{
    return surrounding_agent();
}

Agent& relevant_agent(DOM::Node const&)
{
    return surrounding_agent();
}

}
