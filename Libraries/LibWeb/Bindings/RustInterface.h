/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Concepts.h>
#include <AK/StringView.h>
#include <AK/Utf16String.h>
#include <AK/Vector.h>
#include <LibGC/Cell.h>
#include <LibGC/Ptr.h>
#include <LibGC/RootVector.h>
#include <LibJS/HostObjectABI.h>
#include <LibWeb/Bindings/IntrinsicDefinitions.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::Bindings {

// The cell of an object of an interface that is implemented in Rust, which the wrappers of the object hold as their
// host data. The Rust bindings in Libraries/LibWeb/Bindings/Rust create these cells and know what they hold.
//
// C++ code that holds or receives objects of such an interface names them through a class that derives from this
// one and uses WEB_RUST_INTERFACE. The class has the name and the header that the implementation class of an
// interface implemented in C++ would have, so the C++ bindings of the interfaces that name the interface convert
// its objects to their C++ class as they convert any other: with impl_from(), which is overloaded for these classes
// below.
class RustInterfaceCell : public GC::ForeignCell {
};

// The class that the wrapper class of every interface implemented in Rust derives from.
extern "C" JSHostClass const web_bindings_rust_interface_wrapper_host_class;

// Says which interface a class that derives from RustInterfaceCell names the objects of. The generated header
// LibWeb/Bindings/<class_>.h, which the header of the class includes, declares the class of the wrappers.
#define WEB_RUST_INTERFACE(class_, snake_name)                                       \
public:                                                                              \
    static constexpr auto s_interface_name = ::Web::Bindings::InterfaceName::class_; \
    static JSHostClass const& wrapper_host_class()                                   \
    {                                                                                \
        return ::Web::Bindings::web_bindings_##snake_name##_wrapper_host_class;      \
    }                                                                                \
                                                                                     \
private:

template<typename T>
concept RustInterfaceHandle = IsBaseOf<RustInterfaceCell, T> && GC::IsForeignCellHandle<T> && requires {
    { T::s_interface_name } -> ConvertibleTo<InterfaceName>;
    { T::wrapper_host_class() } -> SameAs<JSHostClass const&>;
};

// The word in which the C++ steps of a [RustBindings] member hand an object of an interface to the Rust bindings, which
// wrap it in the realm of the call: the start of the cell of a Bindings::Wrappable, or of the cell of an object of an
// interface implemented in Rust, or 0 for none. See Meta/Generators/libweb_bindings/rust_cpp_steps.py.
template<typename Value>
[[nodiscard]] u64 cpp_steps_object_word(Value const& value)
{
    auto const* object = [&] {
        if constexpr (requires { value.ptr(); })
            return value.ptr();
        else
            return value;
    }();
    using ObjectType = RemoveCVReference<decltype(*object)>;
    if constexpr (IsBaseOf<RustInterfaceCell, ObjectType>)
        return reinterpret_cast<FlatPtr>(static_cast<void const*>(object));
    else
        return reinterpret_cast<FlatPtr>(static_cast<Wrappable const*>(object));
}

// The word in which the C++ steps of a [RustBindings] member hand a string to the Rust bindings: the AK::Utf16String,
// whose reference the Rust bindings take over, or 0 for null.
template<typename Value>
[[nodiscard]] u64 cpp_steps_string_word(Value&& value)
{
    using ValueType = RemoveCVReference<Value>;
    if constexpr (IsSpecializationOf<ValueType, Optional>) {
        if (!value.has_value())
            return 0;
        return cpp_steps_string_word(value.release_value());
    } else if constexpr (IsSame<ValueType, Utf16String>) {
        return move(value).into_raw();
    } else if constexpr (IsSame<ValueType, String> || IsSame<ValueType, StringView> || IsSame<ValueType, ByteString>) {
        return Utf16String::from_utf8(value).into_raw();
    } else {
        return static_cast<Utf16String>(value).into_raw();
    }
}

// The sequence of words that the C++ steps of a [RustBindings] member fill with the words of the elements of a sequence
// that they return, which the Rust bindings create, see Libraries/LibWeb/Bindings/Rust/src/bindings/cpp_steps.rs.
extern "C" void* web_bindings_create_cpp_steps_sequence(size_t length, u64** words);

