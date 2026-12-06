/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Testing.h>
#include <LibGC/Weak.h>
#include <LibJS/Runtime/Object.h>
#include <LibJS/Runtime/Realm.h>
#include <LibJS/Runtime/VM.h>
#include <LibTest/TestCase.h>
#include <LibWeb/Bindings/HostDefined.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Bindings/PrincipalHostDefined.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/DOM/EventTarget.h>
#include <LibWeb/UIEvents/FocusEvent.h>

namespace {

// A realm of the main world and a realm of an extension world, both current for the lifetime of the object.
class TwoWorlds {
public:
    TwoWorlds()
        : m_main_realm(Web::Bindings::create_a_principal_javascript_realm())
    {
        auto& vm = Web::Bindings::main_thread_vm();
        m_extension_execution_context = MUST(JS::Realm::initialize_host_defined_realm(vm, nullptr, nullptr));
        vm.pop_execution_context();
        auto& extension_realm = *m_extension_execution_context->realm();
        auto wrapper_world = extension_realm.heap().allocate<Web::Bindings::WrapperWorld>(Web::Bindings::WrapperWorld::Type::Extension);
        extension_realm.set_host_defined(extension_realm.heap().allocate<Web::Bindings::HostDefined>(*wrapper_world, *m_main_realm));
        vm.push_execution_context(*m_extension_execution_context);
    }

    ~TwoWorlds()
    {
        auto& vm = Web::Bindings::main_thread_vm();
        VERIFY(vm.pop_execution_context() == m_extension_execution_context.ptr());
        VERIFY(vm.pop_execution_context() == &Web::Bindings::principal_host_defined_environment_settings_object(*m_main_realm).realm_execution_context());
    }

    JS::Realm& main_realm() { return *m_main_realm; }
    JS::Realm& extension_realm() { return *m_extension_execution_context->realm(); }

private:
    GC::Root<JS::Realm> m_main_realm;
    OwnPtr<JS::ExecutionContext> m_extension_execution_context;
};

JS::PropertyKey expando_key()
{
    return JS::PropertyKey { "expando"_utf16_fly_string };
}

void set_expando(JS::Object& wrapper, i32 value)
{
    MUST(wrapper.set(expando_key(), JS::Value(value), JS::Object::ShouldThrowExceptions::Yes));
}

JS::Value expando_of(JS::Object& wrapper)
{
    return MUST(wrapper.get(expando_key()));
}

// The wrapper is only weakly referenced on return, so that nothing on the stack keeps it alive.
NEVER_INLINE GC::Weak<JS::Object> wrap_weakly(JS::Realm& realm, Web::Bindings::Wrappable& wrappable, Optional<i32> expando = {})
{
    auto& wrapper = Web::Bindings::wrap(realm, wrappable);
    if (expando.has_value())
        set_expando(wrapper, *expando);
    return wrapper;
}

void collect_garbage()
{
    GC::scrub_stack_for_testing();
    GC::Heap::the().collect_garbage();
}

}

TEST_CASE(each_world_has_its_own_wrapper)
{
    TwoWorlds worlds;
    auto target = GC::make_root(Web::DOM::EventTarget::create());

    auto& main_wrapper = Web::Bindings::wrap(worlds.main_realm(), *target);
    auto& extension_wrapper = Web::Bindings::wrap(worlds.extension_realm(), *target);

    EXPECT(&main_wrapper != &extension_wrapper);
    EXPECT(&main_wrapper.shape().realm() == &worlds.main_realm());
    EXPECT(&extension_wrapper.shape().realm() == &worlds.extension_realm());
    EXPECT(Web::Bindings::impl_from<Web::DOM::EventTarget>(&main_wrapper) == target.ptr());
    EXPECT(Web::Bindings::impl_from<Web::DOM::EventTarget>(&extension_wrapper) == target.ptr());
}

TEST_CASE(wrapper_identity_is_stable_within_a_world)
{
    TwoWorlds worlds;
    auto target = GC::make_root(Web::DOM::EventTarget::create());

    // The first wrap in the extension world must not fill the main world's slot.
    auto& extension_wrapper = Web::Bindings::wrap(worlds.extension_realm(), *target);
    auto& main_wrapper = Web::Bindings::wrap(worlds.main_realm(), *target);

    EXPECT(&Web::Bindings::wrap(worlds.extension_realm(), *target) == &extension_wrapper);
    EXPECT(&Web::Bindings::wrap(worlds.main_realm(), *target) == &main_wrapper);
    EXPECT(&main_wrapper != &extension_wrapper);
}

TEST_CASE(expando_properties_stay_in_their_world)
{
    TwoWorlds worlds;
    auto target = GC::make_root(Web::DOM::EventTarget::create());

    auto& main_wrapper = Web::Bindings::wrap(worlds.main_realm(), *target);
    auto& extension_wrapper = Web::Bindings::wrap(worlds.extension_realm(), *target);

    set_expando(main_wrapper, 1);
    EXPECT(expando_of(extension_wrapper).is_undefined());

    set_expando(extension_wrapper, 2);
    EXPECT_EQ(expando_of(main_wrapper), JS::Value(1));
    EXPECT_EQ(expando_of(extension_wrapper), JS::Value(2));
}

TEST_CASE(unreferenced_wrappers_are_collected)
{
    TwoWorlds worlds;
    auto target = GC::make_root(Web::DOM::EventTarget::create());

    auto main_wrapper = wrap_weakly(worlds.main_realm(), *target);
    auto extension_wrapper = wrap_weakly(worlds.extension_realm(), *target);
    EXPECT(main_wrapper);
    EXPECT(extension_wrapper);

    collect_garbage();

    EXPECT(!main_wrapper);
    EXPECT(!extension_wrapper);
}

TEST_CASE(wrappers_with_expandos_are_preserved)
{
    TwoWorlds worlds;
    auto target = GC::make_root(Web::DOM::EventTarget::create());

    auto main_wrapper = wrap_weakly(worlds.main_realm(), *target, 1);
    auto extension_wrapper = wrap_weakly(worlds.extension_realm(), *target, 2);

    collect_garbage();

    EXPECT(main_wrapper);
    EXPECT(extension_wrapper);
    EXPECT(&Web::Bindings::wrap(worlds.main_realm(), *target) == main_wrapper.ptr().ptr());
    EXPECT(&Web::Bindings::wrap(worlds.extension_realm(), *target) == extension_wrapper.ptr().ptr());
    EXPECT_EQ(expando_of(*main_wrapper), JS::Value(1));
    EXPECT_EQ(expando_of(*extension_wrapper), JS::Value(2));
}

TEST_CASE(wrappers_of_objects_of_rust_interfaces_with_expandos_are_preserved)
{
    TwoWorlds worlds;
    // FocusEvent is implemented in Rust, and its object owns the C++ event that it wraps.
    auto event = GC::make_root(Web::UIEvents::create_focus_event("focus"_utf16_fly_string, {}, nullptr, 0));

    auto main_wrapper = wrap_weakly(worlds.main_realm(), *event, 1);
    auto extension_wrapper = wrap_weakly(worlds.extension_realm(), *event, 2);

    collect_garbage();

    EXPECT(main_wrapper);
    EXPECT(extension_wrapper);
    EXPECT(&Web::Bindings::wrap(worlds.main_realm(), *event) == main_wrapper.ptr().ptr());
    EXPECT(&Web::Bindings::wrap(worlds.extension_realm(), *event) == extension_wrapper.ptr().ptr());
    EXPECT_EQ(expando_of(*main_wrapper), JS::Value(1));
    EXPECT_EQ(expando_of(*extension_wrapper), JS::Value(2));
}
