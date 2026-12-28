/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Keys of the hybrid KEMs, which combine ML-KEM with a Diffie-Hellman exchange.

use crate::ec::{self, ec_compute_coordinate, ec_export_uncompressed, ec_parse_raw_public_key};
use crate::key::{HandleTag, Key, KeyDecodeError, KeyHandle, KeyPair, SecretBytes, StoredKey};
use crate::ml::{
    mlkem_decapsulate, mlkem_encapsulate, mlkem_private_key_from_seed, mlkem_public_bytes, mlkem_read_public_key,
};
use crate::openssl;
use crate::{
    CryptoError, EcCurve, HybridKemKind, MlKemSize, OkpCurve, okp_compute_coordinate, okp_key_from_raw,
    okp_raw_public_key,
};

pub const HYBRID_KEM_SEED_SIZE: usize = 32;

pub const ML_KEM_SEED_SIZE: usize = 64;

/// The bytes are only known to have the length of a public key of `kind`: the ML-KEM key and the group element in them
/// are checked when the key is used.
pub(crate) struct HybridKemPublicKey {
    kind: HybridKemKind,
    bytes: Vec<u8>,
}

/// A private key is its seed, which its ML-KEM and group keys are derived from when the key is used.
pub(crate) struct HybridKemPrivateKey {
    kind: HybridKemKind,
    seed: SecretBytes,
    public_key: Vec<u8>,
}

/// The group that a hybrid KEM does its Diffie-Hellman exchange in.
#[derive(Clone, Copy)]
enum Group {
    Ec(EcCurve),
    Curve25519,
}

// https://www.ietf.org/archive/id/draft-irtf-cfrg-concrete-hybrid-kems-04.html#section-4
impl HybridKemKind {
    fn ml_kem_size(self) -> MlKemSize {
        match self {
            Self::MlKem768P256 | Self::MlKem768X25519 => MlKemSize::MlKem768,
            Self::MlKem1024P384 => MlKemSize::MlKem1024,
        }
    }

    fn group(self) -> Group {
        match self {
            Self::MlKem768P256 => Group::Ec(EcCurve::P256),
            Self::MlKem768X25519 => Group::Curve25519,
            Self::MlKem1024P384 => Group::Ec(EcCurve::P384),
        }
    }

    fn label(self) -> &'static [u8] {
        match self {
            Self::MlKem768P256 => b"MLKEM768-P256",
            Self::MlKem768X25519 => br"\.//^\",
            Self::MlKem1024P384 => b"MLKEM1024-P384",
        }
    }

    fn public_key_size(self) -> usize {
        self.ml_kem_size().public_key_size() + self.group().element_size()
    }
}

// https://www.ietf.org/archive/id/draft-irtf-cfrg-concrete-hybrid-kems-04.html#section-3.1
impl Group {
    fn seed_size(self) -> usize {
        match self {
            Self::Ec(EcCurve::P256) => 128,
            Self::Ec(curve) => curve.scalar_size(),
            Self::Curve25519 => 32,
        }
    }

    fn element_size(self) -> usize {
        match self {
            Self::Ec(curve) => 1 + 2 * curve.scalar_size(),
            Self::Curve25519 => 32,
        }
    }

    fn random_scalar(self, seed: &[u8]) -> Result<KeyHandle, CryptoError> {
        match self {
            // RandomScalar(seed) -> k: Implemented using rejection sampling from a seed, as described below.
            Self::Ec(curve) => ec::random_scalar(curve, seed),
            // RandomScalar(seed) -> k: Implemented by the identity function, i.e., by returning the seed.
            Self::Curve25519 => okp_key_from_raw(OkpCurve::X25519, true, seed),
        }
    }

    fn element_from_bytes(self, bytes: &[u8]) -> Result<KeyHandle, CryptoError> {
        match self {
            Self::Ec(_) => ec_parse_raw_public_key(bytes).ok_or(CryptoError::Invalid("Invalid group element")),
            Self::Curve25519 => okp_key_from_raw(OkpCurve::X25519, false, bytes),
        }
    }

    fn public_element(self, private_key: &KeyHandle) -> Result<Vec<u8>, CryptoError> {
        match self {
            Self::Ec(_) => ec_export_uncompressed(private_key),
            Self::Curve25519 => okp_raw_public_key(private_key),
        }
    }

