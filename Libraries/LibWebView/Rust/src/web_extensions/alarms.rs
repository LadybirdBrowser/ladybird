/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The alarms of an extension. The Hub keeps them, so that they outlive the pages of the extension, and a restart of
//! its background page too.
// https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/alarms

use std::collections::BTreeMap;

use serde_json::{Value, json};

/// The most alarms that an extension may have at once.
pub const MAX_ALARMS: usize = 500;

/// The longest name of an alarm, in bytes.
pub const MAX_NAME_LENGTH: usize = 1024;

/// The shortest delay and period of an alarm, in milliseconds. A shorter one is made this long.
pub const MINIMUM_DELAY: f64 = 1000.0;

/// The latest time that ECMAScript can represent, in milliseconds since the epoch. No alarm is scheduled later.
const LATEST_TIME: f64 = 8.64e15;

const MILLISECONDS_PER_MINUTE: f64 = 60.0 * 1000.0;

/// The current time, in milliseconds since the epoch.
pub fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |duration| duration.as_secs_f64() * 1000.0)
}

struct Alarm {
    /// When the alarm fires next, in milliseconds since the epoch.
    scheduled_time: f64,
    /// The period that the extension asked for, in minutes, if the alarm repeats.
    period_in_minutes: Option<f64>,
}

impl Alarm {
    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/alarms/Alarm
    fn data(&self, name: &str) -> Value {
        let mut data = json!({ "name": name, "scheduledTime": self.scheduled_time });
        if let Some(period_in_minutes) = self.period_in_minutes {
            data["periodInMinutes"] = json!(period_in_minutes);
        }
        data
    }
}

/// The delay of `minutes`, in milliseconds, made at least the minimum delay.
fn delay_of(minutes: f64) -> f64 {
    (minutes * MILLISECONDS_PER_MINUTE).clamp(MINIMUM_DELAY, LATEST_TIME)
}

/// The number of a property of the alarm info, if it has the property.
fn number_of(info: &serde_json::Map<String, Value>, property: &str) -> Result<Option<f64>, String> {
    match info.get(property) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => match value.as_f64() {
            Some(number) if number.is_finite() => Ok(Some(number)),
            _ => Err(format!("{property} is not a finite number")),
        },
    }
}

/// The name of an alarm: a string, or the empty string for null.
fn name_of(value: &Value) -> Result<&str, String> {
    let name = match value {
        Value::Null => "",
        Value::String(name) => name,
        _ => return Err("The name of the alarm is not a string".to_owned()),
    };
    if name.len() > MAX_NAME_LENGTH {
        return Err(format!("The name of the alarm is longer than {MAX_NAME_LENGTH} bytes"));
    }
    Ok(name)
}

#[derive(Default)]
pub struct ExtensionAlarms {
    alarms: BTreeMap<String, Alarm>,
}

impl ExtensionAlarms {
    /// Runs the function of the alarms API with the arguments, at `now` in milliseconds since the epoch, and gives
    /// what the call resolves with.
    pub fn handle(&mut self, function: &str, arguments: &[Value], now: f64) -> Result<Value, String> {
        match (function, arguments) {
            ("create", [name, info]) => self.create(name_of(name)?, info, now).map(|()| Value::Null),
            ("get", [name]) => {
                let name = name_of(name)?;
                Ok(self.alarms.get(name).map_or(Value::Null, |alarm| alarm.data(name)))
            }
            ("getAll", []) => Ok(Value::Array(
                self.alarms.iter().map(|(name, alarm)| alarm.data(name)).collect(),
            )),
            ("clear", [name]) => Ok(json!(self.alarms.remove(name_of(name)?).is_some())),
            ("clearAll", []) => {
                let had_alarms = !self.alarms.is_empty();
                self.alarms.clear();
                Ok(json!(had_alarms))
            }
            ("create" | "get" | "getAll" | "clear" | "clearAll", _) => Err("Wrong number of arguments".to_owned()),
            _ => Err(format!("alarms.{function}() is not supported")),
        }
    }

