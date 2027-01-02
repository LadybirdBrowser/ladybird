/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Typed readers of JSON that comes from somewhere else, which need not have the types that the reader expects.

use serde_json::{Map, Value};

/// The number, if it is one that the type has. How it was written makes no difference.
pub fn integer<T: TryFrom<i128>>(value: &Value) -> Option<T> {
    let integer = value
        .as_i64()
        .map(i128::from)
        .or_else(|| value.as_u64().map(i128::from));
    // NB: The conversion saturates to a value that no type here has.
    let integral_float = || {
        value
            .as_f64()
            .filter(|value| value.fract() == 0.0)
            .map(|value| value as i128)
    };
    T::try_from(integer.or_else(integral_float)?).ok()
}

/// Typed access to the members of an object. A member of another type is as good as none.
pub trait Members {
    fn member(&self, key: &str) -> Option<&Value>;

    fn bool(&self, key: &str) -> Option<bool> {
        self.member(key)?.as_bool()
    }

    fn string(&self, key: &str) -> Option<&str> {
        self.member(key)?.as_str()
    }

    fn integer<T: TryFrom<i128>>(&self, key: &str) -> Option<T> {
        integer(self.member(key)?)
    }

    fn array(&self, key: &str) -> impl Iterator<Item = &Value> {
        self.member(key).and_then(Value::as_array).into_iter().flatten()
    }

    fn object(&self, key: &str) -> Option<&Map<String, Value>> {
        self.member(key)?.as_object()
    }

    fn named<T: Named>(&self, key: &str) -> Option<T> {
        T::from_name(self.string(key)?)
    }
}

impl Members for Map<String, Value> {
    fn member(&self, key: &str) -> Option<&Value> {
        self.get(key)
    }
}

impl Members for Value {
    fn member(&self, key: &str) -> Option<&Value> {
        self.get(key)
    }
}

/// A choice that has a name in the JSON.
pub trait Named: Copy + PartialEq + 'static {
    const NAMES: &[(Self, &str)];

    fn name(self) -> &'static str {
        let entry = Self::NAMES.iter().find(|(value, _)| *value == self);
        entry.expect("every choice has a name").1
    }

    fn from_name(name: &str) -> Option<Self> {
        Some(Self::NAMES.iter().find(|entry| entry.1 == name)?.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn integers_have_to_fit_the_type() {
        assert_eq!(integer::<u8>(&json!(255)), Some(255));
        assert_eq!(integer::<u8>(&json!(256)), None);
        assert_eq!(integer::<u8>(&json!(-1)), None);
        assert_eq!(integer::<u64>(&json!(u64::MAX)), Some(u64::MAX));
        assert_eq!(integer::<i32>(&json!(3.0)), Some(3));
        assert_eq!(integer::<i32>(&json!(3.5)), None);
        assert_eq!(integer::<i64>(&json!(1e300)), None);
        assert_eq!(integer::<i32>(&json!("3")), None);
    }

    #[test]
    fn a_member_of_another_type_is_as_good_as_none() {
        let value = json!({ "name": "x", "on": true, "list": [1, 2] });
        assert_eq!(value.string("name"), Some("x"));
        assert_eq!(value.bool("name"), None);
        assert_eq!(value.bool("on"), Some(true));
        assert_eq!(value.array("list").count(), 2);
        assert_eq!(value.array("on").count(), 0);
        assert!(value.object("list").is_none());
        assert!(json!(1).member("name").is_none());
    }
}
