/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the parses of a thread's documents rejected, for the "CSS Errors" item of the debug menu.

use super::{DeclarationRejection, ParsedStyleSheet, SyntaxDiagnostic, SyntaxDiagnosticCode};
use crate::css::property_metadata::property_name;
use std::cell::RefCell;
use std::collections::HashMap;

thread_local! {
    /// How often each error was reported, by its text.
    pub(super) static REPORTED_ERRORS: RefCell<HashMap<String, u32>> = RefCell::default();
}

fn report(error: String) {
    REPORTED_ERRORS.with_borrow_mut(|errors| *errors.entry(error).or_default() += 1);
}

impl ParsedStyleSheet {
    /// Reports the diagnostics and the rejected declarations of the parse. A document that takes a shared parse reports
    /// them again.
    pub fn report_errors(&self) {
        for diagnostic in &self.diagnostics {
            if let Some(error) = self.describe_diagnostic(diagnostic) {
                report(error);
            }
        }
        for &index in &self.declaration_errors {
            let declaration = &self.declarations[index as usize];
            match declaration.rejection {
                DeclarationRejection::None | DeclarationRejection::IgnoredVendorPrefix => {}
                DeclarationRejection::UnknownProperty => report(format!(
                    "Unknown property '{}' in style rule.",
                    self.text(declaration.name_offset, declaration.name_length)
                )),
                DeclarationRejection::InvalidValue => report(format!(
                    "Property '{}' in style rule has invalid value `{}`.",
                    property_name(declaration.property_id),
                    self.text(declaration.value_source_offset, declaration.value_source_length)
                )),
            }
        }
    }

    fn text(&self, offset: usize, length: usize) -> String {
        String::from_utf16_lossy(&self.values[offset..][..length])
    }

    fn describe_diagnostic(&self, diagnostic: &SyntaxDiagnostic) -> Option<String> {
        use SyntaxDiagnosticCode::*;
        let primary = || self.text(diagnostic.primary_offset, diagnostic.primary_length);
        let reason = match diagnostic.code {
            BadString | BadUrl => {
                return Some(format!(
                    "{} at {}:{}-{}:{}.",
                    if diagnostic.code == BadString {
                        "Bad string token"
                    } else {
                        "Bad URL token"
                    },
                    diagnostic.start_line,
                    diagnostic.start_column,
                    diagnostic.end_line,
                    diagnostic.end_column
                ));
            }
            UnknownRule => return Some(format!("Unknown rule '{}'.", primary())),
            InvalidRuleLocation => {
                return Some(format!(
                    "'{}' rule is invalid inside {}",
                    self.text(diagnostic.secondary_offset, diagnostic.secondary_length),
                    primary()
                ));
            }
            StyleSelectorsInvalid => "Selectors invalid.",
            StyleEmptySelector => "Empty selector.",
            LayerInvalidName => "Not a valid layer name.",
            LayerContainsInvalidName => "Contains invalid layer name.",
            KeyframesInvalidName => "Invalid keyframes name.",
            PositionTryInvalidName => "Invalid position-try name.",
            NamespaceMustBeStatement => "Must be a statement, not a block.",
            NamespaceInvalidPrelude => "Invalid namespace prelude.",
            MediaExpectedBlock => "Expected a block.",
            KeyframesMustBeBlock
            | SupportsMustBeBlock
            | ContainerMustBeBlock
            | CounterStyleMustBeBlock
            | FontFaceMustBeBlock
            | FontFeatureValuesMustBeBlock
            | FontPaletteValuesMustBeBlock
            | FunctionMustBeBlock
            | PageMustBeBlock
            | MarginMustBeBlock
            | PositionTryMustBeBlock
            | StartingStyleMustBeBlock => "Must be a block, not a statement.",
            SupportsClauseInvalid => "Supports clause invalid.",
            ContainerConditionsInvalid => "Invalid container condition list.",
            CounterStyleMissingName => "Missing counter style name.",
            FontPaletteValuesInvalidName => "Expected a single <dashed-ident> as the palette name.",
            FontFacePreludeNotAllowed | MarginPreludeNotAllowed | StartingStylePreludeNotAllowed => {
                "Prelude is not allowed."
            }
            ImportInvalid
            | KeyframeSelectorsInvalid
            | FontFeatureValuesPreludeInvalid
            | FunctionPreludeInvalid
            | PagePreludeInvalid
            | PropertyPreludeInvalid
            | ScopeInvalid
            | MisplacedImport
            | MisplacedNamespace
            | InvalidRuleContext => return None,
        };
        Some(format!(
            "'{}' rule with prelude `{}` is invalid: {reason}",
            primary(),
            self.text(diagnostic.prelude_offset, diagnostic.prelude_length)
        ))
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_css_report_parse_errors(parse: &ParsedStyleSheet) {
    parse.report_errors();
}

/// Logs every error that was reported on this thread.
#[unsafe(no_mangle)]
pub extern "C" fn rust_css_dump_parse_errors() {
    REPORTED_ERRORS.with_borrow(|errors| {
        // TODO: Organise this in some way?
        ak::dbgln!("{} CSS errors reported:", errors.len());
        for (error, occurrences) in errors {
            ak::dbgln!("- {error} ({occurrences} occurrences)");
        }
    });
}
