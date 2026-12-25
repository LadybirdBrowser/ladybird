/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The part of a ceremony where the client goes through the software authenticators that it can use, and asks each
//! one that fits the request, <https://w3c.github.io/webauthn/#sctn-createCredential> and
//! <https://w3c.github.io/webauthn/#sctn-getAssertion>.

use crate::authenticator::{
    self, Assertion, Authenticator, AuthenticatorAttachment, AuthenticatorError, Credential, GetAssertionParameters,
    MakeCredentialParameters, NewCredential,
};
use crate::security_key::ctap::{ResidentKeyRequirement, UserVerificationRequirement};
use ak::Utf16String;
use ak::time::UnixDateTime;

/// What a page asks for when it creates a credential.
pub struct MakeCredentialRequest {
    pub challenge: Vec<u8>,
    pub rp_id: String,
    pub rp_name: Utf16String,
    pub user_id: Vec<u8>,
    pub user_name: Utf16String,
    pub user_display_name: Utf16String,
    /// The COSEAlgorithmIdentifiers of pubKeyCredParams whose type is "public-key", in the order of preference.
    pub public_key_algorithms: Vec<i32>,
    pub exclude_credential_ids: Vec<Vec<u8>>,
    pub authenticator_attachment: Option<AuthenticatorAttachment>,
    pub resident_key: ResidentKeyRequirement,
    pub user_verification: UserVerificationRequirement,
}

impl MakeCredentialRequest {
    // If the length of pkOptions.user.id is not between 1 and 64 bytes (inclusive) then throw a TypeError.
    // NB: A renderer that sends such an id skipped the check that throws the TypeError.
    pub fn has_valid_user_id(&self) -> bool {
        (1..=64).contains(&self.user_id.len())
    }
}

#[derive(Debug)]
pub struct MadeCredential {
    /// Where the authenticator is that made the credential, and now has it.
    pub authenticator: usize,
    /// Whether the new credential is a client-side discoverable credential.
    pub is_resident_key: bool,
    pub credential: NewCredential,
}

/// <https://w3c.github.io/webauthn/#sctn-createCredential>
pub fn make_credential(
    authenticators: &mut [&mut Authenticator],
    request: &MakeCredentialRequest,
) -> Result<MadeCredential, AuthenticatorError> {
    if !request.has_valid_user_id() {
        return Err(AuthenticatorError::NotAllowed);
    }

    // FIXME: A ceremony that no authenticator completes fails right away, without waiting for lifetimeTimer to
    //        expire.
    for (index, authenticator) in authenticators.iter_mut().enumerate() {
        let configuration = &authenticator.configuration;

        // 2. If pkOptions.authenticatorSelection is present:
        //    1. If pkOptions.authenticatorSelection.authenticatorAttachment is present and its value is not equal to
        //       authenticator's authenticator attachment modality, continue.
        if request
            .authenticator_attachment
            .is_some_and(|attachment| attachment != authenticator.attachment())
        {
            continue;
        }

        //    2. If pkOptions.authenticatorSelection.residentKey is present and set to required: If the authenticator
        //       is not capable of storing a client-side discoverable public key credential source, continue.
        if request.resident_key == ResidentKeyRequirement::Required && !configuration.has_resident_key {
            continue;
        }

        //    3. If pkOptions.authenticatorSelection.userVerification is set to required and the authenticator is not
        //       capable of performing user verification, continue.
        if request.user_verification == UserVerificationRequirement::Required && !configuration.has_user_verification {
            continue;
        }

        // 3. Let requireResidentKey be the effective resident key requirement for credential creation, a Boolean
        //    value, as follows:
        let require_resident_key = match request.resident_key {
            // -> is present and set to required
            //    Let requireResidentKey be true.
            ResidentKeyRequirement::Required => true,
            // -> is present and set to preferred
            //    If the authenticator is capable of client-side credential storage modality, let requireResidentKey
            //    be true. [Otherwise] let requireResidentKey be false.
            ResidentKeyRequirement::Preferred => configuration.has_resident_key,
            // -> is present and set to discouraged
            //    Let requireResidentKey be false.
            ResidentKeyRequirement::Discouraged => false,
        };

        // 4. Let userVerification be the effective user verification requirement for credential creation, a Boolean
        //    value, as follows.
        let user_verification = match request.user_verification {
            // -> is set to required
            //    Let userVerification be true.
            UserVerificationRequirement::Required => true,
            // -> is set to preferred
            //    If the authenticator is capable of user verification, let userVerification be true. [Otherwise] let
            //    userVerification be false.
            UserVerificationRequirement::Preferred => configuration.has_user_verification,
            // -> is set to discouraged
            //    Let userVerification be false.
            UserVerificationRequirement::Discouraged => false,
        };

        // Invoke the authenticatorMakeCredential operation on authenticator with clientDataHash, pkOptions.rp,
        // pkOptions.user, requireResidentKey, userVerification, credTypesAndPubKeyAlgs,
        // excludeCredentialDescriptorList, enterpriseAttestationPossible, attestationFormats, and
        // authenticatorExtensions as parameters.
        let result = authenticator::make_credential(
            configuration,
            &authenticator.credentials,
            &MakeCredentialParameters {
                rp_id: &request.rp_id,
                user_handle: &request.user_id,
                public_key_algorithms: &request.public_key_algorithms,
                exclude_credential_ids: &request.exclude_credential_ids,
                require_resident_key,
                require_user_verification: user_verification,
            },
        );

        match result {
            // -> If any authenticator indicates success,
            Ok(credential) => {
                // NB: The places of the displaced credentials are in rising order, so the last goes first.
                for index in credential.displaced_credentials.iter().rev() {
                    authenticator.credentials.remove(*index);
                }
                authenticator.credentials.push(Credential {
                    id: credential.id.clone(),
                    private_key: credential.private_key.clone(),
                    rp_id: request.rp_id.clone(),
                    user_handle: Some(request.user_id.clone()),
                    is_resident_credential: require_resident_key,
                    sign_count: Some(0),
                    backup_eligibility: credential.backup_eligibility,
                    backup_state: credential.backup_state,
                    user_name: Some(request.user_name.clone()),
                    user_display_name: Some(request.user_display_name.clone()),
                    creation_time: Some(UnixDateTime::now()),
                    last_used_time: None,
                });
                return Ok(MadeCredential {
                    authenticator: index,
                    is_resident_key: require_resident_key,
                    credential,
                });
            }
            // -> If any authenticator returns an error status equivalent to "InvalidStateError",
            //    Throw an "InvalidStateError" DOMException.
            Err(AuthenticatorError::InvalidState) => return Err(AuthenticatorError::InvalidState),
            // -> If any authenticator returns an error status not equivalent to "InvalidStateError",
            //    Remove authenticator from issuedRequests.
            Err(_) => {}
        }
    }

    // Throw a "NotAllowedError" DOMException.
    Err(AuthenticatorError::NotAllowed)
}

