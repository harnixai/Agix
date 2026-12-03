//! RFC 7523 client assertions for `private_key_jwt`: the signing key read
//! from its PEM and the JWT a `client_credentials` token request carries.
//! Signed with ring, the crypto the TLS stack already links, so this path
//! brings no second crypto library into the binary.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use ring::rand::SystemRandom;
use ring::signature::{self, EcdsaKeyPair, RsaEncoding, RsaKeyPair};
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::PrivateKeyDer;

/// How long an assertion is valid for.
const LIFETIME_SECS: u64 = 300;

enum Signer {
    Rsa(RsaKeyPair, &'static dyn RsaEncoding),
    Ec(EcdsaKeyPair),
}

pub(crate) struct AssertionKey {
    alg: &'static str,
    signer: Signer,
    rng: SystemRandom,
}

impl AssertionKey {
    /// `pem` is an RSA key (PKCS#8 or PKCS#1) for `RS*`, a PKCS#8 EC key on
    /// the matching curve for `ES*`.
    pub(crate) fn from_pem(pem: &[u8], alg: &str) -> Result<Self, String> {
        let unreadable = |e: &dyn std::fmt::Display| {
            format!("oauth.private_key_jwt: the key is not a usable {alg} signing key: {e}")
        };
        let der = PrivateKeyDer::from_pem_slice(pem).map_err(|e| unreadable(&e))?;
        let rng = SystemRandom::new();
        let rsa = |encoding: &'static dyn RsaEncoding| {
            match &der {
                PrivateKeyDer::Pkcs8(k) => RsaKeyPair::from_pkcs8(k.secret_pkcs8_der()),
                PrivateKeyDer::Pkcs1(k) => RsaKeyPair::from_der(k.secret_pkcs1_der()),
                _ => return Err(unreadable(&"an RSA private key is needed")),
            }
            .map(|pair| Signer::Rsa(pair, encoding))
            .map_err(|e| unreadable(&e))
        };
        let ec = |curve: &'static signature::EcdsaSigningAlgorithm| match &der {
            PrivateKeyDer::Pkcs8(k) => EcdsaKeyPair::from_pkcs8(curve, k.secret_pkcs8_der(), &rng)
                .map(Signer::Ec)
                .map_err(|e| unreadable(&e)),
            _ => Err(unreadable(&"an EC private key in PKCS#8 form is needed")),
        };
        let (alg, signer) = match alg {
            "RS256" => ("RS256", rsa(&signature::RSA_PKCS1_SHA256)?),
            "RS384" => ("RS384", rsa(&signature::RSA_PKCS1_SHA384)?),
            "RS512" => ("RS512", rsa(&signature::RSA_PKCS1_SHA512)?),
            "ES256" => ("ES256", ec(&signature::ECDSA_P256_SHA256_FIXED_SIGNING)?),
            "ES384" => ("ES384", ec(&signature::ECDSA_P384_SHA384_FIXED_SIGNING)?),
            other => return Err(format!("unsupported signing algorithm `{other}`")),
        };
        Ok(Self { alg, signer, rng })
    }

    /// The assertion `client_id` presents to the authorization server
    /// `audience` at `now` (seconds since the epoch).
    pub(crate) fn sign(&self, client_id: &str, audience: &str, now: u64) -> Result<String, String> {
        let header = serde_json::json!({"alg": self.alg, "typ": "client-authentication+jwt"});
        let claims = serde_json::json!({
            "iss": client_id,
            "sub": client_id,
            "aud": audience,
            "iat": now,
            "exp": now + LIFETIME_SECS,
            "jti": uuid::Uuid::new_v4().to_string(),
        });
        let signing_input = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(header.to_string()),
            URL_SAFE_NO_PAD.encode(claims.to_string())
        );
        let failed = |_| "could not sign the client assertion".to_string();
        let signature = match &self.signer {
            Signer::Rsa(pair, encoding) => {
                let mut out = vec![0; pair.public().modulus_len()];
                pair.sign(*encoding, &self.rng, signing_input.as_bytes(), &mut out)
                    .map_err(failed)?;
                out
            }
            Signer::Ec(pair) => pair
                .sign(&self.rng, signing_input.as_bytes())
                .map_err(failed)?
                .as_ref()
                .to_vec(),
        };
        Ok(format!(
            "{signing_input}.{}",
            URL_SAFE_NO_PAD.encode(signature)
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{KeyPair, UnparsedPublicKey};

    const RSA_PKCS8: &str = include_str!("test_keys/rsa_pkcs8.pem");
    const RSA_PKCS1: &str = include_str!("test_keys/rsa_pkcs1.pem");
    const P384_PKCS8: &str = include_str!("test_keys/p384_pkcs8.pem");
    const P384_SEC1: &str = include_str!("test_keys/p384_sec1.pem");

    fn part(jwt: &str, i: usize) -> serde_json::Value {
        let bytes = URL_SAFE_NO_PAD
            .decode(jwt.split('.').nth(i).unwrap())
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    fn verify(key: &AssertionKey, jwt: &str, alg: &'static dyn signature::VerificationAlgorithm) {
        let (input, sig) = jwt.rsplit_once('.').unwrap();
        let sig = URL_SAFE_NO_PAD.decode(sig).unwrap();
        let public = match &key.signer {
            Signer::Rsa(pair, _) => pair.public_key().as_ref().to_vec(),
            Signer::Ec(pair) => pair.public_key().as_ref().to_vec(),
        };
        UnparsedPublicKey::new(alg, public)
            .verify(input.as_bytes(), &sig)
            .expect("the signature verifies under the key's public half");
    }

    #[test]
    fn an_assertion_carries_the_rfc_7523_claims_and_verifies() {
        let key = AssertionKey::from_pem(RSA_PKCS8.as_bytes(), "RS256").unwrap();
        let jwt = key.sign("svc", "https://as.example", 1_000).unwrap();
        assert_eq!(
            part(&jwt, 0),
            serde_json::json!({"alg": "RS256", "typ": "client-authentication+jwt"})
        );
        let claims = part(&jwt, 1);
        assert_eq!(claims["iss"], "svc");
        assert_eq!(claims["sub"], "svc");
        assert_eq!(claims["aud"], "https://as.example");
        assert_eq!(claims["iat"], 1_000);
        assert_eq!(claims["exp"], 1_300);
        assert!(uuid::Uuid::parse_str(claims["jti"].as_str().unwrap()).is_ok());
        verify(&key, &jwt, &signature::RSA_PKCS1_2048_8192_SHA256);
        let again = key.sign("svc", "https://as.example", 1_000).unwrap();
        assert_ne!(part(&again, 1)["jti"], claims["jti"]);
    }

    #[test]
    fn every_configurable_algorithm_signs_with_a_key_of_its_kind() {
        for (alg, pem, check) in [
            (
                "RS256",
                RSA_PKCS8,
                &signature::RSA_PKCS1_2048_8192_SHA256 as &dyn signature::VerificationAlgorithm,
            ),
            ("RS384", RSA_PKCS1, &signature::RSA_PKCS1_2048_8192_SHA384),
            ("RS512", RSA_PKCS8, &signature::RSA_PKCS1_2048_8192_SHA512),
            ("ES384", P384_PKCS8, &signature::ECDSA_P384_SHA384_FIXED),
        ] {
            let key = AssertionKey::from_pem(pem.as_bytes(), alg).unwrap();
            let jwt = key.sign("svc", "https://as.example", 1).unwrap();
            assert_eq!(part(&jwt, 0)["alg"], alg);
            verify(&key, &jwt, check);
        }
        for alg in crate::config::SIGNING_ALGS {
            let err = AssertionKey::from_pem(b"", alg).err().unwrap();
            assert!(!err.contains("unsupported"), "{alg}: {err}");
        }
    }

    #[test]
    fn a_key_that_does_not_fit_the_algorithm_is_refused() {
        for (pem, alg) in [
            (P384_PKCS8, "RS256"),
            (RSA_PKCS8, "ES256"),
            (P384_PKCS8, "ES256"),
            (P384_SEC1, "ES384"),
            ("not a key", "RS256"),
        ] {
            let err = AssertionKey::from_pem(pem.as_bytes(), alg).err().unwrap();
            assert!(err.contains(alg), "{alg}: {err}");
        }
        assert!(AssertionKey::from_pem(RSA_PKCS8.as_bytes(), "HS256")
            .err()
            .unwrap()
            .contains("unsupported"));
    }
}
