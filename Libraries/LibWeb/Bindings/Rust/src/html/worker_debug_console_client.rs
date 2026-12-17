/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The console client of a worker, which prints what the worker logs to the debug output.

use core::fmt::Write;

use libjs_rust::api::{
    ConsoleClient, ConsoleClientMethods, ConsoleLogLevel, ConsolePrinterArguments, ThrowCompletionOr, Utf16View, Value,
    Vm, escape_for_terminal,
};

use crate::bindings::cpp_cell::{LentCppCell, cpp_class};
use crate::bindings::environment_settings_object::CppEnvironmentSettingsObject;

// NB: The client keeps no state: the group stack of its console is as deep as the client indents.
static WORKER_DEBUG_CONSOLE_CLIENT_METHODS: ConsoleClientMethods = ConsoleClientMethods {
    printer,
    wants_table: |_| crate::webdriver::bidi::is_active(""),
    add_css_style_to_current_message: |_, _| {},
    report_exception: |_, _, _, _, _| {},
    // NB: The terminal isn't the page's to clear.
    clear: |_| {},
    end_group: |_| {},
};

fn escaped(text: Utf16View<'_>) -> String {
    escape_for_terminal(&text.to_utf8())
}

// 2.3. Printer(logLevel, args[, options]), https://console.spec.whatwg.org/#printer
fn printer<'vm>(
    client: &ConsoleClient,
    vm: &'vm Vm,
    log_level: ConsoleLogLevel,
    arguments: ConsolePrinterArguments<'vm>,
) -> ThrowCompletionOr<Value> {
    let console = client.console();
    let indent = " ".repeat(console.group_stack_depth() * 2);

    match arguments {
        ConsolePrinterArguments::Trace(trace) => {
            let mut output = String::new();
            if !trace.label.is_empty() {
                let _ = writeln!(
                    output,
                    "{indent}\x1b[36;1m{}\x1b[0m",
                    escaped(Utf16View::of_string(&trace.label))
                );
            }
            for frame in &trace.stack {
                let _ = writeln!(
                    output,
                    "{indent}-> {}",
                    escaped(Utf16View::of_string(&frame.function_name))
                );
            }
            crate::html::debug_output::write_debug_line(&output);
        }
        ConsolePrinterArguments::Group(group) => {
            crate::html::debug_output::write_debug_line(&format!(
                "{indent}\x1b[36;1m{}\x1b[0m",
                escaped(Utf16View::of_string(&group.label))
            ));
        }
        ConsolePrinterArguments::Values(values) => {
            let output = client.generically_format_values(vm, &values)?;
            crate::html::debug_output::output_debug_message(log_level, Utf16View::of_string(&output));
        }
    }
    Ok(Value::UNDEFINED)
}

/// AD-HOC: Gives the console of the realm of the worker's settings object the client that prints to the debug output.
#[unsafe(no_mangle)]
pub extern "C" fn web_html_install_worker_debug_console_client(
    settings: &LentCppCell<cpp_class::EnvironmentSettingsObject>,
) {
    let vm = settings.vm();
    let realm = CppEnvironmentSettingsObject::from_lent(settings).realm();
    let console = realm.intrinsics().console_object(vm).console();
    console.set_client(ConsoleClient::create(vm, console, &WORKER_DEBUG_CONSOLE_CLIENT_METHODS));
}
