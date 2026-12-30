//! Ways to prove to an endpoint who is sending. Secrets stay in memory: they
//! are never part of an error or of what `Debug` prints.

use std::{fmt, sync::Arc, time::Duration};

use chrono::Utc;
use reqwest::{
    Client, Url,
    header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue},
};
use serde_json::Value;
use tokio::sync::Mutex;

use crate::webhook::{Failure, VARIABLE_PREFIX, beginning, client, describe, is_local};

/// What a managed identity asks a token for unless told otherwise.
pub const DEFAULT_RESOURCE: &str = "https://monitor.azure.com";
/// The Azure Instance Metadata Service. It exists only inside Azure, and the
/// link-local address never leaves the host.
pub(crate) const IMDS: &str = "http://169.254.169.254/metadata/identity/oauth2/token";
const IMDS_TIMEOUT: Duration = Duration::from_secs(5);
/// Seconds before a token expires at which it is replaced.
const EARLY: i64 = 60;
/// Seconds to use a token for that does not say how long it lasts.
const UNKNOWN_LIFETIME: i64 = 300;
/// Tokens with many claims can take up several kilobytes.
const MAX_ANSWER: usize = 64 * 1024;

/// A token or password, or the environment variable that holds it.
#[derive(Clone, PartialEq)]
pub enum Secret {
    Typed(String),
    Variable {
        name: String,
        /// Whether the user named it, rather than a file that could come from
        /// anyone. Others must start with `PERFMON_`.
        trusted: bool,
    },
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Typed(_) => f.write_str("Typed(…)"),
            Self::Variable { name, .. } => write!(f, "Variable({name})"),
        }
    }
}

impl Secret {
    /// Reads `${NAME}` as a variable and anything else as the secret itself.
    pub fn parse(text: &str) -> Self {
        let text = text.trim();
        let name = text.strip_prefix("${").and_then(|t| t.strip_suffix('}'));
        match name {
            Some(name) if !name.contains(['$', '{', '}']) => Self::variable(name),
            _ => Self::Typed(text.to_owned()),
        }
    }

    pub fn variable(name: &str) -> Self {
        Self::Variable {
            name: name.to_owned(),
            trusted: false,
        }
    }

    /// The text that [`Self::parse`] reads.
    pub fn text(&self) -> String {
        match self {
            Self::Typed(text) => text.clone(),
            Self::Variable { name, .. } => format!("${{{name}}}"),
        }
    }

    fn resolve(
        &self,
        what: &str,
        variable: impl Fn(&str) -> Option<String>,
    ) -> Result<String, String> {
        let value = match self {
            Self::Typed(text) if text.is_empty() => {
                return Err(format!("Enter {what}, or ${{NAME}} for a variable."));
            }
            Self::Typed(text) if text.contains("${") => {
                return Err(format!("Enter only ${{NAME}} as {what} to use a variable."));
            }
            Self::Typed(text) => text.clone(),
            Self::Variable { name, trusted } => {
                if !trusted && !name.starts_with(VARIABLE_PREFIX) {
                    return Err(format!(
                        "${{{name}}} cannot be used: only variables starting with \
                         {VARIABLE_PREFIX} can."
                    ));
                }
                let value = variable(name).unwrap_or_default();
                if value.trim().is_empty() {
                    return Err(format!("The variable {name} is not set."));
                }
                value
            }
        };
        Ok(value.trim().to_owned())
    }
}

/// How requests are authenticated.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum AuthProvider {
    #[default]
    None,
    /// `Authorization: Bearer <token>`
    BearerToken { token: Secret },
    /// `<name>: <value>`, such as an `X-API-Key`.
    CustomHeader { name: String, value: Secret },
    /// A token from the identity of the Azure machine this runs on.
    AzureManagedIdentity {
        resource: String,
        /// Selects a user-assigned identity.
        client_id: Option<String>,
    },
    /// A token exchanged for the credentials of an application.
    OAuth2ClientCredentials {
        token_url: String,
        client_id: String,
        client_secret: Secret,
        scope: Option<String>,
    },
}