    // https://developer.mozilla.org/en-US/docs/Mozilla/Add-ons/WebExtensions/API/alarms/create
    fn create(&mut self, name: &str, info: &Value, now: f64) -> Result<(), String> {
        let Value::Object(info) = info else {
            return Err("The alarm info is not an object".to_owned());
        };
        let when = number_of(info, "when")?;
        let delay_in_minutes = number_of(info, "delayInMinutes")?;
        let period_in_minutes = number_of(info, "periodInMinutes")?;
        // NB: A time in the past is allowed, and the alarm then fires at once.
        let scheduled_time = match (when, delay_in_minutes.or(period_in_minutes)) {
            (Some(when), _) => when.min(LATEST_TIME),
            (None, Some(minutes)) => (now + delay_of(minutes)).min(LATEST_TIME),
            (None, None) => return Err("The alarm info needs when, delayInMinutes or periodInMinutes".to_owned()),
        };
        if !self.alarms.contains_key(name) && self.alarms.len() >= MAX_ALARMS {
            return Err(format!("An extension cannot have more than {MAX_ALARMS} alarms"));
        }
        self.alarms.insert(
            name.to_owned(),
            Alarm {
                scheduled_time,
                period_in_minutes,
            },
        );
        Ok(())
    }

    /// When the next alarm fires, in milliseconds since the epoch, if there is one.
    pub fn next_scheduled_time(&self) -> Option<f64> {
        self.alarms.values().map(|alarm| alarm.scheduled_time).reduce(f64::min)
    }