    fn shared_secret(self, private_key: &KeyHandle, public_key: &KeyHandle) -> Result<SecretBytes, CryptoError> {
        match self {
            // ElementToSharedSecret(p) -> ss: The shared secret is the X coordinate of the elliptic curve point p,
            // encoded as an Nss-byte string using the Field-Element-to-Octet-String function in [SEC1].
            Self::Ec(_) => ec_compute_coordinate(private_key, public_key),
            // ElementToSharedSecret(p) -> ss: Implemented by the identity function, i.e., by outputting P.
            Self::Curve25519 => okp_compute_coordinate(private_key, public_key),
        }
    }
}

// https://www.ietf.org/archive/id/draft-irtf-cfrg-hybrid-kems-12.html#section-5.1.1
fn expand_decaps_key_g(
    kind: HybridKemKind,
    seed: &[u8],
) -> Result<(Vec<u8>, Vec<u8>, KeyHandle, KeyHandle), CryptoError> {
    let group = kind.group();

    // seed_full = PRG(seed)
    let mut seed_full = SecretBytes::new(vec![0; ML_KEM_SEED_SIZE + group.seed_size()]);
    openssl::extendable_output(c"SHAKE256", &[seed], &mut seed_full)?;

    // (seed_PQ, seed_T) = split(KEM_PQ.Nseed, Group_T.Nseed, seed_full)
    let (seed_pq, seed_t) = seed_full.split_at(ML_KEM_SEED_SIZE);

    // (dk_PQ, ek_PQ) = KEM_PQ.DeriveKeyPair(seed_PQ)
    let dk_pq = mlkem_private_key_from_seed(kind.ml_kem_size(), seed_pq)?;
    let ek_pq = mlkem_public_bytes(&dk_pq);

    // dk_T = Group_T.RandomScalar(seed_T)
    let dk_t = group.random_scalar(seed_t)?;

    // ek_T = Group_T.Exp(Group_T.g, dk_T)
    let ek_t = group.public_element(&dk_t)?;

    // return (ek_PQ, ek_T, dk_PQ, dk_T)
    Ok((ek_pq, ek_t, dk_pq, dk_t))
}

// https://www.ietf.org/archive/id/draft-irtf-cfrg-hybrid-kems-12.html#section-5.1.1
fn prepare_encaps_g(
    kind: HybridKemKind,
    ek_pq: &[u8],
    ek_t: &[u8],
) -> Result<(SecretBytes, SecretBytes, Vec<u8>, Vec<u8>), CryptoError> {
    let group = kind.group();

    // (ss_PQ, ct_PQ) = KEM_PQ.Encaps(ek_PQ)
    let (ss_pq, ct_pq) = mlkem_encapsulate(kind.ml_kem_size(), &mlkem_read_public_key(ek_pq))?;
    let ss_pq = SecretBytes::new(ss_pq);

    // sk_E = Group_T.RandomScalar(random(Group_T.Nseed))
    let mut seed = SecretBytes::new(vec![0; group.seed_size()]);
    openssl::fill_with_random(&mut seed)?;
    let sk_e = group.random_scalar(&seed)?;

    // ct_T = Group_T.Exp(Group_T.g, sk_E)
    let ct_t = group.public_element(&sk_e)?;

    // ss_T = Group_T.ElementToSharedSecret(Group_T.Exp(ek_T, sk_E))
    let ss_t = group.shared_secret(&sk_e, &group.element_from_bytes(ek_t)?)?;

    // return (ss_PQ, ss_T, ct_PQ, ct_T)
    Ok((ss_pq, ss_t, ct_pq, ct_t))
}

// https://www.ietf.org/archive/id/draft-irtf-cfrg-hybrid-kems-12.html#section-5.1.1
fn prepare_decaps_g(
    kind: HybridKemKind,
    ct_pq: &[u8],
    ct_t: &[u8],
    dk_pq: &KeyHandle,
    dk_t: &KeyHandle,
) -> Result<(SecretBytes, SecretBytes), CryptoError> {
    let group = kind.group();

    // ss_PQ = KEM_PQ.Decaps(dk_PQ, ct_PQ)
    let ss_pq = SecretBytes::new(mlkem_decapsulate(kind.ml_kem_size(), dk_pq, ct_pq)?);

    // ss_T = Group_T.ElementToSharedSecret(Group_T.Exp(ct_T, dk_T))
    let ss_t = group.shared_secret(dk_t, &group.element_from_bytes(ct_t)?)?;

    // return (ss_PQ, ss_T)
    Ok((ss_pq, ss_t))
}

