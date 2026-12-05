use crate::{
    admin_pin,
    identity::{certificate, Identity},
    pairing::Pair,
};
use anyhow::{anyhow, bail, ensure, Context, Result};
use rand::{rngs::OsRng, RngCore};
use rsa::pkcs1v15::{Signature, SigningKey, VerifyingKey};
use rsa::pkcs8::DecodePublicKey;
use rsa::signature::{SignatureEncoding, Signer, Verifier};
use rsa::RsaPublicKey;
use sha2::Sha256;
use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{mpsc, Mutex},
    time::{Duration, Instant},
};
use uuid::Uuid;
use x509_parser::parse_x509_certificate;
use zeroize::Zeroizing;

pub type Query = HashMap<String, String>;
const DEADLINE: Duration = Duration::from_secs(120);

struct Attempt {
    nonce: Uuid,
    client_id: String,
    address: IpAddr,
    expires: Instant,
    pem: String,
    name: Option<String>,
    crypto: Pair,
    pin: Option<mpsc::SyncSender<Zeroizing<String>>>,
}

#[derive(Default)]
pub struct Enrollment(Mutex<Option<Attempt>>);

impl Enrollment {
    #[cfg(target_os = "macos")]
    pub(crate) fn cancel_pending(&self) {
        self.0.lock().unwrap().take();
    }

    pub fn cancel(&self, addr: IpAddr, client_id: Option<&str>) {
        let mut slot = self.0.lock().unwrap();
        if slot.as_ref().is_some_and(|a| {
            a.address == addr && client_id.is_none_or(|id| a.client_id == id)
        }) {
            *slot = None;
        }
    }

    pub fn approve(&self, nonce: &str, pin: &str) -> Result<()> {
        let mut slot = self.0.lock().unwrap();
        let attempt = slot.as_mut().context("no pending request")?;
        ensure!(
            attempt.nonce == Uuid::parse_str(nonce)?,
            "unexpected request"
        );
        Self::send_pin(attempt, pin)
    }

    pub fn approve_local(&self, request: &admin_pin::Request) -> Result<()> {
        let mut slot = self.0.lock().unwrap();
        let attempt = slot.as_mut().context("no pending request")?;
        Self::send_pin(attempt, request.pin())?;
        attempt.name = Some(request.name.clone());
        attempt.expires = attempt
            .expires
            .min(Instant::now() + Duration::from_secs(15));
        Ok(())
    }

    fn send_pin(attempt: &mut Attempt, pin: &str) -> Result<()> {
        ensure!(admin_pin::valid_pin(pin), "expected four digits");
        ensure!(Instant::now() < attempt.expires, "request expired");
        attempt
            .pin
            .take()
            .context("PIN already submitted")?
            .send(Zeroizing::new(pin.to_owned()))
            .map_err(|_| anyhow!("client left"))
    }

    pub fn handle(
        &self,
        host: &Identity,
        addr: IpAddr,
        q: &Query,
    ) -> Result<(&'static str, String)> {
        let client_id = q
            .get("uniqueid")
            .filter(|s| !s.is_empty() && s.len() <= 128)
            .context("missing client ID")?;
        if q.get("phrase").map(String::as_str) == Some("getservercert") {
            return self.start(host, addr, client_id, q);
        }
        let mut slot = self.0.lock().unwrap();
        let active = slot.as_ref().context("missing request")?;
        ensure!(
            active.client_id == *client_id && active.address == addr,
            "unexpected peer"
        );
        ensure!(
            Instant::now() < active.expires && active.pin.is_none(),
            "request unavailable"
        );
        let mut a = slot.take().unwrap();
        let result = if let Some(value) = q.get("clientchallenge") {
            let mut random = Zeroizing::new([0u8; 32]);
            OsRng.fill_bytes(random.as_mut());
            let answer = a
                .crypto
                .respond(&fixed(value)?, &host.signature, &random)
                .context("unexpected challenge")?;
            ("challengeresponse", hex::encode(answer))
        } else if let Some(value) = q.get("serverchallengeresp") {
            let secret = Zeroizing::new(
                a.crypto
                    .receive_proof(&fixed(value)?)
                    .context("unexpected proof")?,
            );
            let signature =
                SigningKey::<Sha256>::new(host.signing_key.clone()).sign(secret.as_ref());
            let mut answer = Zeroizing::new(secret.to_vec());
            answer.extend_from_slice(&signature.to_vec());
            ("pairingsecret", hex::encode(answer.as_slice()))
        } else if let Some(value) = q.get("clientpairingsecret") {
            let signed = Zeroizing::new(hex::decode(value)?);
            ensure!(signed.len() > 16, "invalid proof length");
            let (secret, sig) = signed.split_at(16);
            let der = certificate(a.pem.as_bytes())?;
            let (_, cert) =
                parse_x509_certificate(&der).map_err(|_| anyhow!("invalid certificate"))?;
            let key = RsaPublicKey::from_public_key_der(cert.public_key().raw)?;
            let valid = VerifyingKey::<Sha256>::new(key)
                .verify(secret, &Signature::try_from(sig)?)
                .is_ok();
            ensure!(
                a.crypto
                    .finish(&cert.signature_value.data, secret.try_into()?, valid),
                "pairing rejected"
            );
            match &a.name {
                Some(name) => host.authorize_named(&a.pem, name)?,
                None => host.authorize(&a.pem)?,
            }
            return Ok(("", String::new()));
        } else {
            bail!("unknown pairing phase");
        };
        *slot = Some(a);
        Ok(result)
    }

