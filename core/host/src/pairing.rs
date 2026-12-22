use aes::cipher::{BlockCipherDecrypt, BlockCipherEncrypt, KeyInit};
use anyhow::{Result, anyhow, ensure};
use ring::{rand::SystemRandom, signature};
use rsa::{PrivateKey, pkcs8::EncodePrivateKey};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer, pem::PemObject};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::Duration;
use subtle::ConstantTimeEq;
use x509_parser::prelude::{FromDer, X509Certificate};
use zeroize::Zeroizing;

use crate::{Host, HostError, http};

/// How the host lists this device until its owner names it: the client and the system it
/// runs on. Pairing starts over plain HTTP, so the computer's own name stays out.
const DEVICE_NAME: &str = if cfg!(windows) {
    "Rustylight · Windows"
} else if cfg!(target_os = "macos") {
    "Rustylight · Mac"
} else if cfg!(target_os = "android") {
    "Rustylight · Android"
} else if cfg!(target_arch = "arm") {
    "Rustylight · webOS"
} else {
    "Rustylight · Linux"
};

#[derive(Clone, Serialize, Deserialize)]
pub struct Identity {
    pem: String,
    pub(crate) key: Zeroizing<Vec<u8>>,
    pub(crate) id: String,
}

impl Identity {
    /// Generate off the UI thread. Serialize only into an OS-protected store.
    pub fn generate() -> Result<Self> {
        let private = PrivateKey::new(&mut getrandom::SysRng, 2048)?.to_pkcs8_der()?;
        let der = PrivatePkcs8KeyDer::from(private.as_bytes());
        let pair = rcgen::KeyPair::from_pkcs8_der_and_sign_algo(&der, &rcgen::PKCS_RSA_SHA256)?;
        let mut params = rcgen::CertificateParams::new(vec!["rustylight.local".into()])?;
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "Rustylight");
        let pem = params.self_signed(&pair)?.pem();
        Ok(Self {
            pem,
            key: Zeroizing::new(private.as_bytes().to_vec()),
            id: hex::encode(random::<8>()?),
        })
    }

    pub(crate) fn der(&self) -> Result<CertificateDer<'static>> {
        Ok(CertificateDer::from_pem_slice(self.pem.as_bytes())?)
    }
}

pub(crate) fn random<const N: usize>() -> Result<[u8; N]> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| anyhow!("System random source unavailable"))?;
    Ok(bytes)
}

pub(crate) fn certificate(der: &[u8]) -> Result<X509Certificate<'_>> {
    let (remainder, cert) =
        X509Certificate::from_der(der).map_err(|_| anyhow!("Invalid certificate"))?;
    ensure!(remainder.is_empty(), "Unexpected data after certificate");
    Ok(cert)
}

impl Host {
    /// The caller must display this PIN before calling; the first network request
    /// waits for the user to confirm it in the Rustyshine host panel.
    pub fn pair(&self, pin: &str) -> Result<Vec<u8>> {
        self.pair_while(pin, &|| true)
    }

    /// [`Self::pair`] that gives up as soon as `live` turns false, for example when the user
    /// leaves the PIN page while the host still waits for the PIN.
    pub fn pair_while(&self, pin: &str, live: &dyn Fn() -> bool) -> Result<Vec<u8>> {
        ensure!(
            pin.len() == 4 && pin.bytes().all(|c| c.is_ascii_digit()),
            "PIN must have four digits"
        );
        let salt = random::<16>()?;
        let digest = Sha256::new()
            .chain_update(salt)
            .chain_update(pin.as_bytes())
            .finalize();
        let cipher = aes::Aes128::new_from_slice(&digest[..16]).expect("16-byte AES key");
        let first = self.call_while(
            None,
            "/pair",
            &[
                ("phrase", "getservercert".into()),
                ("salt", hex::encode(salt)),
                ("clientcert", hex::encode(&self.identity.pem)),
                ("devicename", DEVICE_NAME.into()),
            ],
            Duration::from_secs(125),
            live,
        )?;
        ensure!(first.field("paired")? == "1", "Host rejected pairing");
        let pem = hex::decode(first.field("plaincert")?)?;
        let server_der = CertificateDer::from_pem_slice(&pem)?;
        if self
            .pinned_certificate
            .as_deref()
            .is_some_and(|old| old != server_der.as_ref())
        {
            return Err(HostError::CertificateChanged.into());
        }
        let server_cert = certificate(&server_der)?;
        let step = |name, bytes: &[u8]| {
            self.call_while(
                None,
                "/pair",
                &[(name, hex::encode(bytes)), ("salt", hex::encode(salt))],
                crate::REQUEST_TIMEOUT,
                live,
            )
        };

        let challenge = random::<16>()?;
        let mut encrypted = challenge;
        cipher.encrypt_block((&mut encrypted).into());
        let response = step("clientchallenge", &encrypted)?;
        let mut answer: [u8; 48] = hex::decode(response.field("challengeresponse")?)?
            .try_into()
            .map_err(|_| anyhow!("Invalid pairing challenge length"))?;
        for block in answer.as_chunks_mut::<16>().0 {
            cipher.decrypt_block(block.into());
        }

        let secret = Zeroizing::new(random::<16>()?);
        let client_der = self.identity.der()?;
        let client_cert = certificate(&client_der)?;
        let mut proof: [u8; 32] = Sha256::new()
            .chain_update(&answer[32..])
            .chain_update(&client_cert.signature_value.data)
            .chain_update(secret.as_slice())
            .finalize()
            .into();
        for block in proof.as_chunks_mut::<16>().0 {
            cipher.encrypt_block(block.into());
        }
        let reply = step("serverchallengeresp", &proof)?;
        let signed = hex::decode(reply.field("pairingsecret")?)?;
        ensure!(signed.len() > 16, "Invalid signed pairing secret");
        let expected = Sha256::new()
            .chain_update(challenge)
            .chain_update(&server_cert.signature_value.data)
            .chain_update(&signed[..16])
            .finalize();
        if !bool::from(expected[..].ct_eq(&answer[..32])) {
            return Err(HostError::PairingProof.into());
        }
        signature::UnparsedPublicKey::new(
            &signature::RSA_PKCS1_2048_8192_SHA256,
            &server_cert.public_key().subject_public_key.data,
        )
        .verify(&signed[..16], &signed[16..])
        .map_err(|_| HostError::PairingProof)?;
        let signer = signature::RsaKeyPair::from_pkcs8(&self.identity.key)
            .map_err(|_| anyhow!("Invalid client identity key"))?;
        let mut signed = Zeroizing::new(vec![0; 16 + signer.public().modulus_len()]);
        signed[..16].copy_from_slice(secret.as_slice());
        signer
            .sign(
                &signature::RSA_PKCS1_SHA256,
                &SystemRandom::new(),
                secret.as_slice(),
                &mut signed[16..],
            )
            .map_err(|_| anyhow!("Could not sign pairing proof"))?;
        let reply = step("clientpairingsecret", &signed)?;
        ensure!(
            reply.field("paired")? == "1",
            "Host did not accept the client proof"
        );
        let pinned = server_der.to_vec();
        let tls = http::tls(&self.identity, pinned.clone())?;
        let verified = self.call(
            Some(&tls),
            "/pair",
            &[("phrase", "pairchallenge".into())],
            crate::REQUEST_TIMEOUT,
        )?;
        ensure!(
            verified.field("paired")? == "1",
            "Host did not confirm pairing"
        );
        Ok(pinned)
    }
}