/// What a page asks for when it gets an assertion.
pub struct GetAssertionRequest {
    pub challenge: Vec<u8>,
    pub rp_id: String,
    pub allow_credential_ids: Vec<Vec<u8>>,
    pub user_verification: UserVerificationRequirement,
    /// Whether the mediation is conditional.
    pub is_conditional: bool,
}

impl GetAssertionRequest {
    fn parameters<'a>(
        &'a self,
        require_user_verification: bool,
        client_data_hash: &'a [u8],
    ) -> GetAssertionParameters<'a> {
        GetAssertionParameters {
            rp_id: &self.rp_id,
            allow_credential_ids: &self.allow_credential_ids,
            is_conditional: self.is_conditional,
            require_user_verification,
            client_data_hash,
        }
    }

    /// The credentials that an assertion could use for the request, with the one that the authenticator selects by
    /// itself last.
    pub fn credential_options<'a>(&self, authenticator: &'a Authenticator) -> Vec<&'a Credential> {
        let options = authenticator::credential_options(&authenticator.credentials, &self.parameters(false, &[]));
        options
            .into_iter()
            .map(|index| &authenticator.credentials[index])
            .collect()
    }
}

#[derive(Debug)]
pub struct GotAssertion {
    /// Where the authenticator is that made the assertion.
    pub authenticator: usize,
    pub assertion: Assertion,
}

