/*
 * Copyright (c) 2021-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2023, Luke Wilde <lukew@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibURL/Origin.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/MutationObserver.h>
#include <LibWeb/Export.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/Scripting/Agent.h>
#include <LibWebCommon/HTML/CrossOriginIsolationMode.h>
#include <LibWebCommon/HTML/WorkerTypes.h>

namespace Web::Bindings {

class HostDefined;

// Sets up the agent of the current thread, with its VM, heap and event loop. Any thread that has none can host one,
// but a process has one window agent at most. What belongs to the process, such as the plugins, is not set up by this.
WEB_API void initialize_agent(HTML::AgentType);

// Agents that start after this inherit it.
WEB_API void set_collect_garbage_on_every_allocation_in_new_agents(bool);

// The size of the stack that a thread that hosts an agent should have at least, which its JavaScript engine needs.
WEB_API size_t agent_thread_stack_size();

// Turns logging every JavaScript exception where it is thrown on or off for every agent of the process.
WEB_API void set_log_all_javascript_exceptions(bool);

// Whether errors of the window agent keep long stack traces, for DevTools and WebDriver BiDi to list their frames.
WEB_API void set_keeps_long_stack_traces(bool);

// Ends the agent of the current thread: releases what it keeps outside its heap, runs the events queued on the thread,
// and destroys its VM and heap. The caller has run its closing steps and given up its roots. None of this ends the
// thread or the process, and the agent's thread has to be the one that calls it. Other agents carry on.
WEB_API void shut_down_agent();

// How many agents other than the window agent are alive in this process, on any thread.
WEB_API size_t worker_agent_count();

// Stops the script that runs in the agent of the current thread for good, as when its worker is terminated.
WEB_API void request_interrupt_of_surrounding_agent();

// Drops the hints that the JavaScript engine keeps for every thread of the process to compile scripts, as when the
// HTTP memory cache is cleared.
WEB_API void clear_javascript_jit_hints();

// Has the JavaScript engine of every thread of the process look up the system time zone again, once it changed.
WEB_API void clear_javascript_system_time_zone_cache();

// Creates a new realm in the agent of the current thread, whose global object is the wrapper of `global` in the realm.
// Given a browsing context, the global this binding is the browsing context's WindowProxy object for the wrapper world,
// or for the main world without one, which is created in the new realm if the browsing context has none yet. Without
// a browsing context, it is the global object.
// NB: Returns the realm execution context of the new realm, in a cell that the Rust bindings create and trace, in
//     Libraries/LibWeb/Bindings/Rust/src/html/environments.rs. Only they read it. The caller keeps it alive: the
//     environment settings object of the realm, or else the owner of a realm of a wrapper world.
WEB_API GC::Ref<GC::Cell> create_a_new_javascript_realm(HTML::CrossOriginIsolationMode agent_cluster_cross_origin_isolation_mode, GC::Ref<Wrappable> global, GC::Ptr<HTML::BrowsingContext> = nullptr, GC::Ptr<WrapperWorld> = nullptr);

// The object that the global object of the realm of a realm execution context from create_a_new_javascript_realm()
// wraps.
WEB_API Wrappable& global_of_realm_execution_context(GC::Cell& realm_execution_context);

// Sets the [[HostDefined]] field of the realm of a realm execution context from create_a_new_javascript_realm(), and
// lets the wrapper world of the realm remember its global object as the wrapper of its global.
WEB_API void set_host_defined_of_new_realm(GC::Cell& realm_execution_context, HostDefined&);

// Pushes a realm execution context from create_a_new_javascript_realm() onto the execution context stack. The caller
// keeps it alive until it pops it off again.
WEB_API void push_realm_execution_context(GC::Cell& realm_execution_context);

// The realm execution context of the realm that the window has in the wrapper world, a world other than the main one.
// The first call for the window and the world creates the realm, whose principal realm is the principal realm of the
// window, and sets up the web interfaces of the window in it, which runs no script. The principal realm of the window
// keeps the realm alive. See Bindings/Rust/src/bindings/world_realms.rs.
WEB_API GC::Ref<GC::Cell> realm_execution_context_of_wrapper_world_for_window(HTML::Window&, WrapperWorld&);

// For tests and tools that do not need a full Document: sets up the window agent if there is none yet, creates a new
// window, whose principal realm is backed by a Page and a window environment settings object, pushes the realm
// execution context of the realm, which stays on the execution context stack, and returns the window. The top-level
// creation URL of the window is about:blank, so the top-level origin decides whether its realm is a secure context.
WEB_API HTML::Window& create_a_window_for_testing(URL::Origin top_level_origin = URL::Origin::create_opaque());

}
