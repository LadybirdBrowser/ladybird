/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The authenticator that is built into the browser, which keeps its credentials with the platform. The platform asks
//! and verifies the user of the device before each operation.

use super::host::{CredentialPresence, Document, Host, Means};
use super::{Answer, get_assertion_using, make_credential_using};
use crate::authenticator::{Authenticator, AuthenticatorConfiguration, AuthenticatorError, Credential};
use crate::ceremony::{GetAssertionRequest, MakeCredentialRequest};
use crate::client_data::base64url_encode;
use serde_json::{Value, json};
use std::io::Write;

fn warn(message: std::fmt::Arguments) {
    // NB: eprintln!() panics if it cannot write.
    writeln!(std::io::stderr(), "{message}").ok();
}

pub struct PlatformAuthenticator {
    authenticator: Authenticator,
    pub has_loaded_credentials: bool,
    /// Whether the settings pages do not know yet that the credentials changed.
    did_change: bool,
}

impl Default for PlatformAuthenticator {
    fn default() -> Self {
        Self {
            authenticator: Authenticator {
                configuration: AuthenticatorConfiguration {
                    has_resident_key: true,
                    has_user_verification: true,
                    // NB: The built-in authenticator keeps no signature counter, so the counter of a credential stays
                    //     at zero.
                    has_signature_counter: false,
                    // NB: The platform asks and verifies the user before each operation of this authenticator.
                    is_user_consenting: true,
                    is_user_verified: true,
                    default_backup_eligibility: false,
                    default_backup_state: false,
                },
                transport: "internal",
                credentials: Vec::new(),
            },
            has_loaded_credentials: false,
            did_change: false,
        }
    }
}

impl PlatformAuthenticator {
    pub fn take_did_change(&mut self) -> bool {
        std::mem::take(&mut self.did_change)
    }

    /// Reads the credentials from the platform, and says whether the authenticator has them.
    pub fn load(&mut self, host: &Host) -> bool {
        // NB: A read that failed is done again the next time, so that an error that goes away costs no passkey.
        if !self.has_loaded_credentials
            && host.has(Means::PlatformBackend)
            && let Some(credentials) = host.load_credentials()
        {
            for credential in credentials {
                self.authenticator.add_credential(credential);
            }
            self.has_loaded_credentials = true;
            // NB: A settings page that could not show the passkeys before can show them now.
            self.did_change = true;
        }
        self.has_loaded_credentials
    }

    pub fn credential_options(&self, request: &GetAssertionRequest) -> Vec<&Credential> {
        request.credential_options(&self.authenticator)
    }

    /// Makes the credential, for a user that the platform verified, and gives it to the platform to keep.
    pub fn make_credential(&mut self, host: &Host, document: &Document, request: &MakeCredentialRequest) -> Answer {
        const REFUSED: Answer = Answer::Refused(AuthenticatorError::NotAllowed);
        // NB: Without the credentials that the platform keeps, the client cannot tell which of them the new one takes
        //     the place of.
        if !self.load(host) {
            return REFUSED;
        }

        let before = self.authenticator.credentials.clone();
        let answer = make_credential_using(&mut [&mut self.authenticator], document, request);
        let Answer::Created { attestation, .. } = &answer else {
            return answer;
        };
        let new_id = &attestation.credential_id;
        // NB: Each way out of here can leave the platform with other passkeys than it had.
        self.did_change = true;

        // NB: A discoverable credential takes the place of those that the authenticator has for the same account of
        //     the Relying Party. The platform has each of them under its own credential ID.
        let displaced_credentials: Vec<Credential> = before
            .into_iter()
            .filter(|credential| self.authenticator.look_up_credential(&credential.id).is_none())
            .collect();

        // NB: A credential that the platform did not take does not exist, and then the credentials before it stay.
        let is_stored = self.authenticator.look_up_credential(new_id).is_some_and(|credential| {
            // NB: The authenticator keeps the private key as the platform does.
            host.protect_private_key(credential);
            host.store_credential(credential)
        });
        if !is_stored {
            self.authenticator.remove_credential(new_id);
            for credential in displaced_credentials {
                self.authenticator.add_credential(credential);
            }
            return REFUSED;
        }

        // NB: A credential that the platform keeps is there again after a restart, beside the one that took its place.
        //     When the platform does not let one go, the new credential does not exist, and the credentials before it
        //     stay.
        let mut removed_credentials = Vec::new();
        for credential in &displaced_credentials {
            // NB: The platform can keep the private key of a credential to itself until the credential signs. It gives
            //     the key here, while it still has the credential, so that the credential can be put back.
            // NB: A credential without a private key cannot be put back, so it stays in the platform when the platform
            //     does not give its key.
            let mut restorable = credential.clone();
            let is_restorable = host.unprotect_private_key(&mut restorable) || !restorable.private_key.is_empty();
            if !is_restorable || !host.remove_credential(&credential.id) {
                break;
            }
            removed_credentials.push(restorable);
        }
        if removed_credentials.len() == displaced_credentials.len() {
            return answer;
        }

        // NB: Putting things back can fail too. The authenticator then has what the platform has, so that a restart
        //     changes nothing: a credential that the platform lost is gone, and a new credential that the platform kept
        //     stays for the user to remove in the settings.
        let mut lost_credential_ids = Vec::new();
        for credential in &mut removed_credentials {
            host.protect_private_key(credential);
            if !host.store_credential(credential) {
                warn(format_args!("Could not put a passkey back in the platform"));
                lost_credential_ids.push(credential.id.clone());
            }
        }
        if host.remove_credential(new_id) {
            self.authenticator.remove_credential(new_id);
        } else {
            warn(format_args!("Could not remove a passkey from the platform"));
        }
        for credential in displaced_credentials {
            if !lost_credential_ids.contains(&credential.id) {
                self.authenticator.add_credential(credential);
            }
        }
        REFUSED
    }