// The word in which the C++ steps of a [RustBindings] member hand a sequence to the Rust bindings: the sequence of the
// words of its elements, as the steps would hand each element on its own, whose ownership the Rust bindings take back,
// or 0 for null.
template<typename Sequence, typename ElementWord>
[[nodiscard]] u64 cpp_steps_sequence_word(Sequence& sequence, ElementWord element_word)
{
    if constexpr (IsSpecializationOf<RemoveCV<Sequence>, Optional>) {
        if (!sequence.has_value())
            return 0;
        return cpp_steps_sequence_word(sequence.value(), element_word);
    } else {
        u64* words = nullptr;
        auto* words_of_sequence = web_bindings_create_cpp_steps_sequence(sequence.size(), &words);
        for (size_t index = 0; index < sequence.size(); ++index)
            words[index] = element_word(sequence[index]);
        return reinterpret_cast<FlatPtr>(words_of_sequence);
    }
}

// The objects of a sequence that the C++ steps of a [RustBindings] member return, with the word of each, as the steps
// would hand it on its own. The sequence keeps the objects rooted while the Rust bindings wrap them one after another,
// which allocates, and the Rust bindings destroy it once they are done, see
// Libraries/LibWeb/Bindings/Rust/src/bindings/cpp_steps.rs.
struct CppStepsObjectSequence {
    AK_ALLOC_WITH_KMALLOC;
    GC::RootVector<GC::Ref<GC::Cell>> objects;
    Vector<u64> words;
};

// The word in which the C++ steps of a [RustBindings] member hand a sequence of objects to the Rust bindings: a new
// CppStepsObjectSequence of its elements, whose ownership the Rust bindings take, or 0 for null.
template<typename Sequence, typename ElementWord>
[[nodiscard]] u64 cpp_steps_object_sequence_word(Sequence& sequence, ElementWord element_word)
{
    if constexpr (IsSpecializationOf<RemoveCV<Sequence>, Optional>) {
        if (!sequence.has_value())
            return 0;
        return cpp_steps_object_sequence_word(sequence.value(), element_word);
    } else {
        auto* objects_of_sequence = new CppStepsObjectSequence;
        objects_of_sequence->objects.ensure_capacity(sequence.size());
        objects_of_sequence->words.ensure_capacity(sequence.size());
        for (auto& element : sequence) {
            objects_of_sequence->objects.unchecked_append(GC::Ref<GC::Cell> { *element });
            objects_of_sequence->words.unchecked_append(element_word(element));
        }
        return reinterpret_cast<FlatPtr>(objects_of_sequence);
    }
}

// The word in which the C++ steps of a [RustBindings] member hand a union to the Rust bindings: a sequence of two words,
// the index of the member type of its value and the word of that value, as the steps would hand it on its own.
[[nodiscard]] inline u64 cpp_steps_union_word(u64 member_type_index, u64 member_word)
{
    u64* words = nullptr;
    auto* words_of_union = web_bindings_create_cpp_steps_sequence(2, &words);
    words[0] = member_type_index;
    words[1] = member_word;
    return reinterpret_cast<FlatPtr>(words_of_union);
}

// The word in which the C++ steps of a [RustBindings] member hand a nullable value whose own word leaves none over for
// null to the Rust bindings: a sequence of the word of its value, as the steps would hand it on its own, or 0 for null.
template<typename Value, typename InnerWord>
[[nodiscard]] u64 cpp_steps_nullable_word(Optional<Value>& value, InnerWord inner_word)
{
    if (!value.has_value())
        return 0;
    u64* words = nullptr;
    auto* words_of_value = web_bindings_create_cpp_steps_sequence(1, &words);
    words[0] = inner_word(value.value());
    return reinterpret_cast<FlatPtr>(words_of_value);
}

// The cell of the object of an interface implemented in Rust that the object wraps if it is a wrapper of the host class
// or of one that derives from it, or null.
WEB_API GC::Cell* rust_interface_cell_of_object(JS::Object const*, JSHostClass const*);

// The object that a wrapper of the interface wraps. The cell of an object of an interface implemented in Rust that
// others inherit from can be that of an object of any of them, which the C ABI of the interface accepts.
template<RustInterfaceHandle Impl, typename Object>
[[nodiscard]] CopyConst<Object, Impl>* impl_from(Object* object)
{
    if (!object)
        return nullptr;
    auto* cell = rust_interface_cell_of_object(object, &Impl::wrapper_host_class());
    if (!cell)
        return nullptr;
    return GC::static_cell_cast<Impl>(cell);
}

}
