/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWebCommon/Geolocation/GeolocationPositionErrorCode.h>

namespace Web::Geolocation {

// Mirrors CoordinatesData in Bindings/Rust/src/geolocation/geolocation_coordinates.rs.
struct CoordinatesData {
    double accuracy;
    double latitude;
    double longitude;
    bool has_altitude;
    double altitude;
    bool has_altitude_accuracy;
    double altitude_accuracy;
    bool has_heading;
    double heading;
    bool has_speed;
    double speed;
};

// Mirrors GeolocationPositionResult in Bindings/Rust/src/geolocation/geolocation.rs.
struct GeolocationPositionResult {
    bool is_error { false };
    GeolocationPositionErrorCode error_code {};
    CoordinatesData coordinates {};
};

}
