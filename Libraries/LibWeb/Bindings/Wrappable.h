/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Optional.h>
#include <AK/String.h>
#include <AK/TypeCasts.h>
#include <AK/Utf16FlyString.h>
#include <AK/Vector.h>
#include <LibGC/Cell.h>
#include <LibGC/Ptr.h>
#include <LibGC/Weak.h>
#include <LibJS/Forward.h>
#include <LibJS/Heap/Cell.h>
#include <LibJS/Runtime/HostObject.h>
#include <LibJS/Runtime/Object.h>
#include <LibJS/Runtime/Value.h>
#include <LibURL/Origin.h>
#include <LibWeb/Bindings/IntrinsicDefinitions.h>
#include <LibWeb/DOM/NodeClassId.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::Bindings {

class RustInterfaceCell;

template<typename Implementation, typename Call>
decltype(auto) invoke_first_available(Implementation& implementation, Call&& call)
{
    return call(implementation);
}

template<typename Implementation, typename FirstCall, typename SecondCall, typename... RemainingCalls>
decltype(auto) invoke_first_available(Implementation& implementation, FirstCall&& first_call, SecondCall&& second_call, RemainingCalls&&... remaining_calls)
{
    if constexpr (requires { first_call(implementation); })
        return first_call(implementation);
    else
        return invoke_first_available(implementation, second_call, remaining_calls...);
}

template<typename Implementation, typename Call>
decltype(auto) invoke_first_available_static(Call&& call)
{
    return call.template operator()<Implementation>();
}

template<typename Implementation, typename FirstCall, typename SecondCall, typename... RemainingCalls>
decltype(auto) invoke_first_available_static(FirstCall&& first_call, SecondCall&& second_call, RemainingCalls&&... remaining_calls)
{
    if constexpr (requires { first_call.template operator()<Implementation>(); })
        return first_call.template operator()<Implementation>();
    else
        return invoke_first_available_static<Implementation>(second_call, remaining_calls...);
}

// The realm passed to these helpers is the preferred realm for wrapper allocation.
// Wrapper identity is keyed by the caller's WrapperWorld.
WEB_API GC::Ref<JS::HostObject> create_global_object_wrapper(JS::Realm& wrapper_realm, GC::Ref<Wrappable>);
WEB_API GC::Ref<JS::HostObject> create_wrapper_for_wrappable(JS::Realm& wrapper_realm, GC::Ref<Wrappable>);
WEB_API GC::Ref<JS::HostObject> wrap(WrapperWorld& wrapper_world, JS::Realm& preferred_realm, GC::Ref<Wrappable>);
WEB_API JS::ThrowCompletionOr<void> set_prototype_of_cached_main_world_wrapper(Wrappable&, JS::Object&);
WEB_API void preserve_wrapper(Wrappable&, JS::HostObject&);
WEB_API bool wrapper_is_preserved(JS::HostObject const&);

