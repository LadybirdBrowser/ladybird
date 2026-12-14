/*
 * Copyright (c) 2020-2024, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2020-2023, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Concepts.h>
#include <LibGC/CompressedPointer.h>
#include <LibGC/HeapBlock.h>
#include <LibJS/Embedding/Layout.h>
#include <LibJS/Export.h>
#include <LibJS/Forward.h>
#include <LibJS/Heap/Cell.h>
#include <LibJS/Heap/EngineCell.h>
#include <LibJS/Runtime/Completion.h>
#include <LibJS/Runtime/PropertyAttributes.h>
#include <LibJS/Runtime/PropertyKey.h>
#include <LibJS/Runtime/Shape.h>
#include <LibJS/Runtime/Value.h>

namespace JS {

// The runtime's inline cache metadata, which a [[Get]] hook only passes on to the internal method it defers to. The
// runtime fills it in, so C++ never creates or reads one.
struct CacheableGetPropertyMetadata;

// An object of the Rust runtime.
//
// The facade type of a class of objects derives from Object and recognizes the objects of its class with
// `static bool is_engine_class_of(Object const&)`, which is<T>(), as<T>() and as_if<T>() go through: an object flag
// where the runtime keeps one, the class id for a class that no other class extends, and otherwise whether the object's
// class is that class or extends it.
class JS_API Object : public EngineCell {
public:
    static GC::Ref<Object> create(Realm&, GC::Ptr<Object> prototype);

    enum class ShouldThrowExceptions {
        No,
        Yes,
    };

    enum class PropertyLookupPhase {
        OwnProperty,
        PrototypeChain,
    };

    // 7.3 Operations on Objects, https://tc39.es/ecma262/#sec-operations-on-objects

    ThrowCompletionOr<Value> get(PropertyKey const&) const;
    ThrowCompletionOr<void> set(PropertyKey const&, Value, ShouldThrowExceptions);
    ThrowCompletionOr<bool> has_own_property(PropertyKey const&) const;

    void define_direct_property(PropertyKey const& property_key, Value value, PropertyAttributes attributes);
    void define_native_function(Realm&, PropertyKey const&, NativeFunctionPointer, i32 length, PropertyAttributes attributes);

    [[nodiscard]] bool is_ecmascript_function_object() const { return has_engine_object_flag(JS_LAYOUT_OBJECT_FLAG_IS_ECMASCRIPT_FUNCTION_OBJECT); }

    // Indexed property storage
    u32 indexed_array_like_size() const;
    // The runtime appends elements with the default attributes, the only ones LibJS's users append with.
    void indexed_append(Value value, PropertyAttributes attributes = default_attributes);
    // Removes the first element, which must exist, and shifts the others down.
    void indexed_take_first();

    Shape const& shape() const { return *reinterpret_cast<Shape const*>(GC::decompress_nonnull(engine_field<u32>(JS_LAYOUT_OBJECT_SHAPE_OFFSET))); }

    template<typename T>
    requires(IsBaseOf<Object, T> && requires(Object const& object) { { T::is_engine_class_of(object) } -> SameAs<bool>; })
    bool fast_is() const
    {
        return T::is_engine_class_of(*this);
    }

    bool has_engine_object_flag(u16 layout_object_flag) const
    {
        static_assert(JS_LAYOUT_OBJECT_FLAGS_SIZE == sizeof(u16));
        return (engine_field<u16>(JS_LAYOUT_OBJECT_FLAGS_OFFSET) & layout_object_flag) != 0;
    }

    // A JS_LAYOUT_CLASS_ID_* value. A class that the runtime derives at run time, as it does for each host class, has
    // the id of the class it extends.
    u16 engine_class_id() const { return engine_class_id_of(engine_class()); }

protected:
    // A field of the runtime's object, which a facade type reads at its Layout.h offset.
    template<typename Field>
    Field engine_field(size_t offset) const
    {
        Field field;
        __builtin_memcpy(&field, reinterpret_cast<u8 const*>(this) + offset, sizeof(field));
        return field;
    }

private:
    static_assert(JS_LAYOUT_OBJECT_SHAPE_SIZE == sizeof(u32));
    static_assert(JS_LAYOUT_CLASS_ID_SIZE == sizeof(u16));

    // The runtime's class of the object, which the object's block holds, unless the block's class is tagged as one that
    // classes share an allocator of: then the object keeps its class in its last word.
    u8 const* engine_class() const
    {
        auto const* block = GC::HeapBlockBase::from_cell(GC::as_cell(this));
        auto const* engine_class = static_cast<u8 const*>(block->foreign_type());
        if (!(bit_cast<FlatPtr>(engine_class) & JS_LAYOUT_BLOCK_CLASS_TAIL_TAG))
            return engine_class;
        return engine_field<u8 const*>(block->type_info().cell_size - sizeof(void*));
    }

    static u16 engine_class_id_of(u8 const* engine_class)
    {
        u16 class_id;
        __builtin_memcpy(&class_id, engine_class + JS_LAYOUT_CLASS_ID_OFFSET, sizeof(class_id));
        return class_id;
    }
};

}
