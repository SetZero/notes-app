//! Sign-in at the server's identity provider (OpenID Connect, e.g. Keycloak)
//! for apps that open the login page in the system browser: the desktop and
//! Android shells (RFC 8252). The web app does the same in TypeScript,
//! because there the browser is the app.
//!
//! The authorization code flow with PKCE, for a public client:
//!
//! 1. [`Core::sign_in_options`]: which providers the server accepts.
//! 2. [`Core::oidc_begin`]: a nonce from the notes server, the provider's
//!    endpoints from its discovery document, a PKCE verifier and a state.
//!    Returns the login page's address for the shell to open.
//! 3. The provider sends the browser to the shell's `redirect_uri` (a
//!    loopback address the shell listens on) with a code.
//! 4. [`Core::oidc_finish`]: checks the state and trades the code and the
//!    verifier for an ID token, which is the [`Login`] the account calls take.
//!
//! The ID token is only passed on to the notes server, which verifies it
//! (signature, audience, nonce). Nothing here trusts its content; the name
//! read from it is for display only.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64_URL;
use base64::Engine;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{CoreError, Login, Result};
use crate::hal::Platform;
use crate::Core;

/// How the server lets new accounts in, from `/v1/meta`.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct SignInOptions {
    /// "invite", "oidc" or "either".
    pub enrollment: String,
    pub providers: Vec<Provider>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Provider {
    pub id: String,
    pub issuer: String,
    pub client_id: String,
    #[serde(default)]
    pub scopes: Vec<String>,
}

/// A finished sign-in: the login for the account calls, and who it is.
#[derive(Serialize, Clone)]
pub struct SignedIn {
    pub login: Login,
    /// "preferred_username", "email" or "name" from the ID token, for
    /// "Signed in as …". Not verified: display only.
    pub name: String,
}

/// A sign-in between [`Core::oidc_begin`] and [`Core::oidc_finish`].
pub(super) struct PendingSignIn {
    provider: Provider,
    token_endpoint: String,
    state: String,
    verifier: String,
    redirect_uri: String,
}

#[derive(Deserialize)]
struct Meta {
    #[serde(default)]
    auth: Option<MetaAuth>,
}

#[derive(Deserialize)]
struct MetaAuth {
    #[serde(default)]
    enrollment: String,
    #[serde(default)]
    oidc: Vec<Provider>,
}

#[derive(Deserialize)]
struct Discovery {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
}

#[derive(Deserialize)]
struct NonceAnswer {
    nonce: String,
}

#[derive(Deserialize)]
struct TokenAnswer {
    #[serde(default)]
    id_token: Option<String>,
}

fn failed(message: &str) -> CoreError {
    CoreError::new("sign_in_failed", message)
}

/// Percent-encoding for query strings and form bodies: everything but the
/// unreserved characters of RFC 3986.
fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                let hex = text.get(i + 1..i + 3)?;
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

fn form(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(key, value)| format!("{}={}", encode(key), encode(value)))
        .collect::<Vec<_>>()
        .join("&")
}

/// The parameters of a query string (with or without a leading "?").
fn parameters(query: &str) -> Vec<(String, String)> {
    query
        .trim_start_matches('?')
        .split('&')
        .filter(|pair| !pair.is_empty())
        .filter_map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            Some((decode(key)?, decode(value)?))
        })
        .collect()
}

/// "https://id.example.com" of "https://id.example.com/realms/x".
fn origin(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://")?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    if end == 0 {
        return None;
    }
    Some(&url[..8 + end])
}

/// The name claim of an ID token, without verifying it: display only.
fn name_in(id_token: &str) -> String {
    let claims = id_token
        .split('.')
        .nth(1)
        .and_then(|payload| B64_URL.decode(payload.trim_end_matches('=')).ok())
        .and_then(|json| serde_json::from_slice::<serde_json::Value>(&json).ok());
    if let Some(claims) = claims {
        for claim in ["preferred_username", "email", "name"] {
            if let Some(value) = claims.get(claim).and_then(|v| v.as_str()) {
                if !value.is_empty() {
                    return value.chars().take(80).collect();
                }
            }
        }
    }
    "your account".into()
}