// https://www.ietf.org/archive/id/draft-irtf-cfrg-hybrid-kems-12.html#section-5.1.3
fn c2pri_combiner(ss_pq: &[u8], ss_t: &[u8], ct_t: &[u8], ek_t: &[u8], label: &[u8]) -> Result<Vec<u8>, CryptoError> {
    // return KDF(concat(ss_PQ, ss_T, ct_T, ek_T, label))
    let input = SecretBytes::new([ss_pq, ss_t, ct_t, ek_t, label].concat());
    openssl::digest(c"SHA3-256", &input)
}

impl HybridKemPublicKey {
    fn from_bytes(kind: HybridKemKind, bytes: &[u8]) -> Option<Self> {
        (bytes.len() == kind.public_key_size()).then(|| Self {
            kind,
            bytes: bytes.to_vec(),
        })
    }

    pub(crate) fn stored(&self) -> StoredKey {
        StoredKey::new(HandleTag::HybridKemPublic, vec![SecretBytes::new(self.bytes.clone())])
    }
}

impl HybridKemPrivateKey {
    // https://www.ietf.org/archive/id/draft-irtf-cfrg-hybrid-kems-12.html#section-5.5
    fn derive_key_pair(kind: HybridKemKind, seed: &[u8]) -> Result<Self, CryptoError> {
        if seed.len() != HYBRID_KEM_SEED_SIZE {
            return Err(CryptoError::Invalid("Invalid hybrid KEM seed length"));
        }

        // (ek_PQ, ek_T, dk_PQ, dk_T) = expandDecapsKeyG(seed)
        let (ek_pq, ek_t, _, _) = expand_decaps_key_g(kind, seed)?;

        // return (seed, concat(ek_PQ, ek_T))
        Ok(Self {
            kind,
            seed: SecretBytes::new(seed.to_vec()),
            public_key: [ek_pq, ek_t].concat(),
        })
    }

    fn public(&self) -> HybridKemPublicKey {
        HybridKemPublicKey {
            kind: self.kind,
            bytes: self.public_key.clone(),
        }
    }

    /// The stored form of the key: its seed and public key.
    pub(crate) fn stored(&self) -> StoredKey {
        StoredKey::new(
            HandleTag::HybridKemPrivate,
            vec![
                SecretBytes::new(self.seed.to_vec()),
                SecretBytes::new(self.public_key.clone()),
            ],
        )
    }
}

// https://www.ietf.org/archive/id/draft-irtf-cfrg-hybrid-kems-12.html#section-5.2
pub fn hybrid_kem_generate_key_pair(kind: HybridKemKind) -> Result<KeyPair, CryptoError> {
    // seed = random(Nseed)
    let mut seed = SecretBytes::new(vec![0; HYBRID_KEM_SEED_SIZE]);
    openssl::fill_with_random(&mut seed)?;

    // return DeriveKeyPair(seed)
    let private_key = HybridKemPrivateKey::derive_key_pair(kind, &seed)?;
    Ok(KeyPair {
        public_key: KeyHandle(Key::HybridKemPublic(private_key.public())),
        private_key: KeyHandle(Key::HybridKemPrivate(private_key)),
    })
}

pub fn hybrid_kem_private_key_from_seed(kind: HybridKemKind, seed: &[u8]) -> Result<KeyHandle, CryptoError> {
    Ok(KeyHandle(Key::HybridKemPrivate(HybridKemPrivateKey::derive_key_pair(
        kind, seed,
    )?)))
}

/// The public key of `kind` that `bytes` holds, or None if they do not have the length of one.
pub fn hybrid_kem_read_public_key(kind: HybridKemKind, bytes: &[u8]) -> Option<KeyHandle> {
    HybridKemPublicKey::from_bytes(kind, bytes).map(|public_key| KeyHandle(Key::HybridKemPublic(public_key)))
}

/// The raw public key of a hybrid KEM public key, or of the public key of a hybrid KEM private key.
pub fn hybrid_kem_public_bytes(key: &KeyHandle) -> &[u8] {
    match &key.0 {
        Key::HybridKemPublic(public_key) => &public_key.bytes,
        Key::HybridKemPrivate(private_key) => &private_key.public_key,
        _ => panic!("The key is not a hybrid KEM key"),
    }
}

