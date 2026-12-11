/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/Heap.h>
#include <LibGC/Root.h>
#include <LibGC/Testing.h>
#include <LibTest/TestCase.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/Bindings/Testing.h>
#include <LibWeb/Bindings/WrapperWorld.h>
#include <LibWeb/DOM/DOMEventListener.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/EventTarget.h>
#include <LibWeb/DOM/IDLEventListener.h>
#include <LibWeb/HTML/MessageEvent.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/WebIDL/CallbackType.h>

// NB: What script sees of the wrappers of objects that script reaches in several worlds is covered by
//     Tests/LibWeb/Text/input/WrapperWorld/wrapper-identity.html. These cases hand script objects that only C++ keeps
//     alive.

namespace {

using Type = Web::Bindings::ScriptResultForTesting::Type;

// A window, whose principal realm is of the main world, and a realm of an extension world for it.
class TwoWorlds {
public:
    TwoWorlds()
        : m_window(Web::Bindings::create_a_window_for_testing())
        , m_extension_realm_execution_context(Web::Bindings::realm_execution_context_of_wrapper_world_for_window(*m_window, GC::Heap::the().allocate<Web::Bindings::WrapperWorld>(Web::Bindings::WrapperWorld::Type::Extension)))
    {
        // NB: The named properties of the window, which script looks up as it sets a global, come from a document.
        auto& settings = principal_settings();
        auto document = Web::DOM::Document::create(settings.page(), *m_window, settings.creation_url);
        m_window->set_associated_document(document);
        document->set_window(*m_window);
    }

    Web::HTML::EnvironmentSettingsObject& principal_settings() { return m_window->relevant_settings_object(); }

    Web::Bindings::ScriptResultForTesting main(Utf16String const& source)
    {
        return Web::Bindings::evaluate_script_for_testing(principal_settings(), source);
    }

    Web::Bindings::ScriptResultForTesting extension(Utf16String const& source)
    {
        return Web::Bindings::evaluate_script_in_realm_for_testing(*m_extension_realm_execution_context, source);
    }

    bool main_is_true(Utf16String const& source)
    {
        auto result = main(source);
        return result.type == Type::Boolean && result.boolean;
    }

    bool extension_is_true(Utf16String const& source)
    {
        auto result = extension(source);
        return result.type == Type::Boolean && result.boolean;
    }

    void define_in_main(Utf16FlyString const& name, Web::Bindings::Wrappable& wrappable)
    {
        Web::Bindings::define_global_for_testing(principal_settings(), name, wrappable);
    }

    void define_in_extension(Utf16FlyString const& name, Web::Bindings::Wrappable& wrappable)
    {
        Web::Bindings::define_global_in_realm_for_testing(*m_extension_realm_execution_context, name, wrappable);
    }

    bool has_wrapper_in_main(Web::Bindings::Wrappable& wrappable)
    {
        return Web::Bindings::has_wrapper_for_testing(principal_settings(), wrappable);
    }