impl AuthProvider {
    /// Adds a fixed credential to `headers`, or returns where to get one.
    pub(crate) fn resolve(
        &self,
        headers: &mut HeaderMap,
        variable: impl Fn(&str) -> Option<String>,
        imds: &str,
    ) -> Result<Option<Arc<TokenSource>>, String> {
        let kind = match self {
            Self::None => return Ok(None),
            Self::BearerToken { token } => {
                let token = token.resolve("a token", variable)?;
                add(headers, AUTHORIZATION, bearer(&token)?)?;
                return Ok(None);
            }
            Self::CustomHeader { name, value } => {
                if name.trim().is_empty() {
                    return Err("Enter the name of the header to send.".into());
                }
                let value = value.resolve("the value of the header", variable)?;
                let (name, value) = header(name, &value)?;
                add(headers, name, value)?;
                return Ok(None);
            }
            Self::AzureManagedIdentity {
                resource,
                client_id,
            } => {
                let resource = match resource.trim() {
                    "" => DEFAULT_RESOURCE,
                    resource => resource,
                };
                let mut url = Url::parse(imds).map_err(|e| e.to_string())?;
                url.query_pairs_mut()
                    .append_pair("api-version", "2018-02-01")
                    .append_pair("resource", resource);
                if let Some(id) = filled(client_id) {
                    url.query_pairs_mut().append_pair("client_id", id);
                }
                Kind::Identity(url)
            }
            Self::OAuth2ClientCredentials {
                token_url,
                client_id,
                client_secret,
                scope,
            } => {
                let url = Url::parse(token_url.trim())
                    .ok()
                    .filter(|url| matches!(url.scheme(), "http" | "https"))
                    .ok_or("Enter the URL to get tokens from, starting with https://.")?;
                if client_id.trim().is_empty() {
                    return Err("Enter the client ID to get tokens for.".into());
                }
                let secret = client_secret.resolve("the client secret", variable)?;
                // The query of a URL has the same encoding as a form.
                let mut form = url.clone();
                form.set_query(None);
                form.query_pairs_mut()
                    .append_pair("grant_type", "client_credentials")
                    .append_pair("client_id", client_id.trim())
                    .append_pair("client_secret", &secret);
                if let Some(scope) = filled(scope) {
                    form.query_pairs_mut().append_pair("scope", scope);
                }
                let form = form.query().unwrap_or_default().to_owned();
                Kind::Application { url, form }
            }
        };
        if headers.contains_key(AUTHORIZATION) {
            return Err(twice(&AUTHORIZATION));
        }
        Ok(Some(Arc::new(TokenSource {
            kind,
            cached: Mutex::default(),
        })))
    }

    pub fn secret(&self) -> Option<&Secret> {
        match self {
            Self::BearerToken { token: secret }
            | Self::CustomHeader { value: secret, .. }
            | Self::OAuth2ClientCredentials {
                client_secret: secret,
                ..
            } => Some(secret),
            Self::None | Self::AzureManagedIdentity { .. } => None,
        }
    }

    /// Lets the secret come from any variable, because the user named it.
    pub fn trust_variable(&mut self) {
        if let Self::BearerToken { token: secret }
        | Self::CustomHeader { value: secret, .. }
        | Self::OAuth2ClientCredentials {
            client_secret: secret,
            ..
        } = self
            && let Secret::Variable { trusted, .. } = secret
        {
            *trusted = true;
        }
    }

    /// Where a secret of this provider is sent, other than the endpoint.
    pub(crate) fn token_url(&self) -> Option<&str> {
        match self {
            Self::OAuth2ClientCredentials { token_url, .. } => Some(token_url),
            _ => None,
        }
    }
}

fn filled(text: &Option<String>) -> Option<&str> {
    let text = text.as_deref()?.trim();
    (!text.is_empty()).then_some(text)
}

fn twice(name: &HeaderName) -> String {
    format!("The {name} header is set twice.")
}