impl<P: Platform> Core<P> {
    /// Which ways to make an account the server offers. An answer the core
    /// cannot read counts as "invite code only".
    pub async fn sign_in_options(&self, server_url: &str) -> Result<SignInOptions> {
        let server_url = server_url.trim_end_matches('/');
        let response = self.send(server_url, "GET", "/v1/meta", None, None).await?;
        if !(200..300).contains(&response.status) {
            return Err(Self::failure(&response));
        }
        let auth = serde_json::from_slice::<Meta>(&response.body)
            .ok()
            .and_then(|meta| meta.auth);
        Ok(match auth {
            Some(auth) => SignInOptions {
                enrollment: match auth.enrollment.as_str() {
                    "oidc" | "either" => auth.enrollment,
                    _ => "invite".into(),
                },
                providers: auth.oidc,
            },
            None => SignInOptions {
                enrollment: "invite".into(),
                providers: Vec::new(),
            },
        })
    }

    /// Starts a sign-in at `provider_id` (an id from [`Self::sign_in_options`])
    /// and returns the login page's address. `redirect_uri` is where the
    /// shell listens for the answer, e.g. "http://127.0.0.1:53817/". A new
    /// call replaces a sign-in that has not finished.
    pub async fn oidc_begin(
        &self,
        server_url: &str,
        provider_id: &str,
        redirect_uri: &str,
    ) -> Result<String> {
        let server_url = server_url.trim_end_matches('/');
        let options = self.sign_in_options(server_url).await?;
        let provider = options
            .providers
            .into_iter()
            .find(|p| p.id == provider_id)
            .ok_or_else(|| CoreError::input("the server does not offer this sign-in"))?;

        let body = serde_json::to_vec(&serde_json::json!({ "provider": provider.id }))
            .map_err(|_| CoreError::protocol("cannot encode the request"))?;
        let response = self
            .send(
                server_url,
                "POST",
                "/v1/auth/oidc/nonce",
                None,
                Some(("application/json", body)),
            )
            .await?;
        if !(200..300).contains(&response.status) {
            return Err(Self::failure(&response));
        }
        let nonce = serde_json::from_slice::<NonceAnswer>(&response.body)
            .map_err(|_| CoreError::protocol("the server sent no nonce"))?
            .nonce;

        // The provider's endpoints must be its own: a code is never sent elsewhere.
        let issuer = provider.issuer.trim_end_matches('/');
        let issuer_origin =
            origin(issuer).ok_or_else(|| failed("the sign-in service is not on https"))?;
        let response = self
            .send(
                issuer,
                "GET",
                "/.well-known/openid-configuration",
                None,
                None,
            )
            .await?;
        if !(200..300).contains(&response.status) {
            return Err(failed("the sign-in service cannot be reached"));
        }
        let discovery: Discovery = serde_json::from_slice(&response.body)
            .map_err(|_| failed("the sign-in service answered with something unexpected"))?;
        if discovery.issuer != provider.issuer
            || origin(&discovery.authorization_endpoint) != Some(issuer_origin)
            || origin(&discovery.token_endpoint) != Some(issuer_origin)
        {
            return Err(failed(
                "the sign-in service answered with something unexpected",
            ));
        }

        let mut verifier = [0u8; 32];
        let mut state = [0u8; 16];
        self.platform
            .fill_random(&mut verifier)
            .map_err(CoreError::storage)?;
        self.platform
            .fill_random(&mut state)
            .map_err(CoreError::storage)?;
        let verifier = B64_URL.encode(verifier);
        let state = B64_URL.encode(state);
        let challenge = B64_URL.encode(Sha256::digest(verifier.as_bytes()));

        let scope = if provider.scopes.is_empty() {
            "openid".to_string()
        } else {
            provider.scopes.join(" ")
        };
        let separator = if discovery.authorization_endpoint.contains('?') {
            '&'
        } else {
            '?'
        };
        let url = format!(
            "{}{separator}{}",
            discovery.authorization_endpoint,
            form(&[
                ("response_type", "code"),
                ("client_id", &provider.client_id),
                ("redirect_uri", redirect_uri),
                ("scope", &scope),
                ("state", &state),
                ("nonce", &nonce),
                ("code_challenge", &challenge),
                ("code_challenge_method", "S256"),
            ])
        );
        *self.sign_in.borrow_mut() = Some(PendingSignIn {
            provider,
            token_endpoint: discovery.token_endpoint,
            state,
            verifier,
            redirect_uri: redirect_uri.to_string(),
        });
        Ok(url)
    }