    /// Gets the assertion, for a user that the platform verified, with the one credential that the user chose, when
    /// they did.
    pub fn get_assertion(
        &mut self,
        host: &Host,
        document: &Document,
        request: &GetAssertionRequest,
        chosen_credential_id: Option<Vec<u8>>,
    ) -> Answer {
        let request = &GetAssertionRequest {
            challenge: request.challenge.clone(),
            rp_id: request.rp_id.clone(),
            allow_credential_ids: match chosen_credential_id {
                Some(id) => vec![id],
                None => request.allow_credential_ids.clone(),
            },
            ..*request
        };
        self.load(host);

        // NB: The user can remove a passkey from the platform while the browser runs, and nothing signs with it then. A
        //     platform that cannot say if it has a passkey did not say that it is gone: the passkey stays, and nothing
        //     signs this time.
        let presences: Vec<(Vec<u8>, CredentialPresence)> = self
            .credential_options(request)
            .into_iter()
            .map(|option| (option.id.clone(), host.presence_of_credential(&option.id)))
            .collect();
        for (id, _) in presences
            .iter()
            .filter(|(_, presence)| *presence == CredentialPresence::Gone)
        {
            self.did_change |= self.authenticator.remove_credential(id);
        }
        if presences
            .iter()
            .any(|(_, presence)| *presence == CredentialPresence::Unknown)
        {
            return Answer::Refused(AuthenticatorError::NotAllowed);
        }

        // NB: The user is verified, so the platform lets the authenticator sign with the credentials of the request for
        //     as long as the operation takes.
        // NB: Each credential gets back the private key as the platform keeps it, which nothing has to make again. A
        //     private key in plain form thus never outlives the operation.
        let mut protected_private_keys = Vec::new();
        for (id, _) in presences {
            if let Some(credential) = self.authenticator.look_up_credential(&id) {
                protected_private_keys.push((id, credential.private_key.clone()));
                if !host.unprotect_private_key(credential) {
                    warn(format_args!(
                        "Passkeys: The platform did not give the private key of a passkey for {}, so the passkey cannot sign",
                        credential.rp_id
                    ));
                }
            }
        }
        let answer = get_assertion_using(&mut [&mut self.authenticator], document, request);
        for (id, private_key) in protected_private_keys {
            if let Some(credential) = self.authenticator.look_up_credential(&id) {
                credential.private_key = private_key;
            }
        }

        // NB: The platform keeps when the credential was last used. The assertion does not depend on that.
        if let Answer::Asserted { assertion, .. } = &answer
            && let Some(credential) = self.authenticator.look_up_credential(&assertion.credential_id)
        {
            host.update_credential(credential);
            self.did_change = true;
        }
        answer
    }

    /// The passkeys as the settings show them, or nothing when the platform could not be read, which cannot say then
    /// which passkeys there are.
    pub fn passkeys(&self) -> Option<Vec<Value>> {
        let passkey = |credential: &Credential| {
            let mut entry = json!({
                "id": base64url_encode(&credential.id),
                "site": credential.rp_id,
                "account": String::from_utf16_lossy(&credential.account().to_utf16()),
            });
            // NB: Milliseconds since the epoch, as a JS Date takes them.
            if let Some(time) = credential.creation_time {
                entry["created"] = time.milliseconds_since_epoch().into();
            }
            if let Some(time) = credential.last_used_time {
                entry["lastUsed"] = time.milliseconds_since_epoch().into();
            }
            entry
        };
        self.has_loaded_credentials
            .then(|| self.authenticator.credentials.iter().map(passkey).collect())
    }

    /// Whether the passkey is gone, from the platform too.
    pub fn remove_passkey(&mut self, host: &Host, id: &[u8]) -> bool {
        // NB: An authenticator that could not read the platform cannot say that the credential is not there.
        if !self.load(host) {
            return false;
        }
        // NB: Only a credential that the authenticator knows is removed from the platform. The platform loses it first:
        //     One that it keeps is there again after a restart, so the authenticator keeps it too, and the user is told.
        if self.authenticator.look_up_credential(id).is_some() && !host.remove_credential(id) {
            return false;
        }
        self.authenticator.remove_credential(id);
        // NB: A page that asks to remove a credential that is not there shows passkeys that changed.
        self.did_change = true;
        true
    }
}