fn add(headers: &mut HeaderMap, name: HeaderName, value: HeaderValue) -> Result<(), String> {
    if headers.contains_key(&name) && name != CONTENT_TYPE {
        return Err(twice(&name));
    }
    headers.insert(name, value);
    Ok(())
}

fn bearer(token: &str) -> Result<HeaderValue, String> {
    // Tokens are often copied together with the scheme.
    let token = match token.split_at_checked(7) {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("bearer ") => rest.trim(),
        _ => token,
    };
    let mut value = HeaderValue::from_str(&format!("Bearer {token}"))
        .map_err(|_| "The token contains characters that cannot be sent.".to_owned())?;
    value.set_sensitive(true);
    Ok(value)
}

/// Checks a header that the user chose. Errors do not contain the value.
pub(crate) fn header(name: &str, value: &str) -> Result<(HeaderName, HeaderValue), String> {
    let name = name.trim();
    let parsed = HeaderName::from_bytes(name.as_bytes())
        .map_err(|_| format!("\"{name}\" is not a valid header name."))?;
    // These describe the connection rather than the message.
    if ["host", "connection", "content-length", "transfer-encoding"].contains(&parsed.as_str()) {
        return Err(format!("The {name} header is set automatically."));
    }
    let mut value = HeaderValue::from_str(value.trim())
        .map_err(|_| format!("The value of the {name} header is not valid."))?;
    value.set_sensitive(true);
    Ok((parsed, value))
}

enum Kind {
    Identity(Url),
    Application { url: Url, form: String },
}

/// Gets access tokens and keeps the latest until shortly before it expires.
pub(crate) struct TokenSource {
    kind: Kind,
    cached: Mutex<Option<Token>>,
}

impl fmt::Debug for TokenSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TokenSource")
    }
}

#[derive(Clone)]
pub(crate) struct Token {
    pub value: HeaderValue,
    /// Seconds since the epoch.
    expires: i64,
    /// Whether it was requested just now.
    pub fresh: bool,
}

impl Token {
    pub fn lifetime(&self) -> Duration {
        let seconds = self.expires - Utc::now().timestamp();
        Duration::from_secs(seconds.max(0) as u64)
    }
}

impl TokenSource {
    pub async fn token(&self) -> Result<Token, Failure> {
        let mut cached = self.cached.lock().await;
        let now = Utc::now().timestamp();
        if let Some(token) = &*cached
            && now < token.expires - EARLY
        {
            return Ok(token.clone());
        }
        match self.fetch().await {
            Ok(token) => {
                *cached = Some(Token {
                    fresh: false,
                    ..token.clone()
                });
                Ok(token)
            }
            Err(failure) => match &*cached {
                // The old one still has a few seconds left.
                Some(token) if now < token.expires => Ok(token.clone()),
                _ => Err(failure),
            },
        }
    }

    /// Makes the next use ask for a new token.
    pub async fn forget(&self) {
        *self.cached.lock().await = None;
    }

