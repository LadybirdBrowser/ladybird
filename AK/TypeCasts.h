/*
 * Copyright (c) 2020-2021, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Assertions.h>
#include <AK/Concepts.h>
#include <AK/Forward.h>
#include <AK/Platform.h>

namespace AK {

// A class whose objects have the vtable of a base class names itself so. A dynamic_cast cannot find the class: only an
// input type that knows the classes that derive from it, and so has a fast_is(), casts to it.
template<typename T>
concept ClassWithoutVtable = SameAs<typename RemoveCVReference<T>::ClassWithoutVtable, RemoveCVReference<T>>;

template<typename OutputType, typename InputType>
ALWAYS_INLINE bool is(InputType& input)
{
    static_assert(!SameAs<RemoveCVReference<OutputType>, RemoveCVReference<InputType>>);
    if constexpr (requires { input.template fast_is<RemoveCVReference<OutputType>>(); }) {
        return input.template fast_is<RemoveCVReference<OutputType>>();
    } else {
        static_assert(!ClassWithoutVtable<OutputType>);
        return dynamic_cast<CopyConst<InputType, OutputType>*>(&input);
    }
}

template<typename OutputType, typename InputType>
ALWAYS_INLINE bool is(InputType* input)
{
    return input && is<OutputType>(*input);
}

template<typename OutputType, typename InputType>
ALWAYS_INLINE bool is(NonnullRefPtr<InputType> const& input)
{
    return is<OutputType>(*input);
}

template<typename OutputType, typename InputType>
ALWAYS_INLINE CopyConst<InputType, OutputType>* as_if(InputType& input)
{
    if constexpr (requires { input.template fast_as<RemoveCVReference<OutputType>>(); }) {
        return input.template fast_as<RemoveCVReference<OutputType>>();
    } else if constexpr (requires { input.template fast_is<RemoveCVReference<OutputType>>(); static_cast<CopyConst<InputType, OutputType>*>(&input); }) {
        if (!is<OutputType>(input))
            return nullptr;
        return static_cast<CopyConst<InputType, OutputType>*>(&input);
    } else {
        static_assert(!ClassWithoutVtable<OutputType>);
        return dynamic_cast<CopyConst<InputType, OutputType>*>(&input);
    }
}

template<typename OutputType, typename InputType>
ALWAYS_INLINE CopyConst<InputType, OutputType>* as_if(InputType* input)
{
    if (!input)
        return nullptr;
    return as_if<OutputType>(*input);
}

template<typename OutputType, typename InputType>
ALWAYS_INLINE CopyConst<InputType, OutputType>& as(InputType& input)
{
    auto* result = as_if<OutputType>(input);
    VERIFY(result);
    return *result;
}

template<typename OutputType, typename InputType>
ALWAYS_INLINE CopyConst<InputType, OutputType>* as(InputType* input)
{
    if (!input)
        return nullptr;
    auto* result = as_if<OutputType>(input);
    VERIFY(result);
    return result;
}

}

#if USING_AK_GLOBALLY
using AK::as;
using AK::as_if;
using AK::is;
#endif
