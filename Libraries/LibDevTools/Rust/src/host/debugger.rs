/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The debugger, and the values that it and the console show.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::sources::{SourceDescription, SourceIdentifier};
use super::{HostCall, HostRequest, HostTopic, InspectedTab, Subscription};

/// A value of the page, as `{ "type": "number", "value": 1 }`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "camelCase")]
pub enum DebuggerValue {
    Undefined,
    Null,
    Boolean(bool),
    /// What JSON has no number for is the string "NaN", "Infinity", "-Infinity" or "-0".
    Number(#[serde(with = "special_number")] f64),
    String(String),
    /// The digits, without the "n".
    BigInt(String),
    Object(DebuggerObject),
    /// A binding that has no value yet.
    Uninitialized,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DebuggerObject {
    pub object_id: u64,
    pub object_class: String,
    /// What the grip of the object has beyond its type, actor and class, such as its preview. An object in it has an
    /// "objectId" where the client wants an "actor".
    #[serde(default)]
    pub grip_fields: Value,
}

/// How long the page keeps an object: until it goes on after a pause, or until it navigates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DebuggerObjectScope {
    Pause,
    Console,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DebuggerBinding {
    pub name: String,
    pub value: DebuggerValue,
    pub writable: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DebuggerProperty {
    pub name: String,
    pub value: Option<DebuggerValue>,
    pub getter: Option<DebuggerValue>,
    pub setter: Option<DebuggerValue>,
    pub writable: bool,
    pub enumerable: bool,
    pub configurable: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DebuggerObjectProperties {
    pub prototype: Option<DebuggerValue>,
    pub properties: Vec<DebuggerProperty>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DebuggerEvaluationResult {
    /// The result, or what was thrown.
    pub value: DebuggerValue,
    pub is_throw: bool,
    /// The text of what was thrown, such as "TypeError: x is not a function".
    pub exception_message: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DebuggerEnvironmentType {
    Block,
    Function,
    Object,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DebuggerEnvironment {
    pub id: u64,
    #[serde(rename = "type")]
    pub environment_type: DebuggerEnvironmentType,
    pub parent_id: Option<u64>,
    pub function_name: Option<String>,
    pub object: Option<DebuggerValue>,
    pub bindings: Vec<DebuggerBinding>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DebuggerConfiguration {
    pub ignore_caught_exceptions: bool,
    pub pause_on_exceptions: bool,
    pub should_pause_on_debugger_statement: bool,
    pub skip_breakpoints: bool,
}

impl Default for DebuggerConfiguration {
    fn default() -> Self {
        Self {
            ignore_caught_exceptions: true,
            pause_on_exceptions: false,
            should_pause_on_debugger_statement: true,
            skip_breakpoints: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DebuggerBreakpointLocation {
    pub source_id: Option<SourceIdentifier>,
    pub filename: String,
    pub line: u32,
    pub column: Option<u32>,
}

impl DebuggerBreakpointLocation {
    /// NB: The ID of a source is another one after a reload, and not known for a breakpoint from an earlier session.
    pub fn represents_same_breakpoint_as(&self, other: &Self) -> bool {
        if self.line != other.line || self.column != other.column {
            return false;
        }
        if self.source_id.is_some() && other.source_id.is_some() {
            return self.source_id == other.source_id;
        }
        self.filename == other.filename
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DebuggerBreakpointOptions {
    pub condition: Option<String>,
    /// The expressions that a logpoint logs, in place of pausing.
    pub log_value: Option<String>,
    pub show_stacktrace: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DebuggerSourcePosition {
    pub line: u32,
    pub column: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DebuggerBlackboxRange {
    pub start: DebuggerSourcePosition,
    pub end: DebuggerSourcePosition,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DebuggerBlackboxingOperation {
    Blackbox,
    Unblackbox,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DebuggerResumeMode {
    Continue,
    StepInto,
    StepOut,
    StepOver,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DebuggerPauseReason {
    Breakpoint,
    BreakpointConditionThrown,
    DebuggerStatement,
    Entry,
    Exception,
    ResumeLimit,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DebuggerLocation {
    pub source: SourceDescription,
    pub line: u32,
    pub column: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DebuggerFrame {
    pub id: u64,
    pub display_name: String,
    pub location: DebuggerLocation,
    pub this_value: DebuggerValue,
    pub arguments: Vec<DebuggerValue>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DebuggerPause {
    pub reason: DebuggerPauseReason,
    pub reason_message: Option<String>,
    pub exception: Option<DebuggerValue>,
    /// The youngest one comes first.
    pub frames: Vec<DebuggerFrame>,
}

/// As `{ "type": "paused", "pause": { .. } }` or `{ "type": "resumed" }`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum DebuggerEvent {
    Paused { pause: DebuggerPause },
    Resumed,
}

impl InspectedTab {
    /// Attaches the debugger, until the subscription is dropped.
    pub fn attach_debugger(&self, on_event: impl Fn(DebuggerEvent) + 'static) -> Subscription {
        self.subscribe(HostTopic::Debugger, &json!({}), on_event)
    }

    pub fn configure_debugger(&self, configuration: DebuggerConfiguration) {
        self.tell(HostCall::ConfigureDebugger, &json!(configuration));
    }

    pub fn interrupt_debugger(&self) {
        self.tell(HostCall::InterruptDebugger, &json!({}));
    }

    pub fn resume_debugger(&self, mode: DebuggerResumeMode) {
        self.tell(HostCall::ResumeDebugger, &json!({ "mode": mode }));
    }

    /// No ranges mean the whole source.
    pub fn update_debugger_blackboxing(
        &self,
        url: &str,
        ranges: &[DebuggerBlackboxRange],
        operation: DebuggerBlackboxingOperation,
    ) {
        self.tell(
            HostCall::UpdateDebuggerBlackboxing,
            &json!({ "url": url, "ranges": ranges, "operation": operation }),
        );
    }

    pub fn set_debugger_breakpoint(
        &self,
        location: &DebuggerBreakpointLocation,
        options: &DebuggerBreakpointOptions,
        on_answer: impl FnOnce(Result<(), String>) + 'static,
    ) {
        self.request(
            HostRequest::SetDebuggerBreakpoint,
            &json!({ "location": location, "options": options }),
            on_answer,
        );
    }

    pub fn remove_debugger_breakpoint(
        &self,
        location: &DebuggerBreakpointLocation,
        on_answer: impl FnOnce(Result<(), String>) + 'static,
    ) {
        self.request(
            HostRequest::RemoveDebuggerBreakpoint,
            &json!({ "location": location }),
            on_answer,
        );
    }

    /// Gives the environments of the frame, from the innermost one on.
    pub fn retrieve_debugger_environments(
        &self,
        frame_id: u64,
        on_answer: impl FnOnce(Result<Vec<DebuggerEnvironment>, String>) + 'static,
    ) {
        self.request(
            HostRequest::RetrieveDebuggerEnvironments,
            &json!({ "frameId": frame_id }),
            on_answer,
        );
    }

    pub fn evaluate_javascript_in_debugger_frame(
        &self,
        frame_id: u64,
        source: &str,
        on_answer: impl FnOnce(Result<DebuggerEvaluationResult, String>) + 'static,
    ) {
        self.request(
            HostRequest::EvaluateJavaScriptInDebuggerFrame,
            &json!({ "frameId": frame_id, "source": source }),
            on_answer,
        );
    }

    pub fn retrieve_debugger_object_properties(
        &self,
        object_id: u64,
        scope: DebuggerObjectScope,
        on_answer: impl FnOnce(Result<DebuggerObjectProperties, String>) + 'static,
    ) {
        self.request(
            HostRequest::RetrieveDebuggerObjectProperties,
            &json!({ "objectId": object_id, "scope": scope }),
            on_answer,
        );
    }

    /// Gives the positions in the source that a breakpoint can be at.
    pub fn retrieve_debugger_source_positions(
        &self,
        source: SourceIdentifier,
        on_answer: impl FnOnce(Result<Vec<DebuggerSourcePosition>, String>) + 'static,
    ) {
        self.request(HostRequest::RetrieveDebuggerSourcePositions, &json!(source), on_answer);
    }
}

mod special_number {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum NumberOrName {
        Number(f64),
        Name(String),
    }

    pub(super) fn serialize<S: Serializer>(number: &f64, serializer: S) -> Result<S::Ok, S::Error> {
        if number.is_nan() {
            serializer.serialize_str("NaN")
        } else if number.is_infinite() {
            serializer.serialize_str(if *number > 0.0 { "Infinity" } else { "-Infinity" })
        } else if *number == 0.0 && number.is_sign_negative() {
            serializer.serialize_str("-0")
        } else {
            serializer.serialize_f64(*number)
        }
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
        match NumberOrName::deserialize(deserializer)? {
            NumberOrName::Number(number) => Ok(number),
            NumberOrName::Name(name) => match name.as_str() {
                "NaN" => Ok(f64::NAN),
                "Infinity" => Ok(f64::INFINITY),
                "-Infinity" => Ok(f64::NEG_INFINITY),
                "-0" => Ok(-0.0),
                _ => Err(D::Error::custom("not the name of a number")),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_number_survives() {
        let round_trip = |number: f64| {
            let json = serde_json::to_string(&DebuggerValue::Number(number)).unwrap();
            match serde_json::from_str(&json).unwrap() {
                DebuggerValue::Number(number) => number,
                value => panic!("{value:?} is not a number"),
            }
        };
        for number in [
            0.0,
            -0.0,
            1.5,
            -3.0,
            f64::MAX,
            f64::MIN_POSITIVE,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ] {
            assert_eq!(round_trip(number).to_bits(), number.to_bits());
        }
        assert!(round_trip(f64::NAN).is_nan());
        assert_eq!(
            serde_json::from_str::<DebuggerValue>(r#"{"type":"number","value":3}"#).unwrap(),
            DebuggerValue::Number(3.0)
        );
        assert!(serde_json::from_str::<DebuggerValue>(r#"{"type":"number","value":"3"}"#).is_err());
    }

    #[test]
    fn values_have_the_documented_form() {
        let value = DebuggerValue::Object(DebuggerObject {
            object_id: 7,
            object_class: "Array".to_owned(),
            grip_fields: Value::Null,
        });
        assert_eq!(
            json!(value),
            json!({ "type": "object", "value": { "objectId": 7, "objectClass": "Array", "gripFields": null } })
        );
        assert_eq!(json!(DebuggerValue::Undefined), json!({ "type": "undefined" }));
        assert_eq!(
            json!(DebuggerValue::BigInt("12".to_owned())),
            json!({ "type": "bigInt", "value": "12" })
        );
        assert_eq!(json!(DebuggerEvent::Resumed), json!({ "type": "resumed" }));
    }
}