    async fn fetch(&self) -> Result<Token, Failure> {
        let failure = |text: String, temporary| Failure {
            status: None,
            text: format!("Could not get a token: {text}"),
            temporary,
        };
        // Tokens last for about an hour, so a connection is not worth keeping.
        let request = |url: &Url, direct: bool| -> Result<Client, Failure> {
            client(direct || is_local(url)).map_err(|e| failure(e, true))
        };
        let answer = match &self.kind {
            Kind::Identity(url) => {
                let request = request(url, true)?.get(url.clone());
                let request = request.header("Metadata", "true").timeout(IMDS_TIMEOUT);
                request.send().await.map_err(|_| {
                    let text = "the Azure metadata service did not answer. Managed identities \
                                work only on Azure virtual machines.";
                    failure(text.into(), true)
                })
            }
            Kind::Application { url, form } => {
                let request = request(url, false)?.post(url.clone());
                let request = request
                    .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(form.clone());
                let answer = request.send().await;
                answer.map_err(|e| failure(describe(e), true))
            }
        }?;
        let status = answer.status();
        let body = beginning(answer, MAX_ANSWER).await;
        let body: Value = serde_json::from_str(&body).unwrap_or_default();
        let text = |name: &str| body[name].as_str().filter(|t| !t.is_empty());
        if !status.is_success() {
            let mut reason = format!("HTTP {}", status.as_u16());
            for detail in ["error", "error_description"].into_iter().filter_map(text) {
                reason += ": ";
                reason.extend(detail.lines().next().unwrap_or_default().chars().take(200));
            }
            let temporary = match self.kind {
                // Azure documents these as passing.
                Kind::Identity(_) => matches!(status.as_u16(), 404 | 408 | 410 | 429 | 500..),
                Kind::Application { .. } => matches!(status.as_u16(), 408 | 429 | 500..),
            };
            return Err(failure(reason, temporary));
        }
        let token = text("access_token")
            .ok_or_else(|| failure("the answer does not contain one.".into(), false))?;
        // Azure writes numbers as text.
        let number = |name: &str| {
            let value = &body[name];
            value.as_i64().or_else(|| value.as_str()?.parse().ok())
        };
        let now = Utc::now().timestamp();
        let lasting = number("expires_in").unwrap_or(UNKNOWN_LIFETIME);
        Ok(Token {
            value: bearer(token).map_err(|e| failure(e, false))?,
            expires: number("expires_on").unwrap_or_else(|| now.saturating_add(lasting)),
            fresh: true,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use serde_json::json;
    use wiremock::{
        Mock, MockServer, Request, ResponseTemplate,
        matchers::{method, path},
    };

    use super::*;
    use crate::webhook::{MIN_PUSH_INTERVAL, StreamConfig, StreamTarget, test_endpoint};

    const SECRET: &str = "s3cret";

    fn config(url: &str, auth: AuthProvider) -> StreamConfig {
        StreamConfig {
            url: url.into(),
            headers: Vec::new(),
            interval: MIN_PUSH_INTERVAL,
            anomalies_only: false,
            auth,
            allow_insecure_http: false,
        }
    }

    fn resolve(config: &StreamConfig, imds: &str) -> Result<StreamTarget, String> {
        let variable = |name: &str| (name == "PERFMON_T").then(|| SECRET.into());
        config.resolve_with(variable, imds)
    }

    async fn server(tokens: Vec<ResponseTemplate>) -> MockServer {
        let server = MockServer::start().await;
        for token in tokens {
            for verb in ["GET", "POST"] {
                let mock = Mock::given(method(verb)).and(path("/token"));
                let mock = mock.respond_with(token.clone()).up_to_n_times(1);
                mock.mount(&server).await;
            }
        }
        Mock::given(path("/ingest"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        server
    }

    fn token(name: &str, extra: Value) -> ResponseTemplate {
        let mut body = json!({ "access_token": name, "token_type": "Bearer" });
        let extra = extra.as_object().unwrap().clone();
        body.as_object_mut().unwrap().extend(extra);
        ResponseTemplate::new(200).set_body_json(body)
    }

    fn imds(server: &MockServer, client_id: Option<&str>) -> StreamTarget {
        let auth = AuthProvider::AzureManagedIdentity {
            resource: "https://example.com/a b".into(),
            client_id: client_id.map(Into::into),
        };
        let config = config(&format!("{}/ingest", server.uri()), auth);
        resolve(&config, &format!("{}/token", server.uri())).unwrap()
    }

    fn oauth(server: &MockServer) -> StreamConfig {
        let auth = AuthProvider::OAuth2ClientCredentials {
            token_url: format!("{}/token", server.uri()),
            client_id: "app".into(),
            client_secret: Secret::variable("PERFMON_T"),
            scope: Some("api://x/.default".into()),
        };
        config(&format!("{}/ingest", server.uri()), auth)
    }

    async fn send(target: &StreamTarget) -> Result<crate::Reply, String> {
        let target = target.clone();
        tokio::task::spawn_blocking(move || test_endpoint(&target))
            .await
            .unwrap()
    }

    async fn requests(server: &MockServer, path: &str) -> Vec<Request> {
        let mut requests = server.received_requests().await.unwrap();
        requests.retain(|r| r.url.path() == path);
        requests
    }

    async fn authorizations(server: &MockServer) -> Vec<String> {
        let requests = requests(server, "/ingest").await;
        let value = |r: &Request| r.headers["authorization"].to_str().unwrap().to_owned();
        requests.iter().map(value).collect()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn sends_bearer_tokens_and_custom_headers() {
        let server = server(Vec::new()).await;
        let url = format!("{}/ingest", server.uri());
        for token in ["Bearer abc", "${PERFMON_T}"] {
            let token = Secret::parse(token);
            let auth = AuthProvider::BearerToken { token };
            send(&resolve(&config(&url, auth), IMDS).unwrap())
                .await
                .unwrap();
        }
        assert_eq!(
            authorizations(&server).await,
            ["Bearer abc", "Bearer s3cret"]
        );

        let auth = AuthProvider::CustomHeader {
            name: "X-API-Key".into(),
            value: Secret::parse("${PERFMON_T}"),
        };
        let target = resolve(&config(&url, auth), IMDS).unwrap();
        assert!(!format!("{target:?}").contains(SECRET));
        send(&target).await.unwrap();
        let last = requests(&server, "/ingest").await.pop().unwrap();
        assert_eq!(last.headers["x-api-key"], SECRET);
        assert!(!last.headers.contains_key("authorization"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn managed_identity_tokens_are_reused_until_they_are_about_to_expire() {
        let soon = Utc::now().timestamp() + EARLY - 5;
        let later = Utc::now().timestamp() + 3600;
        let server = server(vec![
            token("first", json!({ "expires_on": soon.to_string() })),
            token("second", json!({ "expires_on": later.to_string() })),
        ])
        .await;
        let target = imds(&server, Some("user id"));
        for _ in 0..4 {
            assert!(send(&target).await.unwrap().is_success());
        }
        let used = authorizations(&server).await;
        assert_eq!(
            used,
            [
                "Bearer first",
                "Bearer second",
                "Bearer second",
                "Bearer second"
            ]
        );
        let asked = requests(&server, "/token").await;
        assert_eq!(asked.len(), 2);
        assert_eq!(asked[0].method.as_str(), "GET");
        assert_eq!(asked[0].headers["metadata"], "true");
        let query: HashMap<_, _> = asked[0].url.query_pairs().into_owned().collect();
        assert_eq!(query["api-version"], "2018-02-01");
        assert_eq!(query["resource"], "https://example.com/a b");
        assert_eq!(query["client_id"], "user id");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_expiring_token_is_still_used_if_there_is_no_other() {
        let soon = Utc::now().timestamp() + EARLY - 5;
        let server = server(vec![
            token("first", json!({ "expires_on": soon.to_string() })),
            ResponseTemplate::new(500),
        ])
        .await;
        let target = imds(&server, None);
        send(&target).await.unwrap();
        send(&target).await.unwrap();
        assert_eq!(
            authorizations(&server).await,
            ["Bearer first", "Bearer first"]
        );
        let asked = requests(&server, "/token").await;
        assert!(!asked[0].url.query().unwrap().contains("client_id"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn exchanges_client_credentials_once_per_lifetime() {
        let server = server(vec![
            token("first", json!({ "expires_in": 3600 })),
            token("second", json!({ "expires_in": 3600 })),
        ])
        .await;
        let target = resolve(&oauth(&server), IMDS).unwrap();
        assert!(!format!("{target:?}").contains(SECRET));
        let reply = send(&target).await.unwrap();
        let lifetime = reply.token_lifetime.unwrap().as_secs();
        assert!((3500..=3600).contains(&lifetime), "{lifetime}");
        send(&target).await.unwrap();
        assert_eq!(
            authorizations(&server).await,
            ["Bearer first", "Bearer first"]
        );
        let asked = requests(&server, "/token").await;
        assert_eq!(asked.len(), 1);
        assert_eq!(
            asked[0].headers["content-type"],
            "application/x-www-form-urlencoded"
        );
        assert_eq!(
            String::from_utf8_lossy(&asked[0].body),
            "grant_type=client_credentials&client_id=app&client_secret=s3cret\
             &scope=api%3A%2F%2Fx%2F.default"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_revoked_token_is_replaced_at_once() {
        let server = MockServer::start().await;
        for name in ["first", "second"] {
            Mock::given(path("/token"))
                .respond_with(token(name, json!({ "expires_in": 3600 })))
                .up_to_n_times(1)
                .mount(&server)
                .await;
        }
        for (status, times) in [(200, 1), (401, 1), (200, 1)] {
            Mock::given(path("/ingest"))
                .respond_with(ResponseTemplate::new(status))
                .up_to_n_times(times)
                .mount(&server)
                .await;
        }
        let target = resolve(&oauth(&server), IMDS).unwrap();
        send(&target).await.unwrap();
        assert_eq!(send(&target).await.unwrap().status, 200);
        let used = authorizations(&server).await;
        assert_eq!(used, ["Bearer first", "Bearer first", "Bearer second"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn says_why_there_is_no_token() {
        let refusal = ResponseTemplate::new(401).set_body_json(json!({
            "error": "invalid_client",
            "error_description": "Unknown application.\nTrace: 1"
        }));
        let server = server(vec![refusal, ResponseTemplate::new(200)]).await;
        let target = resolve(&oauth(&server), IMDS).unwrap();
        assert_eq!(
            send(&target).await.unwrap_err(),
            "Could not get a token: HTTP 401: invalid_client: Unknown application."
        );
        let error = send(&target).await.unwrap_err();
        assert!(error.contains("does not contain one"), "{error}");
        assert!(requests(&server, "/ingest").await.is_empty());
    }

    #[test]
    fn credentials_need_https_or_consent() {
        let bearer = AuthProvider::BearerToken {
            token: Secret::parse("abc"),
        };
        let mut risky = config("http://example.com", bearer.clone());
        assert!(risky.exposes_credentials());
        let error = resolve(&risky, IMDS).unwrap_err();
        assert!(error.contains("http"), "{error}");
        risky.allow_insecure_http = true;
        assert!(resolve(&risky, IMDS).is_ok());

        for url in ["https://example.com", "http://127.0.0.1:1", "http://[::1]"] {
            assert!(resolve(&config(url, bearer.clone()), IMDS).is_ok(), "{url}");
        }
        assert!(resolve(&config("http://example.com", AuthProvider::None), IMDS).is_ok());
        let mut plain = config("http://example.com", AuthProvider::None);
        plain.headers = vec![("Authorization".into(), "Bearer x".into())];
        assert!(resolve(&plain, IMDS).is_err());

        // The secret is sent to the token URL, too.
        let auth = AuthProvider::OAuth2ClientCredentials {
            token_url: "http://login.example.com".into(),
            client_id: "app".into(),
            client_secret: Secret::parse("x"),
            scope: None,
        };
        assert!(resolve(&config("https://example.com", auth), IMDS).is_err());
    }

    #[test]
    fn rejects_incomplete_or_untrusted_credentials() {
        let error = |auth| resolve(&config("https://example.com", auth), IMDS).unwrap_err();
        let bearer = |token| AuthProvider::BearerToken { token };
        assert!(error(bearer(Secret::parse(" "))).contains("Enter a token"));
        assert!(error(bearer(Secret::parse("${PERFMON_NO}"))).contains("not set"));
        assert!(error(bearer(Secret::parse("${AWS_SECRET}"))).contains("PERFMON_"));
        let named = Secret::Variable {
            name: "AWS_SECRET".into(),
            trusted: true,
        };
        assert!(error(bearer(named)).contains("not set"));
        assert!(!format!("{:?}", bearer(Secret::parse("abc"))).contains("abc"));

        let mut both = config("https://example.com", bearer(Secret::parse("abc")));
        both.headers = vec![("authorization".into(), "Basic x".into())];
        assert!(resolve(&both, IMDS).unwrap_err().contains("twice"));
    }
}