    bool has_wrapper_in_extension(Web::Bindings::Wrappable& wrappable)
    {
        return Web::Bindings::has_wrapper_in_realm_for_testing(*m_extension_realm_execution_context, wrappable);
    }

private:
    GC::Root<Web::HTML::Window> m_window;
    GC::Root<GC::Cell> m_extension_realm_execution_context;
};

// Script of each world sets an expando of the given value on the wrapper of the target if there is one, and forgets
// the wrapper, so that nothing references it. NB: Script cannot watch the wrapper with a WeakRef, as that keeps the
// identity of the wrapper for as long as the target lives.
void forget_wrappers(TwoWorlds& worlds, Web::Bindings::Wrappable& target, StringView main_expando = {}, StringView extension_expando = {})
{
    auto source = [](StringView expando) {
        if (expando.is_empty())
            return "delete globalThis.target"_utf16;
        return Utf16String::formatted("target.expando = {}; delete globalThis.target", expando);
    };
    worlds.define_in_main("target"_utf16_fly_string, target);
    worlds.define_in_extension("target"_utf16_fly_string, target);
    EXPECT(worlds.main(source(main_expando)).type == Type::Boolean);
    EXPECT(worlds.extension(source(extension_expando)).type == Type::Boolean);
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
    worlds.define_in_main("target"_utf16_fly_string, *target);
    worlds.define_in_extension("target"_utf16_fly_string, *target);

    // Both wrappers wrap the target, each in the realm of its own world.
    EXPECT(worlds.main("target"_utf16).wrappable.ptr() == static_cast<Web::Bindings::Wrappable*>(target.ptr()));
    EXPECT(worlds.extension("target"_utf16).wrappable.ptr() == static_cast<Web::Bindings::Wrappable*>(target.ptr()));
    EXPECT(worlds.main_is_true("Object.getPrototypeOf(target) === EventTarget.prototype"_utf16));
    EXPECT(worlds.extension_is_true("Object.getPrototypeOf(target) === EventTarget.prototype"_utf16));

    // The wrappers are distinct objects.
    (void)worlds.main("target.mainMarker = true;"_utf16);
    EXPECT(worlds.extension_is_true("!('mainMarker' in target)"_utf16));
}

TEST_CASE(wrapper_identity_is_stable_within_a_world)
{
    TwoWorlds worlds;
    auto target = GC::make_root(Web::DOM::EventTarget::create());

    // The first wrap in the extension world must not fill the main world's slot.
    worlds.define_in_extension("first"_utf16_fly_string, *target);
    worlds.define_in_main("first"_utf16_fly_string, *target);
    worlds.define_in_extension("second"_utf16_fly_string, *target);
    worlds.define_in_main("second"_utf16_fly_string, *target);

    EXPECT(worlds.extension_is_true("first === second"_utf16));
    EXPECT(worlds.main_is_true("first === second"_utf16));
    EXPECT(worlds.main_is_true("Object.getPrototypeOf(first) === EventTarget.prototype"_utf16));
    (void)worlds.extension("first.extensionMarker = true;"_utf16);
    EXPECT(worlds.main_is_true("!('extensionMarker' in first)"_utf16));
}

TEST_CASE(expando_properties_stay_in_their_world)
{
    TwoWorlds worlds;
    auto target = GC::make_root(Web::DOM::EventTarget::create());
    worlds.define_in_main("target"_utf16_fly_string, *target);
    worlds.define_in_extension("target"_utf16_fly_string, *target);

    (void)worlds.main("target.expando = 1;"_utf16);
    EXPECT(worlds.extension("target.expando"_utf16).type == Type::Undefined);

    (void)worlds.extension("target.expando = 2;"_utf16);
    EXPECT_EQ(worlds.main("target.expando"_utf16).number, 1.0);
    EXPECT_EQ(worlds.extension("target.expando"_utf16).number, 2.0);
}

TEST_CASE(unreferenced_wrappers_are_collected)
{
    TwoWorlds worlds;
    auto target = GC::make_root(Web::DOM::EventTarget::create());

    forget_wrappers(worlds, *target);
    EXPECT(worlds.has_wrapper_in_main(*target));
    EXPECT(worlds.has_wrapper_in_extension(*target));
    collect_garbage();

    EXPECT(!worlds.has_wrapper_in_main(*target));
    EXPECT(!worlds.has_wrapper_in_extension(*target));
}

static void expect_wrappers_with_expandos_are_preserved(TwoWorlds& worlds, Web::Bindings::Wrappable& target)
{
    forget_wrappers(worlds, target, "1"sv, "2"sv);
    collect_garbage();

    EXPECT(worlds.has_wrapper_in_main(target));
    EXPECT(worlds.has_wrapper_in_extension(target));
    worlds.define_in_main("target"_utf16_fly_string, target);
    worlds.define_in_extension("target"_utf16_fly_string, target);
    EXPECT(worlds.main_is_true("target.expando === 1"_utf16));
    EXPECT(worlds.extension_is_true("target.expando === 2"_utf16));
}

TEST_CASE(wrappers_with_expandos_are_preserved)
{
    TwoWorlds worlds;
    auto target = GC::make_root(Web::DOM::EventTarget::create());
    expect_wrappers_with_expandos_are_preserved(worlds, *target);
}

TEST_CASE(wrappers_of_objects_of_rust_interfaces_with_expandos_are_preserved)
{
    TwoWorlds worlds;
    // MessageEvent is implemented in Rust, and its object owns the C++ event that it wraps.
    auto event = GC::make_root(Web::HTML::create_message_event(0, "message"_utf16_fly_string, {}));
    expect_wrappers_with_expandos_are_preserved(worlds, *event);
}

// NB: What the listener gets as it is called is covered by
//     Tests/LibWeb/Text/input/WrapperWorld/window-proxy-and-listeners.html, as a window without a fully active document
//     runs no callbacks.
TEST_CASE(extension_world_event_listener_has_principal_settings_object_as_callback_context)
{
    TwoWorlds worlds;
    auto event_target = GC::make_root(Web::DOM::EventTarget::create());
    worlds.define_in_extension("target"_utf16_fly_string, *event_target);
    EXPECT(worlds.extension(R"~~~(
        target.addEventListener("world-callback-test", function (event) {});
    )~~~"_utf16)
               .type
        == Type::Undefined);

    // The callback of a listener that script of a world other than the main one adds has the settings object of the
    // principal realm as its callback context.
    EXPECT_EQ(event_target->event_listener_count(), 1u);
    auto& listener = event_target->event_listener_at(0);
    EXPECT(listener.type == "world-callback-test"_utf16_fly_string);
    EXPECT(&listener.callback->callback().callback_context() == &worlds.principal_settings());
}
