/*
 * Copyright (c) 2026, Jelle Raaijmakers <jelle@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Function.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/String.h>
#include <LibCore/Export.h>
#include <LibCore/GeolocationAuthorization.h>

namespace Core {

struct GeolocationCoordinates {
    double latitude { 0.0 };
    double longitude { 0.0 };
    double accuracy { 0.0 };
    Optional<double> altitude;
    Optional<double> altitude_accuracy;
    Optional<double> heading;
    Optional<double> speed;
};

struct GeolocationError {
    enum class Type : u8 {
        PermissionDenied,
        PositionUnavailable,
        Timeout,
    };

    Type type;
    String message;
};

class CORE_API GeolocationProvider {
public:
    using RequestId = u64;
    using WatchId = u64;
    using SuccessCallback = Function<void(GeolocationCoordinates)>;
    using ErrorCallback = Function<void(GeolocationError)>;
    using IsAvailable = bool (*)();
    using CreateProvider = ErrorOr<NonnullOwnPtr<GeolocationProvider>> (*)();

    static bool is_available();
    static ErrorOr<NonnullOwnPtr<GeolocationProvider>> create();
    static void set_provider_functions(CreateProvider, IsAvailable);

    virtual ~GeolocationProvider() = default;

    virtual ErrorOr<RequestId, GeolocationError> request_current_position(SuccessCallback on_success, ErrorCallback on_error) = 0;
    virtual void cancel_current_position_request(RequestId) = 0;
    virtual ErrorOr<WatchId, GeolocationError> start_watching_position(SuccessCallback on_success, ErrorCallback on_error) = 0;
    virtual void stop_watching_position(WatchId) = 0;

    virtual GeolocationAuthorization authorization() const { return GeolocationAuthorization::Unknown; }
    Function<void()> on_authorization_change;

    // Called with true right before the system may ask the user if the browser gets the location, and with false after.
    Function<void(bool is_asking_user)> on_system_prompt_change;

    // Says if the system may ask the user now, although no page has just asked for the location. A provider that tries
    // again on its own, and can't rule out such a question, waits for as long as this says no.
    Function<bool()> may_ask_user_unprompted;
};

}
