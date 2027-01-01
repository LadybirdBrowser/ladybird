/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The console of the page, and what the user types into it.

use ak::time::UnixDateTime;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::debugger::{DebuggerEvaluationResult, DebuggerValue};
use super::{HostCall, HostRequest, HostTopic, InspectedTab, Subscription, time};

/// The name of a method of the console, which is its level as well.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConsoleLogLevel {
    Assert,
    Count,
    CountReset,
    Debug,
    Dir,
    #[serde(rename = "dirxml")]
    DirXml,
    Error,
    Group,
    GroupCollapsed,
    Info,
    Log,
    TimeEnd,
    TimeLog,
    Table,
    Trace,
    Warn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConsoleLogType {
    #[serde(rename = "consoleAPI")]
    ConsoleApi,
    LogPoint,
    LogPointError,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StackFrame {
    pub function: Option<String>,
    pub file: Option<String>,
    pub line: Option<usize>,
    pub column: Option<usize>,
}

/// As `{ "timestamp": .., "output": { "type": "log", .. } }`, with the nanoseconds since the epoch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConsoleOutput {
    #[serde(with = "time")]
    pub timestamp: UnixDateTime,
    pub output: ConsoleOutputType,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum ConsoleOutputType {
    Log {
        level: ConsoleLogLevel,
        /// An object in them has an "objectId" where the client wants an "actor".
        arguments: Vec<Value>,
        log_type: ConsoleLogType,
        location: Option<StackFrame>,
        stacktrace: Option<Vec<StackFrame>>,
    },
    Error {
        name: String,
        message: String,
        trace: Vec<StackFrame>,
        inside_promise: bool,
    },
    Trace {
        label: String,
        stack: Vec<StackFrame>,
    },
    /// The end of the latest group that is still open.
    GroupEnd,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsoleInputCompletion {
    /// Missing if the input does not end in a name to complete, which is not the same as no matches.
    pub matches: Option<Vec<String>>,
    /// The part of the input that the matches complete.
    pub match_prop: String,
}

impl InspectedTab {
    /// Tells of what the page logs. Nothing comes before `start_sending_console_output()` says what should.
    pub fn listen_for_console_messages(&self, on_output: impl Fn(ConsoleOutput) + 'static) -> Subscription {
        self.subscribe(HostTopic::ConsoleMessages, &json!({}), on_output)
    }

    pub fn start_sending_console_output(&self, messages: bool, errors: bool) {
        self.tell(
            HostCall::StartSendingConsoleOutput,
            &json!({ "messages": messages, "errors": errors }),
        );
    }

    /// What the source throws goes to the console of the page, and the answer is undefined then.
    pub fn evaluate_javascript(&self, source: &str, on_answer: impl FnOnce(Result<DebuggerValue, String>) + 'static) {
        self.request(HostRequest::EvaluateJavaScript, &json!({ "source": source }), on_answer);
    }

    /// Gives what the input throws, or its syntax error, as a result too. The page does not hear of it.
    pub fn evaluate_console_input(
        &self,
        source: &str,
        on_answer: impl FnOnce(Result<DebuggerEvaluationResult, String>) + 'static,
    ) {
        self.request(
            HostRequest::EvaluateConsoleInput,
            &json!({ "source": source }),
            on_answer,
        );
    }

    pub fn complete_console_input(
        &self,
        input: &str,
        on_answer: impl FnOnce(Result<ConsoleInputCompletion, String>) + 'static,
    ) {
        self.request(HostRequest::CompleteConsoleInput, &json!({ "input": input }), on_answer);
    }
}