pub fn hybrid_kem_seed_bytes(key: &KeyHandle) -> &[u8] {
    match &key.0 {
        Key::HybridKemPrivate(private_key) => &private_key.seed,
        _ => panic!("The key is not a hybrid KEM private key"),
    }
}

// https://www.ietf.org/archive/id/draft-irtf-cfrg-hybrid-kems-12.html#section-5.5
pub fn hybrid_kem_encapsulate(key: &KeyHandle) -> Result<(Vec<u8>, Vec<u8>), CryptoError> {
    let Key::HybridKemPublic(HybridKemPublicKey { kind, bytes: ek }) = &key.0 else {
        return Err(CryptoError::Invalid("The key is not a hybrid KEM public key"));
    };

    // (ek_PQ, ek_T) = split(KEM_PQ.Nek, Group_T.Nelem, ek)
    let (ek_pq, ek_t) = ek.split_at(kind.ml_kem_size().public_key_size());

    // (ss_PQ, ss_T, ct_PQ, ct_T) = prepareEncapsG(ek_PQ, ek_T)
    let (ss_pq, ss_t, ct_pq, ct_t) = prepare_encaps_g(*kind, ek_pq, ek_t)?;

    // ss_H = C2PRICombiner(ss_PQ, ss_T, ct_T, ek_T, Label)
    let ss_h = c2pri_combiner(&ss_pq, &ss_t, &ct_t, ek_t, kind.label())?;

    // ct_H = concat(ct_PQ, ct_T)
    let ct_h = [ct_pq, ct_t].concat();

    // return (ss_H, ct_H)
    Ok((ss_h, ct_h))
}

// https://www.ietf.org/archive/id/draft-irtf-cfrg-hybrid-kems-12.html#section-5.5
pub fn hybrid_kem_decapsulate(key: &KeyHandle, ct: &[u8]) -> Result<Vec<u8>, CryptoError> {
    let Key::HybridKemPrivate(HybridKemPrivateKey { kind, seed: dk, .. }) = &key.0 else {
        return Err(CryptoError::Invalid("The key is not a hybrid KEM private key"));
    };
    let ct_pq_size = kind.ml_kem_size().ciphertext_size();
    if ct.len() != ct_pq_size + kind.group().element_size() {
        return Err(CryptoError::Invalid("Invalid ciphertext length"));
    }

    // (ct_PQ, ct_T) = split(KEM_PQ.Nct, Group_T.Nelem, ct)
    let (ct_pq, ct_t) = ct.split_at(ct_pq_size);

    // (ek_PQ, ek_T, dk_PQ, dk_T) = expandDecapsKeyG(dk)
    let (_, ek_t, dk_pq, dk_t) = expand_decaps_key_g(*kind, dk)?;

    // (ss_PQ, ss_T) = prepareDecapsG(ct_PQ, ct_T, dk_PQ, dk_T)
    let (ss_pq, ss_t) = prepare_decaps_g(*kind, ct_pq, ct_t, &dk_pq, &dk_t)?;

    // ss_H = C2PRICombiner(ss_PQ, ss_T, ct_T, ek_T, Label)
    // return ss_H
    c2pri_combiner(&ss_pq, &ss_t, ct_t, &ek_t, kind.label())
}

pub(crate) fn public_key_for_private_key(key: &KeyHandle) -> Option<KeyHandle> {
    let Key::HybridKemPrivate(private_key) = &key.0 else {
        return None;
    };
    Some(KeyHandle(Key::HybridKemPublic(private_key.public())))
}

/// The key of `kind` that a stored handle of a hybrid KEM tag holds. A private key's seed must give back its public key.
pub(crate) fn decode_stored(
    tag: HandleTag,
    buffers: &[&[u8]],
    kind: Option<HybridKemKind>,
) -> Result<KeyHandle, KeyDecodeError> {
    let invalid = || KeyDecodeError::InvalidComponents;
    let kind = kind.ok_or_else(invalid)?;
    let bytes = buffers.last().ok_or_else(invalid)?;
    let public_key = HybridKemPublicKey::from_bytes(kind, bytes).ok_or_else(invalid)?;
    if tag == HandleTag::HybridKemPublic {
        return Ok(KeyHandle(Key::HybridKemPublic(public_key)));
    }
    let private_key = HybridKemPrivateKey::derive_key_pair(kind, buffers[0]).map_err(|_| invalid())?;
    if private_key.public_key != public_key.bytes {
        return Err(invalid());
    }
    Ok(KeyHandle(Key::HybridKemPrivate(private_key)))
}
