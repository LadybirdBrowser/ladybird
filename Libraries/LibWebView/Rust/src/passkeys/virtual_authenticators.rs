/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The authenticators that stand in for the real ones in a test, <https://w3c.github.io/webauthn/#sctn-automation>, and
//! the commands of the WebDriver extension that work on them. The error of a command is a WebDriver error code.

use super::Passkeys;
use crate::authenticator::{Authenticator, AuthenticatorConfiguration, Credential, is_credential_private_key};
use crate::client_data::base64url_encode;
use crate::security_key::Secret;
use crate::web_extensions::extension_uuids::generate_uuid;
use ak::{Base64Alphabet, LastChunkHandling, Utf16String, Utf16StringUnits};
use liburl_rust::url::{HostKind, parse_host};
use serde_json::{Map, Value, json};

type Parameters = Map<String, Value>;

const INVALID_ARGUMENT: &str = "invalid argument";

/// <https://w3c.github.io/webauthn/#virtual-authenticators>
pub struct VirtualAuthenticator {
    id: String,
    /// The view whose test made the authenticator.
    pub view_id: u64,
    pub authenticator: Authenticator,
}

pub fn of_view(authenticators: &mut [VirtualAuthenticator], view_id: u64) -> Vec<&mut Authenticator> {
    let of_view = authenticators
        .iter_mut()
        .filter(|authenticator| authenticator.view_id == view_id);
    of_view.map(|authenticator| &mut authenticator.authenticator).collect()
}

pub fn base64url_decode(encoded: &str) -> Option<Vec<u8>> {
    let result = encoded.is_ascii().then(|| {
        ak::decode_base64(
            Utf16StringUnits::Ascii(encoded.as_bytes()),
            Base64Alphabet::Base64Url,
            LastChunkHandling::Loose,
            None,
        )
    })?;
    result.error.is_none().then_some(result.bytes)
}

fn bytes_member(parameters: &Parameters, key: &str) -> Option<Vec<u8>> {
    base64url_decode(parameters.get(key)?.as_str()?)
}

fn bool_member(parameters: &Parameters, key: &str) -> Option<bool> {
    parameters.get(key)?.as_bool()
}

fn text_member(parameters: &Parameters, key: &str) -> Option<Utf16String> {
    parameters.get(key)?.as_str().map(Utf16String::from_utf8)
}

/// <https://w3c.github.io/webauthn/#rp-id>
fn is_valid_rp_id(rp_id: &str) -> bool {
    // NB: A valid RP ID is a valid domain string. It is also the serialization of its own host here, because that is
    //     the only form that a ceremony takes.
    !rp_id.is_empty()
        && parse_host(rp_id).is_some_and(|host| host.kind == HostKind::Domain && host.serialization == rp_id)
}

/// <https://w3c.github.io/webauthn/#sctn-automation-add-virtual-authenticator>
fn authenticator_from(parameters: &Parameters) -> Result<Authenticator, &'static str> {
    let mut configuration = AuthenticatorConfiguration {
        has_resident_key: false,
        has_user_verification: false,
        has_signature_counter: true,
        is_user_consenting: true,
        is_user_verified: false,
        default_backup_eligibility: false,
        default_backup_state: false,
    };
    let mut has_protocol = false;
    let mut transport = None;
    let mut is_unsupported = false;
    for (key, value) in parameters {
        let flag = match key.as_str() {
            "protocol" => {
                if !matches!(value.as_str(), Some("ctap1/u2f" | "ctap2" | "ctap2_1")) {
                    return Err(INVALID_ARGUMENT);
                }
                has_protocol = true;
                continue;
            }
            "transport" => {
                const TRANSPORTS: [&str; 6] = ["usb", "nfc", "ble", "smart-card", "hybrid", "internal"];
                let name = value
                    .as_str()
                    .and_then(|name| TRANSPORTS.into_iter().find(|known| *known == name));
                transport = Some(name.ok_or(INVALID_ARGUMENT)?);
                continue;
            }
            "extensions" => {
                // FIXME: Support the extensions of the virtual authenticators.
                // NB: An extension that the authenticator does not have is an unsupported operation, and it has none.
                is_unsupported |= !value.as_array().ok_or(INVALID_ARGUMENT)?.is_empty();
                continue;
            }
            "hasResidentKey" => &mut configuration.has_resident_key,
            "hasUserVerification" => &mut configuration.has_user_verification,
            "isUserConsenting" => &mut configuration.is_user_consenting,
            "isUserVerified" => &mut configuration.is_user_verified,
            "defaultBackupEligibility" => &mut configuration.default_backup_eligibility,
            "defaultBackupState" => &mut configuration.default_backup_state,
            // If there is no matching key for key in Authenticator Configuration, return a WebDriver error with
            // WebDriver error code invalid argument.
            _ => return Err(INVALID_ARGUMENT),
        };
        *flag = value.as_bool().ok_or(INVALID_ARGUMENT)?;
    }
    let transport = transport.filter(|_| has_protocol).ok_or(INVALID_ARGUMENT)?;
    if is_unsupported {
        return Err("unsupported operation");
    }
    Ok(Authenticator {
        configuration,
        transport,
        credentials: Vec::new(),
    })
}

