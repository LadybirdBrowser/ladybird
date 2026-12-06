/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Command line options with getopt's rules, and the usage text of the command line tools.

use core::ffi::c_int;
use std::io::{self, Write};

#[derive(Clone, Copy)]
enum Target<T> {
    Help,
    Version,
    Tool(T),
}

pub struct OptionDescription<T> {
    help_string: &'static str,
    long_name: &'static str,
    short_name: Option<u8>,
    takes_value: bool,
    value_name: Option<&'static str>,
    target: Target<T>,
}

const fn ascii_short_name(short_name: Option<u8>) -> Option<u8> {
    if let Some(name) = short_name {
        assert!(name.is_ascii(), "Short option names must be ASCII");
    }
    short_name
}

pub const fn option<T>(
    help_string: &'static str,
    long_name: &'static str,
    short_name: Option<u8>,
    target: T,
) -> OptionDescription<T> {
    OptionDescription {
        help_string,
        long_name,
        short_name: ascii_short_name(short_name),
        takes_value: false,
        value_name: None,
        target: Target::Tool(target),
    }
}

pub const fn option_with_value<T>(
    help_string: &'static str,
    long_name: &'static str,
    short_name: Option<u8>,
    value_name: Option<&'static str>,
    target: T,
) -> OptionDescription<T> {
    OptionDescription {
        help_string,
        long_name,
        short_name: ascii_short_name(short_name),
        takes_value: true,
        value_name,
        target: Target::Tool(target),
    }
}

const fn built_in_option<T>(
    help_string: &'static str,
    long_name: &'static str,
    target: Target<T>,
) -> OptionDescription<T> {
    OptionDescription {
        help_string,
        long_name,
        short_name: None,
        takes_value: false,
        value_name: None,
        target,
    }
}

pub struct PositionalArgument {
    pub name: &'static str,
    pub help_string: &'static str,
    pub required: bool,
    pub variadic: bool,
}

pub struct ArgsParser<'a, T> {
    pub general_help: Option<&'static str>,
    pub options: &'a [OptionDescription<T>],
    pub positional_arguments: &'static [PositionalArgument],
}

