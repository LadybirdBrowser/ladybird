/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the user is asked and told in a ceremony. The values are those of PasskeyPrompts.h, which the user interface
//! has them from.

/// What the user chooses among.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasskeyChoiceKind {
    Account,
    AccountOrSecurityKey,
    AccountForFormControl,
    Authenticator,
    OtherWaysToSignIn,
    OtherWaysToCreate,
    PasskeysNotRead,
}

/// What the user touches a security key for.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecurityKeyPromptKind {
    SignIn,
    CreatePasskey,
}

/// How far a ceremony is with a phone.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhonePromptState {
    ShowsQRCode,
    BluetoothIsOff,
    BluetoothIsNotAllowed,
    NoBluetooth,
    Connecting,
    WaitingForUser,
}

/// Which PIN the user is asked for, and why. A ceremony itself asks for that of a security key only.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinPromptReason {
    SecurityKeyRequired,
    /// The key did not take the PIN that the user gave before.
    SecurityKeyWrong,
}

/// What the user is told when a ceremony cannot go on.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasskeyMessage {
    SecurityKeyHasNoPasskey,
    SecurityKeyAlreadyHasPasskey,
    SecurityKeyPinBlocked,
    SecurityKeyNotSupported,
    PhoneHasNoPasskey,
    PhoneAlreadyHasPasskey,
    PhoneNotSupported,
}