/// <https://w3c.github.io/webauthn/#sctn-automation-add-credential>
fn credential_from(parameters: &Parameters, configuration: &AuthenticatorConfiguration) -> Option<Credential> {
    // NB: The signCount is a 32-bit unsigned integer, or null for a credential without a signature counter.
    let sign_count = match parameters.get("signCount")? {
        Value::Null => None,
        value => {
            let count = value
                .as_f64()
                .filter(|count| (0.0..=f64::from(u32::MAX)).contains(count) && count.fract() == 0.0)?;
            Some(count as u32)
        }
    };
    let id = bytes_member(parameters, "credentialId")?;
    let is_resident_credential = bool_member(parameters, "isResidentCredential")?;
    let rp_id = parameters.get("rpId")?.as_str().filter(|rp_id| is_valid_rp_id(rp_id))?;
    // NB: The private key must be one that the authenticator can sign with.
    let private_key = Secret::new(bytes_member(parameters, "privateKey")?);
    if !is_credential_private_key(&private_key) {
        return None;
    }
    let user_handle = match parameters.get("userHandle") {
        None | Some(Value::Null) => None,
        Some(_) => Some(bytes_member(parameters, "userHandle").filter(|handle| handle.len() <= 64)?),
    };
    // A client-side discoverable credential needs an authenticator that can store one, and a user handle.
    if is_resident_credential && (!configuration.has_resident_key || user_handle.is_none()) {
        return None;
    }
    Some(Credential {
        id,
        private_key,
        rp_id: rp_id.to_owned(),
        user_handle,
        is_resident_credential,
        sign_count,
        backup_eligibility: bool_member(parameters, "backupEligibility")
            .unwrap_or(configuration.default_backup_eligibility),
        backup_state: bool_member(parameters, "backupState").unwrap_or(configuration.default_backup_state),
        user_name: text_member(parameters, "userName"),
        user_display_name: text_member(parameters, "userDisplayName"),
        creation_time: None,
        last_used_time: None,
    })
}

/// <https://w3c.github.io/webauthn/#sctn-automation-get-credentials>
fn json_from(credential: &Credential) -> Value {
    let mut object = json!({
        "credentialId": base64url_encode(&credential.id),
        "isResidentCredential": credential.is_resident_credential,
        "rpId": credential.rp_id,
        "privateKey": base64url_encode(&credential.private_key),
        "signCount": credential.sign_count,
        "backupEligibility": credential.backup_eligibility,
        "backupState": credential.backup_state,
    });
    if let Some(user_handle) = &credential.user_handle {
        object["userHandle"] = base64url_encode(user_handle).into();
    }
    for (key, name) in [
        ("userName", &credential.user_name),
        ("userDisplayName", &credential.user_display_name),
    ] {
        if let Some(name) = name {
            object[key] = String::from_utf16_lossy(&name.to_utf16()).into();
        }
    }
    object
}

impl Passkeys {
    /// Runs a command on the virtual authenticators of a view, and gives what the command returns.
    pub fn run_automation_command(&self, view_id: u64, command: &str, parameters: &str) -> Result<Value, &'static str> {
        let Ok(Value::Object(parameters)) = serde_json::from_str(parameters) else {
            return Err(INVALID_ARGUMENT);
        };
        let authenticators = &mut self.state.borrow_mut().virtual_authenticators;
        if command == "addVirtualAuthenticator" {
            let id = generate_uuid();
            authenticators.push(VirtualAuthenticator {
                id: id.clone(),
                view_id,
                authenticator: authenticator_from(&parameters)?,
            });
            return Ok(id.into());
        }

        // If authenticatorId does not match any Virtual Authenticator stored in the Virtual Authenticator Database,
        // return a WebDriver error with WebDriver error code invalid argument.
        let id = parameters.get("authenticatorId").and_then(Value::as_str);
        let index = authenticators
            .iter()
            .position(|authenticator| Some(&*authenticator.id) == id && authenticator.view_id == view_id)
            .ok_or(INVALID_ARGUMENT)?;
        let authenticator = &mut authenticators[index].authenticator;

        match command {
            // https://w3c.github.io/webauthn/#sctn-automation-remove-virtual-authenticator
            "removeVirtualAuthenticator" => {
                authenticators.remove(index);
            }
            "addCredential" => {
                let credential = credential_from(&parameters, &authenticator.configuration).ok_or(INVALID_ARGUMENT)?;
                authenticator.add_credential(credential);
            }
            "getCredentials" => return Ok(authenticator.credentials.iter().map(json_from).collect()),
            // https://w3c.github.io/webauthn/#sctn-automation-remove-credential
            "removeCredential" => {
                let id = bytes_member(&parameters, "credentialId").ok_or(INVALID_ARGUMENT)?;
                if !authenticator.remove_credential(&id) {
                    return Err(INVALID_ARGUMENT);
                }
            }
            "removeAllCredentials" => authenticator.credentials.clear(),
            // https://w3c.github.io/webauthn/#sctn-automation-set-user-verified
            "setUserVerified" => {
                authenticator.configuration.is_user_verified =
                    bool_member(&parameters, "isUserVerified").ok_or(INVALID_ARGUMENT)?;
            }
            _ => return Err("unknown command"),
        }
        Ok(Value::Null)
    }

    pub fn remove_virtual_authenticators_of_view(&self, view_id: u64) {
        let authenticators = &mut self.state.borrow_mut().virtual_authenticators;
        authenticators.retain(|authenticator| authenticator.view_id != view_id);
    }
}