#ifndef WEB_WRAPPABLE
#    define WEB_WRAPPABLE(class_, base_class)                                               \
        GC_CELL(class_, base_class)                                                         \
    public:                                                                                 \
        using Base::initialize;                                                             \
        static constexpr auto s_interface_name = Bindings::InterfaceName::class_;           \
        virtual Bindings::InterfaceName interface_name() const override                     \
        {                                                                                   \
            return s_interface_name;                                                        \
        }                                                                                   \
        virtual bool implements_interface(Bindings::InterfaceName interface) const override \
        {                                                                                   \
            if (interface == s_interface_name)                                              \
                return true;                                                                \
            return Base::implements_interface(interface);                                   \
        }                                                                                   \
        virtual bool implements_interface(                                                  \
            String const& interface) const override                                         \
        {                                                                                   \
            if (interface == #class_)                                                       \
                return true;                                                                \
            return Base::implements_interface(interface);                                   \
        }                                                                                   \
                                                                                            \
    public:
#endif

#ifndef WEB_NON_IDL_WRAPPABLE
#    define WEB_NON_IDL_WRAPPABLE(class_, base_class) \
        GC_CELL(class_, base_class)                   \
    public:                                           \
        using Base::initialize;
#endif

// Base class for internal implementation objects that can be reflected into JS
// by a wrapper, a host object that holds the implementation object in its wrappable slot.
class WEB_API Wrappable : public JS::Cell {
    GC_CELL(Wrappable, JS::Cell);

public:
    using JSValueConversionIsForbidden = void;

    virtual ~Wrappable() override = default;

    [[nodiscard]] virtual Bindings::InterfaceName interface_name() const { VERIFY_NOT_REACHED(); }
    [[nodiscard]] virtual bool implements_interface(Bindings::InterfaceName) const { return false; }
    [[nodiscard]] virtual bool implements_interface(String const&) const { return false; }

    // Whether an object of an interface implemented in Rust owns this object, so that its wrappers are the Rust
    // object's (Libraries/LibWeb/Bindings/Rust/src/bindings/event_target.rs).
    [[nodiscard]] virtual bool is_owned_by_rust_interface_object() const { return false; }

    // The object of an interface implemented in Rust that owns this object, whose wrappers are this object's, and the
    // interface it implements, which the Rust bindings wrap in place of this object.
    [[nodiscard]] virtual RustInterfaceCell* rust_interface_owner(InterfaceName&) { return nullptr; }

    template<typename T>
    requires(IsBaseOf<Wrappable, T> && requires { T::s_interface_name; })
    bool fast_is() const
    {
        // NB: The class id of a node tells its class without a virtual call. See DOM/NodeClassId.h.
        if constexpr (DOM::HasNodeClassId<T>)
            return DOM::node_class_id_is_a<T>(node_class_id());
        else
            return implements_interface(T::s_interface_name);
    }

    template<typename T>
    requires(IsBaseOf<Wrappable, T> && requires { T::s_interface_name; })
    T* fast_as()
    {
        if (!fast_is<T>())
            return nullptr;
        return static_cast<T*>(this);
    }

    template<typename T>
    requires(IsBaseOf<Wrappable, T> && requires { T::s_interface_name; })
    T const* fast_as() const
    {
        if (!fast_is<T>())
            return nullptr;
        return static_cast<T const*>(this);
    }

    // https://html.spec.whatwg.org/multipage/browsers.html#extract-an-origin
    // A wrapper's extract an origin operation is its implementation object's.
    virtual Optional<URL::Origin> extract_an_origin() const;

    // Wrappers forward legacy platform object enumeration hooks here.
    virtual Vector<Utf16FlyString> supported_property_names() const;
    virtual bool is_supported_property_name(Utf16FlyString const& name) const;

    [[nodiscard]] virtual GC::Ptr<Wrappable> relevant_global_impl() const { return nullptr; }

    // A new wrapper of this object in the realm, which the Rust bindings ask for as they wrap the object
    // (Libraries/LibWeb/Bindings/Rust/src/bindings/wrapper.rs).
    virtual GC::Ref<JS::HostObject> create_wrapper(JS::Realm& wrapper_realm);

    static constexpr size_t main_world_wrapper_offset() { return offsetof(Wrappable, m_main_world_wrapper); }

    // The class of the node this is, or DOM::NodeClassId::NotANode if it is no node. See DOM/NodeClassId.h. It is the
    // embedder type id of the cell, where libweb_rust reads it.
    DOM::NodeClassId node_class_id() const { return static_cast<DOM::NodeClassId>(embedder_type_id()); }

protected:
    Wrappable();
    explicit Wrappable(EmbedderTypeIdIsWritten);

    [[nodiscard]] GC::Ptr<JS::HostObject> cached_main_world_wrapper() const;
    [[nodiscard]] GC::Ptr<JS::HostObject> cached_main_world_wrapper(WrapperWorld const&) const;

    virtual void visit_edges(GC::Cell::Visitor&) override;

private:
    friend class GCAllocatedWrappable;
    friend class WrapperWorld;
    friend WEB_API GC::Ref<JS::HostObject> create_global_object_wrapper(JS::Realm& wrapper_realm, GC::Ref<Wrappable>);
    friend WEB_API GC::Ref<JS::HostObject> wrap(WrapperWorld& wrapper_world, JS::Realm& preferred_realm, GC::Ref<Wrappable>);
    friend WEB_API JS::ThrowCompletionOr<void> set_prototype_of_cached_main_world_wrapper(Wrappable&, JS::Object&);
    friend WEB_API void preserve_wrapper(Wrappable&, JS::HostObject&);
    friend WEB_API bool wrapper_is_preserved(JS::HostObject const&);

    void set_cached_main_world_wrapper(JS::HostObject&);
    void clear_cached_main_world_wrapper(JS::HostObject const&);

    // NB: libweb_rust writes the id of a node's class before C++ constructs the node, see DOM::RustMadePrefix. Only
    //     GC::CellConstructionHook in DOM/Node.h writes it, into the probes of element classes.
    void set_node_class_id(DOM::NodeClassId id) { set_embedder_type_id(to_underlying(id)); }

    // Main-world preservation intentionally survives document navigation: an
    // adopted node may still be observed through its original wrapper realm,
    // and clearing this edge would make wrapper state depend on bfcache-like
    // resurrection timing. Non-main-world entries are removed by detach().
    GC::Weak<JS::HostObject> m_main_world_wrapper;
};

static_assert(sizeof(Wrappable) == 24);

// Current LibWeb implementation objects are GC-owned. Keeping that ownership
// and its preservation flags in a separate base lets classes migrate to other
// ownership models individually.
class WEB_API GCAllocatedWrappable : public Wrappable {
    WEB_NON_IDL_WRAPPABLE(GCAllocatedWrappable, Wrappable);

public:
    virtual ~GCAllocatedWrappable() override = default;

protected:
    GCAllocatedWrappable() = default;
    explicit GCAllocatedWrappable(EmbedderTypeIdIsWritten tag)
        : Wrappable(tag)
    {
    }

    virtual void visit_edges(GC::Cell::Visitor&) override;
    virtual void finalize() override;

    // Visits the wrappers the object preserves.
    void visit_preserved_wrapper_edges(GC::Cell::Visitor&);

private:
    friend class WrapperWorld;
    friend WEB_API void preserve_wrapper(Wrappable&, JS::HostObject&);
    friend WEB_API bool wrapper_is_preserved(JS::HostObject const&);

    // NB: The preservation flags are the embedder flags of the cell, where libweb_rust reads them. DOM::EventTarget
    //     keeps one more flag there, RustFFI::WRAPPABLE_IS_EVENT_TARGET_THAT_IS_NO_NODE.
    enum PreservationFlag : u8 {
        MainWorldWrapperIsPreserved = 1 << 0,
        HasNonMainWorldPreservedWrappers = 1 << 1,
    };

    bool main_world_wrapper_is_preserved() const { return embedder_flags() & MainWorldWrapperIsPreserved; }
    void set_main_world_wrapper_is_preserved(bool value) { set_preservation_flag(MainWorldWrapperIsPreserved, value); }
    bool has_non_main_world_preserved_wrappers() const { return embedder_flags() & HasNonMainWorldPreservedWrappers; }
    void set_has_non_main_world_preserved_wrappers(bool value) { set_preservation_flag(HasNonMainWorldPreservedWrappers, value); }
    void set_preservation_flag(PreservationFlag flag, bool value) { set_embedder_flags(static_cast<u8>(value ? (embedder_flags() | flag) : (embedder_flags() & ~flag))); }
    void clear_preserved_wrappers(WrapperWorld const&);
};

static_assert(sizeof(GCAllocatedWrappable) == sizeof(Wrappable));

static_assert(!IsConstructible<JS::Value, Wrappable*>);
static_assert(!IsConstructible<JS::Value, Wrappable const*>);
static_assert(!IsConstructible<JS::Value, GC::Ptr<Wrappable>>);
static_assert(!IsConstructible<JS::Value, GC::Ref<Wrappable>>);
static_assert(!IsConstructible<JS::Value, GC::Root<Wrappable> const&>);

template<typename T>
requires(IsBaseOf<Wrappable, T> && !IsSameIgnoringCV<T, Wrappable>)
[[nodiscard]] GC::Ref<JS::HostObject> create_global_object_wrapper(JS::Realm& wrapper_realm, GC::Ref<T> wrappable)
{
    return create_global_object_wrapper(wrapper_realm, GC::Ref<Wrappable> { wrappable });
}

WEB_API GC::Ptr<JS::HostObject> wrap(WrapperWorld& wrapper_world, JS::Realm& preferred_realm, GC::Ptr<Wrappable>);

template<typename T>
requires(IsBaseOf<Wrappable, T> && !IsSameIgnoringCV<T, Wrappable>)
[[nodiscard]] GC::Ref<JS::HostObject> wrap(WrapperWorld& wrapper_world, JS::Realm& preferred_realm, GC::Ref<T> wrappable)
{
    return wrap(wrapper_world, preferred_realm, GC::Ref<Wrappable> { wrappable });
}

template<typename T>
requires(IsBaseOf<Wrappable, T> && !IsSameIgnoringCV<T, Wrappable>)
[[nodiscard]] GC::Ptr<JS::HostObject> wrap(WrapperWorld& wrapper_world, JS::Realm& preferred_realm, GC::Ptr<T> wrappable)
{
    return wrap(wrapper_world, preferred_realm, GC::Ptr<Wrappable> { wrappable });
}

WEB_API void cache_global_object_wrapper(JS::Realm&);
WEB_API Wrappable* wrappable_impl_from(JS::Object*);
WEB_API Wrappable const* wrappable_impl_from(JS::Object const*);

template<typename Impl, typename Object>
requires(IsBaseOf<Wrappable, Impl>)
[[nodiscard]] CopyConst<Object, Impl>* impl_from(Object* object)
{
    if (!object)
        return nullptr;

    if (auto* wrappable = wrappable_impl_from(object))
        return as_if<Impl>(wrappable);

    return nullptr;
}

template<typename Impl, typename Object>
[[nodiscard]] CopyConst<Object, Impl>& impl_from(Object& object)
{
    auto* impl = impl_from<Impl>(&object);
    VERIFY(impl);
    return *impl;
}

}