/// <https://w3c.github.io/webauthn/#sctn-getAssertion>
pub fn get_assertion(
    authenticators: &mut [&mut Authenticator],
    request: &GetAssertionRequest,
    client_data_hash: &[u8],
) -> Result<GotAssertion, AuthenticatorError> {
    // FIXME: A ceremony that no authenticator completes fails right away, without waiting for lifetimeTimer to
    //        expire.
    for (index, authenticator) in authenticators.iter_mut().enumerate() {
        let configuration = &authenticator.configuration;

        // If pkOptions.userVerification is set to required and the authenticator is not capable of performing user
        // verification, continue.
        if request.user_verification == UserVerificationRequirement::Required && !configuration.has_user_verification {
            continue;
        }

        // Let userVerification be the effective user verification requirement for assertion, a Boolean value.
        let user_verification = request.user_verification == UserVerificationRequirement::Required
            || (request.user_verification == UserVerificationRequirement::Preferred
                && configuration.has_user_verification);

        // NB: An authenticator with no credential for the request is not a candidate, and gives an error like one
        //     that the user did not agree with.
        let result = authenticator::get_assertion(
            configuration,
            &authenticator.credentials,
            &request.parameters(user_verification, client_data_hash),
        );
        if let Ok(assertion) = result {
            let credential = &mut authenticator.credentials[assertion.selected_credential];
            credential.sign_count = assertion.sign_count;
            credential.last_used_time = Some(UnixDateTime::now());
            return Ok(GotAssertion {
                authenticator: index,
                assertion,
            });
        }
    }

    // Throw a "NotAllowedError" DOMException.
    Err(AuthenticatorError::NotAllowed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::authenticator::AuthenticatorConfiguration;
    use crate::security_key::Secret;

    const RP_ID: &str = "example.com";

    fn configuration() -> AuthenticatorConfiguration {
        AuthenticatorConfiguration {
            has_resident_key: true,
            has_user_verification: true,
            has_signature_counter: true,
            is_user_consenting: true,
            is_user_verified: true,
            default_backup_eligibility: false,
            default_backup_state: false,
        }
    }

    fn authenticator(
        configuration: AuthenticatorConfiguration,
        attachment: AuthenticatorAttachment,
        credentials: &[Credential],
    ) -> Authenticator {
        Authenticator {
            configuration,
            transport: if attachment == PLATFORM { "internal" } else { "usb" },
            credentials: credentials.to_vec(),
        }
    }

    fn make_credential_request() -> MakeCredentialRequest {
        MakeCredentialRequest {
            challenge: Vec::new(),
            rp_id: RP_ID.to_owned(),
            rp_name: Utf16String::default(),
            user_id: vec![1, 2, 3],
            user_name: Utf16String::from_utf8("user"),
            user_display_name: Utf16String::default(),
            public_key_algorithms: vec![authenticator::COSE_ALGORITHM_ES256],
            exclude_credential_ids: Vec::new(),
            authenticator_attachment: None,
            resident_key: ResidentKeyRequirement::Discouraged,
            user_verification: UserVerificationRequirement::Discouraged,
        }
    }

    fn get_assertion_request() -> GetAssertionRequest {
        GetAssertionRequest {
            challenge: Vec::new(),
            rp_id: RP_ID.to_owned(),
            allow_credential_ids: Vec::new(),
            user_verification: UserVerificationRequirement::Discouraged,
            is_conditional: false,
        }
    }

    fn credential(id: &[u8], private_key: &[u8]) -> Credential {
        Credential {
            id: id.to_vec(),
            private_key: Secret::new(private_key.to_vec()),
            rp_id: RP_ID.to_owned(),
            user_handle: Some(vec![1, 2, 3]),
            is_resident_credential: true,
            sign_count: Some(0),
            backup_eligibility: false,
            backup_state: false,
            user_name: None,
            user_display_name: None,
            creation_time: None,
            last_used_time: None,
        }
    }

    fn make(
        authenticators: &mut [Authenticator],
        request: &MakeCredentialRequest,
    ) -> Result<MadeCredential, AuthenticatorError> {
        make_credential(&mut authenticators.iter_mut().collect::<Vec<_>>(), request)
    }

    fn get(
        authenticators: &mut [Authenticator],
        request: &GetAssertionRequest,
    ) -> Result<GotAssertion, AuthenticatorError> {
        get_assertion(&mut authenticators.iter_mut().collect::<Vec<_>>(), request, &[0xcd; 32])
    }

    const PLATFORM: AuthenticatorAttachment = AuthenticatorAttachment::Platform;
    const CROSS_PLATFORM: AuthenticatorAttachment = AuthenticatorAttachment::CrossPlatform;

    #[test]
    fn a_user_id_of_the_wrong_size_makes_no_credential() {
        let mut authenticators = [authenticator(configuration(), PLATFORM, &[])];
        for user_id in [vec![], vec![0; 65]] {
            let request = MakeCredentialRequest {
                user_id,
                ..make_credential_request()
            };
            assert_eq!(
                make(&mut authenticators, &request).unwrap_err(),
                AuthenticatorError::NotAllowed
            );
        }
        let request = MakeCredentialRequest {
            user_id: vec![0; 64],
            ..make_credential_request()
        };
        assert!(make(&mut authenticators, &request).is_ok());
    }

    #[test]
    fn the_first_authenticator_that_fits_makes_the_credential() {
        let without_storage = AuthenticatorConfiguration {
            has_resident_key: false,
            ..configuration()
        };
        let without_user_verification = AuthenticatorConfiguration {
            has_user_verification: false,
            ..configuration()
        };
        let mut authenticators = [
            authenticator(configuration(), CROSS_PLATFORM, &[]),
            authenticator(without_storage, PLATFORM, &[]),
            authenticator(without_user_verification, PLATFORM, &[]),
            authenticator(configuration(), PLATFORM, &[]),
        ];
        let mut made_by = |request: MakeCredentialRequest| {
            let made = make(&mut authenticators, &request).unwrap();
            (made.authenticator, made.is_resident_key)
        };

        assert_eq!(made_by(make_credential_request()), (0, false));
        let platform = || MakeCredentialRequest {
            authenticator_attachment: Some(PLATFORM),
            ..make_credential_request()
        };
        assert_eq!(made_by(platform()), (1, false));
        // NB: A preferred discoverable credential is one where the authenticator can store it.
        let preferred = MakeCredentialRequest {
            resident_key: ResidentKeyRequirement::Preferred,
            ..platform()
        };
        assert_eq!(made_by(preferred), (1, false));
        let required = MakeCredentialRequest {
            resident_key: ResidentKeyRequirement::Required,
            ..platform()
        };
        assert_eq!(made_by(required), (2, true));
        let with_user_verification = MakeCredentialRequest {
            resident_key: ResidentKeyRequirement::Required,
            user_verification: UserVerificationRequirement::Required,
            ..platform()
        };
        assert_eq!(made_by(with_user_verification), (3, true));
    }

    #[test]
    fn an_excluded_credential_ends_the_ceremony_for_all_authenticators() {
        let credentials = [credential(&[5; 4], &[])];
        let mut authenticators = [
            authenticator(configuration(), PLATFORM, &credentials),
            authenticator(configuration(), PLATFORM, &[]),
        ];
        let request = MakeCredentialRequest {
            exclude_credential_ids: vec![vec![5; 4]],
            ..make_credential_request()
        };
        assert_eq!(
            make(&mut authenticators, &request).unwrap_err(),
            AuthenticatorError::InvalidState
        );
    }

    #[test]
    fn an_authenticator_that_refuses_leaves_the_ceremony_to_the_next() {
        let without_consent = AuthenticatorConfiguration {
            is_user_consenting: false,
            ..configuration()
        };
        let mut authenticators = [
            authenticator(without_consent, PLATFORM, &[]),
            authenticator(configuration(), PLATFORM, &[]),
        ];
        assert_eq!(
            make(&mut authenticators, &make_credential_request())
                .unwrap()
                .authenticator,
            1
        );
        assert_eq!(
            make(&mut authenticators[..1], &make_credential_request()).unwrap_err(),
            AuthenticatorError::NotAllowed
        );
    }

    #[test]
    fn the_authenticator_with_a_credential_for_the_request_makes_the_assertion() {
        let made = make(
            &mut [authenticator(configuration(), PLATFORM, &[])],
            &make_credential_request(),
        )
        .unwrap()
        .credential;
        let credentials = [credential(&made.id, &made.private_key)];
        let without_user_verification = AuthenticatorConfiguration {
            has_user_verification: false,
            ..configuration()
        };
        let mut authenticators = [
            authenticator(configuration(), PLATFORM, &[]),
            authenticator(without_user_verification, PLATFORM, &credentials),
            authenticator(configuration(), CROSS_PLATFORM, &credentials),
        ];
        let mut got_from = |user_verification| {
            let request = GetAssertionRequest {
                user_verification,
                ..get_assertion_request()
            };
            let got = get(&mut authenticators, &request).unwrap();
            // NB: The UV flag of the authenticator data.
            (got.authenticator, got.assertion.authenticator_data[32] & 0x04 != 0)
        };

        assert_eq!(got_from(UserVerificationRequirement::Discouraged), (1, false));
        assert_eq!(got_from(UserVerificationRequirement::Preferred), (1, false));
        assert_eq!(got_from(UserVerificationRequirement::Required), (2, true));

        assert_eq!(
            get(&mut authenticators[..1], &get_assertion_request()).unwrap_err(),
            AuthenticatorError::NotAllowed
        );
    }
}
