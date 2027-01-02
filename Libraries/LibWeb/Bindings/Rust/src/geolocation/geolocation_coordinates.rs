/*
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! GeolocationCoordinates, https://w3c.github.io/geolocation/#coordinates_interface

use libjs_rust::api::Trace;

use crate::bindings::WebIdlResult;
use crate::bindings::interface::Wrappable;
use crate::bindings::world::BrandedCallContext;

// https://w3c.github.io/geolocation/#coordinates_interface
#[derive(Clone, Copy, Trace)]
pub(crate) struct GeolocationCoordinates {
    #[gc(untraced)]
    pub(crate) accuracy: f64,
    #[gc(untraced)]
    pub(crate) latitude: f64,
    #[gc(untraced)]
    pub(crate) longitude: f64,
    #[gc(untraced)]
    pub(crate) altitude: Option<f64>,
    #[gc(untraced)]
    pub(crate) altitude_accuracy: Option<f64>,
    #[gc(untraced)]
    pub(crate) heading: Option<f64>,
    #[gc(untraced)]
    pub(crate) speed: Option<f64>,
}

impl Wrappable for GeolocationCoordinates {}

impl GeolocationCoordinates {
    pub(crate) fn accuracy(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.accuracy)
    }

    pub(crate) fn latitude(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.latitude)
    }

    pub(crate) fn longitude(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f64> {
        Ok(self.longitude)
    }

    pub(crate) fn altitude(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<f64>> {
        Ok(self.altitude)
    }

    pub(crate) fn altitude_accuracy(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<f64>> {
        Ok(self.altitude_accuracy)
    }

    pub(crate) fn heading(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<f64>> {
        Ok(self.heading)
    }

    pub(crate) fn speed(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Option<f64>> {
        Ok(self.speed)
    }
}
