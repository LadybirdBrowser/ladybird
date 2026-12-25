/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a ceremony does when the security keys gave no credential: ask the user for a PIN and run again, or end, with
//! or without a message for the user.

use super::ctap::SecurityKeyError;
use crate::authenticator::AuthenticatorError;
use crate::passkeys::prompts::{PasskeyMessage, PinPromptReason};

/// An authenticator that is not built in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExternalAuthenticator {
    SecurityKey,
    Phone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfterError {
    /// The user is asked for the PIN, and the ceremony runs again with it.
    AskForPin(PinPromptReason),
    /// The ceremony ends with the error, after the user is told why, when there is something to tell.
    End(Option<PasskeyMessage>, AuthenticatorError),
}

pub fn after_error(error: SecurityKeyError, authenticator: ExternalAuthenticator, can_ask_for_pin: bool) -> AfterError {
    // NB: The user is told about the authenticator that answered.
    let is_phone = authenticator == ExternalAuthenticator::Phone;
    let message = |about_key, about_phone| Some(if is_phone { about_phone } else { about_key });
    match error {
        SecurityKeyError::PinRequired if can_ask_for_pin => AfterError::AskForPin(PinPromptReason::SecurityKeyRequired),
        SecurityKeyError::PinInvalid if can_ask_for_pin => AfterError::AskForPin(PinPromptReason::SecurityKeyWrong),
        // -> If any authenticator returns an error status equivalent to "InvalidStateError",
        //    Throw an "InvalidStateError" DOMException.
        SecurityKeyError::CredentialExcluded => AfterError::End(
            message(
                PasskeyMessage::SecurityKeyAlreadyHasPasskey,
                PasskeyMessage::PhoneAlreadyHasPasskey,
            ),
            AuthenticatorError::InvalidState,
        ),
        // NB: Every other error is one that the Relying Party must not tell apart from a user who did not consent.
        SecurityKeyError::NoCredentials => AfterError::End(
            message(
                PasskeyMessage::SecurityKeyHasNoPasskey,
                PasskeyMessage::PhoneHasNoPasskey,
            ),
            AuthenticatorError::NotAllowed,
        ),
        // NB: A phone asks for no PIN through the client.
        SecurityKeyError::PinBlocked => AfterError::End(
            message(PasskeyMessage::SecurityKeyPinBlocked, PasskeyMessage::PhoneNotSupported),
            AuthenticatorError::NotAllowed,
        ),
        SecurityKeyError::NotSupported => AfterError::End(
            message(
                PasskeyMessage::SecurityKeyNotSupported,
                PasskeyMessage::PhoneNotSupported,
            ),
            AuthenticatorError::NotAllowed,
        ),
        SecurityKeyError::PinRequired | SecurityKeyError::PinInvalid | SecurityKeyError::Failed => {
            AfterError::End(None, AuthenticatorError::NotAllowed)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ExternalAuthenticator::{Phone, SecurityKey};

    #[test]
    fn a_key_that_wants_a_pin_makes_the_client_ask_for_it() {
        assert_eq!(
            after_error(SecurityKeyError::PinRequired, SecurityKey, true),
            AfterError::AskForPin(PinPromptReason::SecurityKeyRequired)
        );
        assert_eq!(
            after_error(SecurityKeyError::PinInvalid, SecurityKey, true),
            AfterError::AskForPin(PinPromptReason::SecurityKeyWrong)
        );
    }

    #[test]
    fn a_client_that_cannot_ask_for_a_pin_ends_the_ceremony() {
        for error in [SecurityKeyError::PinRequired, SecurityKeyError::PinInvalid] {
            assert_eq!(
                after_error(error, SecurityKey, false),
                AfterError::End(None, AuthenticatorError::NotAllowed)
            );
        }
    }

    #[test]
    fn only_an_excluded_credential_is_told_to_the_relying_party() {
        assert_eq!(
            after_error(SecurityKeyError::CredentialExcluded, SecurityKey, true),
            AfterError::End(
                Some(PasskeyMessage::SecurityKeyAlreadyHasPasskey),
                AuthenticatorError::InvalidState
            )
        );
        for (error, message) in [
            (
                SecurityKeyError::NoCredentials,
                Some(PasskeyMessage::SecurityKeyHasNoPasskey),
            ),
            (
                SecurityKeyError::PinBlocked,
                Some(PasskeyMessage::SecurityKeyPinBlocked),
            ),
            (
                SecurityKeyError::NotSupported,
                Some(PasskeyMessage::SecurityKeyNotSupported),
            ),
            (SecurityKeyError::Failed, None),
        ] {
            assert_eq!(
                after_error(error, SecurityKey, true),
                AfterError::End(message, AuthenticatorError::NotAllowed)
            );
        }
    }

    #[test]
    fn the_user_is_told_about_the_phone_that_answered() {
        for (error, message) in [
            (
                SecurityKeyError::CredentialExcluded,
                PasskeyMessage::PhoneAlreadyHasPasskey,
            ),
            (SecurityKeyError::NoCredentials, PasskeyMessage::PhoneHasNoPasskey),
            (SecurityKeyError::PinBlocked, PasskeyMessage::PhoneNotSupported),
            (SecurityKeyError::NotSupported, PasskeyMessage::PhoneNotSupported),
        ] {
            assert!(matches!(after_error(error, Phone, true), AfterError::End(Some(told), _) if told == message));
        }
    }
}