    /// Finishes the sign-in with the query string the provider sent to the
    /// redirect address ("code=…&state=…"). An answer to a sign-in this core
    /// did not start is refused.
    pub async fn oidc_finish(&self, query: &str) -> Result<SignedIn> {
        let answer = parameters(query);
        let get = |name: &str| {
            answer
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.as_str())
        };
        let pending = {
            let mut slot = self.sign_in.borrow_mut();
            match slot.as_ref() {
                Some(pending) if get("state") == Some(pending.state.as_str()) => slot.take(),
                _ => None,
            }
        }
        .ok_or_else(|| failed("this answer belongs to no sign-in started here"))?;

        if let Some(error) = get("error") {
            return Err(if error == "access_denied" {
                CoreError::new("sign_in_cancelled", "the sign-in was cancelled")
            } else {
                failed("the sign-in service refused the sign-in")
            });
        }
        // Providers that name themselves in the answer (RFC 9207) must name the right one.
        if let Some(issuer) = get("iss") {
            if issuer != pending.provider.issuer {
                return Err(failed("the answer came from a different sign-in service"));
            }
        }
        let code = get("code").ok_or_else(|| failed("the answer has no code"))?;

        let body = form(&[
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", &pending.redirect_uri),
            ("client_id", &pending.provider.client_id),
            ("code_verifier", &pending.verifier),
        ]);
        let response = self
            .send(
                &pending.token_endpoint,
                "POST",
                "",
                None,
                Some(("application/x-www-form-urlencoded", body.into_bytes())),
            )
            .await?;
        let id_token = serde_json::from_slice::<TokenAnswer>(&response.body)
            .ok()
            .and_then(|answer| answer.id_token)
            .filter(|_| (200..300).contains(&response.status))
            .ok_or_else(|| failed("the sign-in service did not confirm the sign-in"))?;
        Ok(SignedIn {
            name: name_in(&id_token),
            login: Login {
                provider: pending.provider.id,
                id_token,
            },
        })
    }

    /// Drops a sign-in that was started and will not be finished.
    pub fn oidc_cancel(&self) {
        self.sign_in.borrow_mut().take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_strings_round_trip() {
        let query = form(&[
            ("redirect_uri", "http://127.0.0.1:5000/"),
            ("scope", "openid email"),
            ("x", "a&b=c"),
        ]);
        assert_eq!(
            query,
            "redirect_uri=http%3A%2F%2F127.0.0.1%3A5000%2F&scope=openid%20email&x=a%26b%3Dc"
        );
        let back = parameters(&format!("?{query}"));
        assert_eq!(
            back[0],
            ("redirect_uri".into(), "http://127.0.0.1:5000/".into())
        );
        assert_eq!(back[1], ("scope".into(), "openid email".into()));
        assert_eq!(back[2], ("x".into(), "a&b=c".into()));
        assert_eq!(
            parameters("a=1+2&b"),
            [("a".into(), "1 2".into()), ("b".into(), String::new())]
        );
        assert!(parameters("bad=%zz").is_empty());
    }

    #[test]
    fn origins_are_https_only() {
        assert_eq!(
            origin("https://id.example.com/realms/notes"),
            Some("https://id.example.com")
        );
        assert_eq!(
            origin("https://id.example.com:8443/x?y"),
            Some("https://id.example.com:8443")
        );
        assert_eq!(
            origin("https://id.example.com"),
            Some("https://id.example.com")
        );
        assert_eq!(origin("http://id.example.com/"), None);
        assert_eq!(origin("https:///x"), None);
    }

    #[test]
    fn the_name_is_read_for_display_only() {
        let claims = B64_URL.encode(br#"{"sub":"1","preferred_username":"sebastian"}"#);
        assert_eq!(name_in(&format!("e30.{claims}.sig")), "sebastian");
        assert_eq!(name_in("not a token"), "your account");
    }
}