    fn start(
        &self,
        host: &Identity,
        addr: IpAddr,
        client_id: &str,
        q: &Query,
    ) -> Result<(&'static str, String)> {
        let salt = fixed(q.get("salt").context("missing salt")?)?;
        let pem = String::from_utf8(hex::decode(
            q.get("clientcert").context("missing certificate")?,
        )?)?;
        let der = certificate(pem.as_bytes())?;
        let (_, cert) = parse_x509_certificate(&der).map_err(|_| anyhow!("invalid certificate"))?;
        RsaPublicKey::from_public_key_der(cert.public_key().raw)?;
        let nonce = Uuid::new_v4();
        let (send, recv) = mpsc::sync_channel(1);
        {
            let mut slot = self.0.lock().unwrap();
            ensure!(
                slot.as_ref().is_none_or(|a| {
                    a.expires <= Instant::now()
                        || (a.client_id == client_id && a.address == addr)
                }),
                "pairing in progress"
            );
            *slot = Some(Attempt {
                nonce,
                client_id: client_id.into(),
                address: addr,
                expires: Instant::now() + DEADLINE,
                pem,
                name: None,
                crypto: Pair::default(),
                pin: Some(send),
            });
        }
        println!("Pairing request {nonce}. Enter {nonce} followed by the PIN shown on the client.");
        let pin = recv.recv_timeout(DEADLINE).context("PIN timed out")?;
        let mut slot = self.0.lock().unwrap();
        let a = slot.as_mut().context("request expired")?;
        ensure!(
            a.nonce == nonce && a.expires > Instant::now() && a.crypto.begin(&salt, pin.as_bytes()),
            "request expired"
        );
        Ok(("plaincert", hex::encode(&host.public_pem)))
    }
}

fn fixed<const N: usize>(hex_value: &str) -> Result<[u8; N]> {
    let mut out = [0; N];
    hex::decode_to_slice(hex_value, &mut out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_pin_consumes_only_a_live_held_request() {
        let request = admin_pin::Request::parse(br#"{"pin":"0042","name":"QA"}"#).unwrap();
        let enrollment = Enrollment::default();
        assert!(enrollment.approve_local(&request).is_err());
        let (send, recv) = mpsc::sync_channel(1);
        let nonce = Uuid::new_v4();
        let now = Instant::now();
        *enrollment.0.lock().unwrap() = Some(Attempt {
            nonce,
            client_id: "qa".into(),
            address: IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            expires: now,
            pem: String::new(),
            name: None,
            crypto: Pair::default(),
            pin: Some(send),
        });
        assert!(enrollment.approve_local(&request).is_err());
        assert!(matches!(recv.try_recv(), Err(mpsc::TryRecvError::Empty)));
        enrollment.0.lock().unwrap().as_mut().unwrap().expires = now + DEADLINE;
        assert!(enrollment
            .approve(&Uuid::new_v4().to_string(), "0042")
            .is_err());
        enrollment.approve_local(&request).unwrap();
        assert!(enrollment.approve(&nonce.to_string(), "0042").is_err());
        assert!(enrollment.approve_local(&request).is_err());
        assert_eq!(recv.try_recv().unwrap().as_str(), "0042");
        let slot = enrollment.0.lock().unwrap();
        let attempt = slot.as_ref().unwrap();
        assert_eq!(attempt.name.as_deref(), Some("QA"));
        assert!(attempt.expires < now + DEADLINE);
        drop(slot);

        // Only the owning peer/client_id can cancel an active pairing attempt.
        enrollment.cancel(IpAddr::V4(std::net::Ipv4Addr::new(10, 0, 0, 1)), Some("qa"));
        assert!(enrollment.0.lock().unwrap().is_some());
        enrollment.cancel(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), Some("other"));
        assert!(enrollment.0.lock().unwrap().is_some());
        enrollment.cancel(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), Some("qa"));
        assert!(enrollment.0.lock().unwrap().is_none());
    }
}
