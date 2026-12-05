/*
 * Copyright (c) 2021-2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2021-2022, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2023, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteBuffer.h>
#include <AK/Enumerate.h>
#include <AK/Math.h>
#include <AK/NumericLimits.h>
#include <AK/Utf16String.h>
#include <LibJS/Runtime/AbstractOperations.h>
#include <LibJS/Runtime/ValueInlines.h>
#include <LibWeb/Export.h>
#include <LibWeb/WebIDL/AbstractOperations.h>
#include <LibWeb/WebIDL/CallbackType.h>
#include <LibWeb/WebIDL/DOMException.h>
#include <LibWebCommon/WebIDL/Types.h>

namespace Web::WebIDL {

// NB: The Rust bindings get the copy, in Libraries/LibWeb/Bindings/Rust/src/webidl/buffers.rs.
extern "C" bool web_webidl_get_buffer_source_copy(void* buffer_source, ByteBuffer* bytes, u8* (*allocate)(ByteBuffer*, size_t));

// https://webidl.spec.whatwg.org/#dfn-get-buffer-source-copy
ErrorOr<ByteBuffer> get_buffer_source_copy(void* buffer_source)
{
    ByteBuffer bytes;
    auto copied = web_webidl_get_buffer_source_copy(buffer_source, &bytes, [](ByteBuffer* bytes, size_t length) -> u8* {
        auto buffer = ByteBuffer::create_uninitialized(length);
        if (buffer.is_error())
            return nullptr;
        *bytes = buffer.release_value();
        return bytes->data();
    });
    if (!copied)
        return Error::from_errno(ENOMEM);
    return bytes;
}

extern "C" {
// Defined in Bindings/Rust/src/webidl/callback_type.rs.
CallbackType* web_webidl_create_native_callback(HTML::EnvironmentSettingsObject&, NativeCallbackSteps&);

// Called by Bindings/Rust/src/webidl/callback_type.rs.
void web_webidl_run_native_callback_steps(NativeCallbackSteps&, DOM::Event*);
}

GC::Ref<CallbackType> create_native_callback(HTML::EnvironmentSettingsObject& settings_object, GC::Ref<NativeCallbackSteps> steps)
{
    return *web_webidl_create_native_callback(settings_object, *steps);
}

void web_webidl_run_native_callback_steps(NativeCallbackSteps& steps, DOM::Event* event)
{
    steps.function()(event);
}

// https://webidl.spec.whatwg.org/#ref-for-idl-ByteString%E2%91%A7
JS::ThrowCompletionOr<String> to_byte_string(JS::VM& vm, JS::Value value)
{
    // 1. Let x be ? ToString(V).
    auto x = TRY(value.to_utf16_string(vm));

    // 2. If the value of any element of x is greater than 255, then throw a TypeError.
    for (size_t i = 0; i < x.length_in_code_units(); ++i) {
        auto character = x.code_unit_at(i);
        if (character > 0xFF)
            return vm.throw_completion<JS::TypeError>(Utf16String::formatted("Invalid byte 0x{:X} at index {}, must be an integer no less than 0 and no greater than 0xFF", character, i));
    }

    // 3. Return an IDL ByteString value whose length is the length of x, and where the value of each element is the value of the corresponding element of x.
    // FIXME: This should return a ByteString.
    return x.to_utf8_but_should_be_ported_to_utf16();
}

JS::ThrowCompletionOr<Utf16String> to_utf16_string(JS::VM& vm, JS::Value value)
{
    return value.to_utf16_string(vm);
}

JS::ThrowCompletionOr<Utf16String> to_utf16_usv_string(JS::VM& vm, JS::Value value)
{
    return TRY(value.to_utf16_string(vm)).to_well_formed();
}

// https://webidl.spec.whatwg.org/#abstract-opdef-integerpart
double integer_part(double n)
{
    // 1. Let r be floor(abs(n)).
    auto r = floor(abs(n));

    // 2. If n < 0, then return -1 × r.
    if (n < 0)
        return -r;

    // 3. Otherwise, return r.
    return r;
}

// https://webidl.spec.whatwg.org/#abstract-opdef-converttoint
template<Integral T>
JS::ThrowCompletionOr<T> convert_to_int(JS::VM& vm, JS::Value value, EnforceRange enforce_range, Clamp clamp)
{
    double upper_bound = 0;
    double lower_bound = 0;

    // 1. If bitLength is 64, then:
    if constexpr (sizeof(T) == 8) {
        // 1. Let upperBound be 2^(53) − 1
        upper_bound = JS::MAX_ARRAY_LIKE_INDEX;

        // 2. If signedness is "unsigned", then let lowerBound be 0.
        if constexpr (IsUnsigned<T>) {
            lower_bound = 0;
        }
        // 3. Otherwise let lowerBound be −2^(53) + 1.
        else {
            lower_bound = -JS::MAX_ARRAY_LIKE_INDEX;
        }

        // Note: this ensures long long types associated with [EnforceRange] or [Clamp] extended attributes are representable in ECMAScript’s Number type as unambiguous integers.
    } else {
        // 2. Otherwise, if signedness is "unsigned", then:
        //     1. Let lowerBound be 0.
        //     2. Let upperBound be 2^(bitLength) − 1.
        // 3. Otherwise:
        //     1. Let lowerBound be -2^(bitLength − 1).
        //     2. Let upperBound be 2^(bitLength − 1) − 1.
        lower_bound = NumericLimits<T>::min();
        upper_bound = NumericLimits<T>::max();
    }

    // 4. Let x be ? ToNumber(V).
    auto x = TRY(value.to_number(vm)).as_double();

    // 5. If x is −0, then set x to +0.
    if (x == -0.)
        x = 0.;

    // 6. If the conversion is to an IDL type associated with the [EnforceRange] extended attribute, then:
    if (enforce_range == EnforceRange::Yes) {
        // 1. If x is NaN, +∞, or −∞, then throw a TypeError.
        if (isnan(x) || isinf(x))
            return vm.throw_completion<JS::TypeError>(JS::ErrorType::NumberIsNaNOrInfinity);

        // 2. Set x to IntegerPart(x).
        x = integer_part(x);

        // 3. If x < lowerBound or x > upperBound, then throw a TypeError.
        if (x < lower_bound || x > upper_bound)
            return vm.throw_completion<JS::TypeError>(Utf16String::formatted("Number '{}' is outside of allowed range of {} to {}", x, lower_bound, upper_bound));

        // 4. Return x.
        return x;
    }

    // 7. If x is not NaN and the conversion is to an IDL type associated with the [Clamp] extended attribute, then:
    if (clamp == Clamp::Yes && !isnan(x)) {
        // 1. Set x to min(max(x, lowerBound), upperBound).
        x = min(max(x, lower_bound), upper_bound);

        // 2. Round x to the nearest integer, choosing the even integer if it lies halfway between two, and choosing +0 rather than −0.
        // 3. Return x.
        return AK::round_to<T>(x);
    }

    // 8. If x is NaN, +0, +∞, or −∞, then return +0.
    if (isnan(x) || x == 0.0 || isinf(x))
        return 0;

    // 9. Set x to IntegerPart(x).
    x = integer_part(x);

    // 10. Set x to x modulo 2^bitLength.
    auto constexpr two_pow_bitlength = NumericLimits<MakeUnsigned<T>>::max() + 1.0;
    if constexpr (sizeof(T) == 8) {
        // NB: fmod() is exact, and leaves an integer of the sign of x whose magnitude is below 2^64, which a u64 holds.
        //     But a double holds few integers near 2^64, so adding 2^64 to a negative remainder in one would round
        //     (and -1 would become 2^64). So the wrap around to a non-negative x is done in a u64 instead.
        auto remainder = fmod(x, two_pow_bitlength);
        auto modulo = remainder < 0 ? 0 - static_cast<u64>(-remainder) : static_cast<u64>(remainder);

        // 11. If signedness is "signed" and x ≥ 2^(bitLength − 1), then return x − 2^(bitLength).
        // 12. Otherwise, return x.
        // NB: Reinterpreting the bits of x as a signed 64-bit integer does just that.
        return static_cast<T>(modulo);
    }
    x = JS::modulo(x, two_pow_bitlength);

    // 11. If signedness is "signed" and x ≥ 2^(bitLength − 1), then return x − 2^(bitLength).
    if (IsSigned<T> && x > NumericLimits<T>::max())
        return x - two_pow_bitlength;

    // 12. Otherwise, return x.
    return x;
}

template WEB_API JS::ThrowCompletionOr<Byte> convert_to_int(JS::VM& vm, JS::Value, EnforceRange, Clamp);
template WEB_API JS::ThrowCompletionOr<Octet> convert_to_int(JS::VM& vm, JS::Value, EnforceRange, Clamp);
template WEB_API JS::ThrowCompletionOr<Short> convert_to_int(JS::VM& vm, JS::Value, EnforceRange, Clamp);
template WEB_API JS::ThrowCompletionOr<UnsignedShort> convert_to_int(JS::VM& vm, JS::Value, EnforceRange, Clamp);
template WEB_API JS::ThrowCompletionOr<Long> convert_to_int(JS::VM& vm, JS::Value, EnforceRange, Clamp);
template WEB_API JS::ThrowCompletionOr<UnsignedLong> convert_to_int(JS::VM& vm, JS::Value, EnforceRange, Clamp);
template WEB_API JS::ThrowCompletionOr<LongLong> convert_to_int(JS::VM& vm, JS::Value, EnforceRange, Clamp);
template WEB_API JS::ThrowCompletionOr<UnsignedLongLong> convert_to_int(JS::VM& vm, JS::Value, EnforceRange, Clamp);

}
