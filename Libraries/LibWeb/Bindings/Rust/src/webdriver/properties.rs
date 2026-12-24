/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Getting a property of a JSON object, https://w3c.github.io/webdriver/#dfn-getting-a-property

use core::fmt::Display;

use crate::webdriver::json::{ErrorCode, Json, JsonObject, WebDriverError};

/// A type that the value of a property can be required to have.
pub(super) trait Property<'a>: Sized {
    const NAME: &'static str;

    fn of(value: &'a Json) -> Option<Self>;
}

impl<'a> Property<'a> for &'a [u8] {
    const NAME: &'static str = "a String";

    fn of(value: &'a Json) -> Option<Self> {
        match value {
            Json::String(string) => Some(string),
            _ => None,
        }
    }
}

impl<'a> Property<'a> for &'a [Json] {
    const NAME: &'static str = "an Array";

    fn of(value: &'a Json) -> Option<Self> {
        match value {
            Json::Array(items) => Some(items),
            _ => None,
        }
    }
}

/// The largest integer that a double holds exactly along with every smaller one, 2^53 - 1.
const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;

macro_rules! integer_properties {
    ($($type:ty),*) => {
        $(impl Property<'_> for $type {
            const NAME: &'static str = "an Integer";

            fn of(value: &Json) -> Option<Self> {
                let integer = value.as_integer()?;
                (-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(&integer).then_some(integer)?.try_into().ok()
            }
        })*
    };
}

integer_properties!(i16, i32, u32, i64);

impl Property<'_> for f64 {
    const NAME: &'static str = "a Number";

    fn of(value: &Json) -> Option<Self> {
        value
            .as_number()
            .filter(|number| number.abs() <= MAX_SAFE_INTEGER as f64)
    }
}

pub(super) fn invalid_argument(message: impl Into<String>) -> WebDriverError {
    WebDriverError::new(ErrorCode::InvalidArgument, message)
}

pub(super) fn get_property<'a, T: Property<'a>>(payload: &'a JsonObject, key: &str) -> Result<T, WebDriverError> {
    let value = payload
        .get(key)
        .ok_or_else(|| invalid_argument(format!("No property called '{key}' present")))?;
    T::of(value).ok_or_else(|| invalid_argument(format!("Property '{key}' is not {}", T::NAME)))
}

pub(super) fn get_optional_property<'a, T: Property<'a>>(
    payload: &'a JsonObject,
    key: &str,
) -> Result<Option<T>, WebDriverError> {
    payload.get(key).map(|_| get_property(payload, key)).transpose()
}

pub(super) fn get_property_with_limits<'a, T: Property<'a> + PartialOrd + Display>(
    payload: &'a JsonObject,
    key: &str,
    min: T,
    max: Option<T>,
) -> Result<T, WebDriverError> {
    let value = get_property::<T>(payload, key)?;
    if value < min {
        return Err(invalid_argument(format!(
            "Property '{key}' must not be less than {min}"
        )));
    }
    match max {
        Some(max) if value > max => Err(invalid_argument(format!(
            "Property '{key}' must not be greater than {max}"
        ))),
        _ => Ok(value),
    }
}

pub(super) fn get_optional_property_with_limits<'a, T: Property<'a> + PartialOrd + Display>(
    payload: &'a JsonObject,
    key: &str,
    min: T,
    max: Option<T>,
) -> Result<Option<T>, WebDriverError> {
    payload
        .get(key)
        .map(|_| get_property_with_limits(payload, key, min, max))
        .transpose()
}

/// The JSON object that the payload is.
pub(super) fn object_of(payload: &Json) -> Result<&JsonObject, WebDriverError> {
    match payload {
        Json::Object(object) => Ok(object),
        _ => Err(invalid_argument("Payload is not a JSON object")),
    }
}