    /// The alarms that are due at `now`, for alarms.onAlarm. An alarm that repeats is scheduled again a period from
    /// now, and the others are gone.
    pub fn take_due(&mut self, now: f64) -> Vec<Value> {
        let mut due = Vec::new();
        self.alarms.retain(|name, alarm| {
            if alarm.scheduled_time > now {
                return true;
            }
            due.push(alarm.data(name));
            match alarm.period_in_minutes {
                Some(period_in_minutes) => {
                    alarm.scheduled_time = (now + delay_of(period_in_minutes)).min(LATEST_TIME);
                    true
                }
                None => false,
            }
        });
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(alarms: &mut ExtensionAlarms, function: &str, arguments: &str, now: f64) -> Result<Value, String> {
        let Value::Array(arguments) = serde_json::from_str(arguments).unwrap() else {
            panic!("The arguments are not a list");
        };
        alarms.handle(function, &arguments, now)
    }

    #[test]
    fn alarms_are_created_replaced_and_cleared() {
        let mut alarms = ExtensionAlarms::default();
        assert_eq!(
            call(&mut alarms, "create", r#"["a", {"when": 5000}]"#, 0.0),
            Ok(Value::Null)
        );
        assert_eq!(
            call(&mut alarms, "create", r#"[null, {"delayInMinutes": 1}]"#, 0.0),
            Ok(Value::Null)
        );
        assert_eq!(
            call(&mut alarms, "get", r#"["a"]"#, 0.0),
            Ok(json!({ "name": "a", "scheduledTime": 5000.0 }))
        );
        assert_eq!(
            call(&mut alarms, "get", "[null]", 0.0),
            Ok(json!({ "name": "", "scheduledTime": 60000.0 }))
        );
        assert_eq!(
            call(&mut alarms, "create", r#"["a", {"periodInMinutes": 2}]"#, 0.0),
            Ok(Value::Null)
        );
        assert_eq!(
            call(&mut alarms, "getAll", "[]", 0.0),
            Ok(json!([
                { "name": "", "scheduledTime": 60000.0 },
                { "name": "a", "scheduledTime": 120000.0, "periodInMinutes": 2.0 },
            ]))
        );
        assert_eq!(call(&mut alarms, "clear", r#"["a"]"#, 0.0), Ok(json!(true)));
        assert_eq!(call(&mut alarms, "clear", r#"["a"]"#, 0.0), Ok(json!(false)));
        assert_eq!(call(&mut alarms, "get", r#"["a"]"#, 0.0), Ok(Value::Null));
        assert_eq!(call(&mut alarms, "clearAll", "[]", 0.0), Ok(json!(true)));
        assert_eq!(call(&mut alarms, "clearAll", "[]", 0.0), Ok(json!(false)));
        assert_eq!(alarms.next_scheduled_time(), None);
    }

    #[test]
    fn short_delays_and_periods_are_made_the_minimum() {
        let mut alarms = ExtensionAlarms::default();
        call(&mut alarms, "create", r#"["a", {"delayInMinutes": 0}]"#, 100.0).unwrap();
        call(
            &mut alarms,
            "create",
            r#"["b", {"delayInMinutes": -5, "periodInMinutes": 0.001}]"#,
            100.0,
        )
        .unwrap();
        assert_eq!(alarms.next_scheduled_time(), Some(100.0 + MINIMUM_DELAY));
        let due = alarms.take_due(2000.0);
        assert_eq!(due.len(), 2);
        assert_eq!(alarms.next_scheduled_time(), Some(2000.0 + MINIMUM_DELAY));
    }

    #[test]
    fn due_alarms_fire_once_or_repeat() {
        let mut alarms = ExtensionAlarms::default();
        call(&mut alarms, "create", r#"["past", {"when": 10}]"#, 1000.0).unwrap();
        call(
            &mut alarms,
            "create",
            r#"["repeating", {"when": 500, "periodInMinutes": 1}]"#,
            1000.0,
        )
        .unwrap();
        call(&mut alarms, "create", r#"["later", {"when": 5000}]"#, 1000.0).unwrap();
        assert_eq!(
            alarms.take_due(1000.0),
            vec![
                json!({ "name": "past", "scheduledTime": 10.0 }),
                json!({ "name": "repeating", "scheduledTime": 500.0, "periodInMinutes": 1.0 }),
            ]
        );
        assert!(alarms.take_due(1000.0).is_empty());
        assert_eq!(alarms.next_scheduled_time(), Some(5000.0));
        assert_eq!(alarms.take_due(61000.0).len(), 2);
        assert_eq!(alarms.next_scheduled_time(), Some(121000.0));
    }

    #[test]
    fn alarms_that_are_not_valid_are_refused() {
        let mut alarms = ExtensionAlarms::default();
        let errors = [
            ("create", r#"["a", {}]"#),
            ("create", r#"["a", null]"#),
            ("create", r#"[1, {"when": 1}]"#),
            ("create", r#"["a", {"when": "soon"}]"#),
            ("create", r#"["a"]"#),
            ("get", "[]"),
            ("clear", "[{}]"),
            ("reset", "[]"),
        ];
        for (function, arguments) in errors {
            assert!(
                call(&mut alarms, function, arguments, 0.0).is_err(),
                "{function} {arguments}"
            );
        }
        let long_name = json!(["x".repeat(MAX_NAME_LENGTH + 1), { "when": 1 }]).to_string();
        assert!(call(&mut alarms, "create", &long_name, 0.0).is_err());
        assert_eq!(alarms.next_scheduled_time(), None);
    }

    #[test]
    fn an_extension_has_a_limited_number_of_alarms() {
        let mut alarms = ExtensionAlarms::default();
        for index in 0..MAX_ALARMS {
            let arguments = json!([index.to_string(), { "when": 1 }]).to_string();
            call(&mut alarms, "create", &arguments, 0.0).unwrap();
        }
        assert!(call(&mut alarms, "create", r#"["one more", {"when": 1}]"#, 0.0).is_err());
        assert_eq!(
            call(&mut alarms, "create", r#"["0", {"when": 2}]"#, 0.0),
            Ok(Value::Null)
        );
    }

    #[test]
    fn far_times_stay_representable() {
        let mut alarms = ExtensionAlarms::default();
        call(&mut alarms, "create", r#"["a", {"when": 1e300}]"#, 0.0).unwrap();
        call(&mut alarms, "create", r#"["b", {"periodInMinutes": 1e300}]"#, 0.0).unwrap();
        assert_eq!(alarms.next_scheduled_time(), Some(LATEST_TIME));
    }
}