impl<T: Copy> ArgsParser<'_, T> {
    const BUILT_IN_OPTIONS: [OptionDescription<T>; 2] = [
        built_in_option("Display help message and exit", "help", Target::Help),
        built_in_option("Print version", "version", Target::Version),
    ];

    pub fn print_usage(&self, file: &mut dyn Write, argv0: &str) -> io::Result<()> {
        let built_in_options = Self::BUILT_IN_OPTIONS;
        let options = || built_in_options.iter().chain(self.options);

        write!(file, "Usage:\n\t\x1b[1m{argv0}\x1b[0m")?;
        for option in options().filter(|option| matches!(option.target, Target::Tool(_))) {
            if option.takes_value {
                // NB: The synopsis has always shown a missing value name as "(null)".
                let value_name = option.value_name.unwrap_or("(null)");
                write!(file, " [--{} {value_name}]", option.long_name)?;
            } else {
                write!(file, " [--{}]", option.long_name)?;
            }
        }
        for argument in self.positional_arguments {
            let ellipsis = if argument.variadic { "..." } else { "" };
            if argument.required {
                write!(file, " <{}{ellipsis}>", argument.name)?;
            } else {
                write!(file, " [{}{ellipsis}]", argument.name)?;
            }
        }
        writeln!(file)?;

        if let Some(general_help) = self.general_help {
            writeln!(file, "\nDescription:")?;
            writeln!(file, "{general_help}")?;
        }

        writeln!(file, "\nOptions:")?;
        for option in options() {
            write!(file, "\t")?;
            if let Some(short_name) = option.short_name {
                write!(file, "\x1b[1m-{}\x1b[0m", char::from(short_name))?;
                if let Some(value_name) = option.value_name {
                    write!(file, " {value_name}")?;
                }
                write!(file, ", ")?;
            }
            write!(file, "\x1b[1m--{}\x1b[0m", option.long_name)?;
            if let Some(value_name) = option.value_name {
                write!(file, " {value_name}")?;
            }
            writeln!(file, "\t{}", option.help_string)?;
        }

        if !self.positional_arguments.is_empty() {
            writeln!(file, "\nArguments:")?;
        }
        for argument in self.positional_arguments {
            writeln!(file, "\t\x1b[1m{}\x1b[0m\t{}", argument.name, argument.help_string)?;
        }
        Ok(())
    }

    /// Returns the exit code instead when it fails or shows the help or the version.
    pub fn parse(
        &self,
        arguments: &[String],
        output: &mut dyn Write,
        mut accept_value: impl FnMut(T, &str) -> bool,
    ) -> Result<Vec<String>, c_int> {
        fn text(bytes: &[u8]) -> &str {
            str::from_utf8(bytes).expect("UTF-8 arguments are only split at ASCII option names")
        }
        let values = self.parse_bytes(arguments.iter().map(String::as_bytes), output, |target, bytes| {
            accept_value(target, text(bytes))
        })?;
        Ok(values.into_iter().map(|bytes| text(bytes).to_owned()).collect())
    }

    /// Parses arguments as the bytes the operating system passed.
    pub fn parse_bytes<'a>(
        &self,
        mut arguments: impl Iterator<Item = &'a [u8]>,
        output: &mut dyn Write,
        mut accept_value: impl FnMut(T, &'a [u8]) -> bool,
    ) -> Result<Vec<&'a [u8]>, c_int> {
        let built_in_options = Self::BUILT_IN_OPTIONS;
        let options = || built_in_options.iter().chain(self.options);

        let argv0 = String::from_utf8_lossy(arguments.next().unwrap_or(b"<exe>"));
        let fail = || -> c_int {
            let _ = self.print_usage(&mut io::stderr(), &argv0);
            1
        };

        let mut show_help = false;
        let mut show_version = false;
        let mut accept = |option: &OptionDescription<T>, value: &'a [u8]| -> Result<(), c_int> {
            match option.target {
                Target::Help => show_help = true,
                Target::Version => show_version = true,
                Target::Tool(target) => {
                    if !accept_value(target, value) {
                        eprintln!(
                            "\x1b[31mInvalid value for option \x1b[1m--{}\x1b[22m\x1b[0m",
                            option.long_name
                        );
                        return Err(fail());
                    }
                }
            }
            Ok(())
        };

        let mut positional_values = Vec::new();
        while let Some(argument) = arguments.next() {
            if argument == b"--" {
                positional_values.extend(arguments);
                break;
            }
            if !argument.starts_with(b"-") || argument == b"-" {
                positional_values.push(argument);
                continue;
            }

            if let Some(long_argument) = argument.strip_prefix(b"--") {
                let found = options().find_map(|option| {
                    let rest = long_argument.strip_prefix(option.long_name.as_bytes())?;
                    if rest.is_empty() {
                        return Some((option, None));
                    }
                    rest.strip_prefix(b"=").map(|value| (option, Some(value)))
                });
                let Some((option, value)) = found else {
                    eprintln!(
                        "Unrecognized option \x1b[1m{}\x1b[22m",
                        String::from_utf8_lossy(argument)
                    );
                    return Err(fail());
                };
                if !option.takes_value {
                    if value.is_some() {
                        eprintln!(
                            "Option \x1b[1m--{}\x1b[22m doesn't accept an argument",
                            option.long_name
                        );
                        return Err(fail());
                    }
                    accept(option, b"")?;
                    continue;
                }
                let Some(value) = value.or_else(|| arguments.next()) else {
                    eprintln!("Missing value for option \x1b[1m--{}\x1b[22m", option.long_name);
                    return Err(fail());
                };
                accept(option, value)?;
                continue;
            }

            for (position, &short_name) in argument.iter().enumerate().skip(1) {
                let Some(option) = options().find(|option| option.short_name == Some(short_name)) else {
                    eprintln!(
                        "Unrecognized option \x1b[1m-{}\x1b[22m",
                        String::from_utf8_lossy(&[short_name])
                    );
                    return Err(fail());
                };
                if !option.takes_value {
                    accept(option, b"")?;
                    continue;
                }
                let attached_value = Some(&argument[position + 1..]).filter(|value| !value.is_empty());
                let Some(value) = attached_value.or_else(|| arguments.next()) else {
                    eprintln!("Missing value for option \x1b[1m-{}\x1b[22m", char::from(short_name));
                    return Err(fail());
                };
                accept(option, value)?;
                break;
            }
        }

        if show_version {
            let _ = writeln!(output, "Version 1.0");
            return Err(0);
        }
        if show_help {
            let _ = self.print_usage(output, &argv0);
            return Err(0);
        }

        let takes_any_number = self.positional_arguments.iter().any(|argument| argument.variadic);
        if !takes_any_number && positional_values.len() > self.positional_arguments.len() {
            return Err(fail());
        }
        let required_count = self
            .positional_arguments
            .iter()
            .filter(|argument| argument.required)
            .count();
        if positional_values.len() < required_count {
            return Err(fail());
        }
        Ok(positional_values)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_non_utf8_option_values_and_positional_arguments() {
        const PARSER: ArgsParser<'static, ()> = ArgsParser {
            general_help: None,
            options: &[option_with_value("", "link", Some(b'l'), Some("file"), ())],
            positional_arguments: &[PositionalArgument {
                name: "file",
                help_string: "",
                required: true,
                variadic: false,
            }],
        };
        let arguments: &[&[u8]] = &[b"wasm", b"--link=\xff", b"-l\xfe", b"-l", b"\xfd", b"--", b"-\xfc"];
        let mut values = Vec::new();
        let positional = PARSER.parse_bytes(arguments.iter().copied(), &mut io::sink(), |(), value| {
            values.push(value);
            true
        });
        assert_eq!(values, [b"\xff", b"\xfe", b"\xfd"]);
        assert_eq!(positional.unwrap(), [b"-\xfc"]);
    }
}
