//! Shareable TOML profiles: which counters to watch and how to draw them.

use std::{collections::BTreeMap, fmt, fs, path::Path, str::FromStr, time::Duration};

use clap::ValueEnum;
use perfmon_export::{
    AuthProvider, DEFAULT_RESOURCE, MAX_PUSH_INTERVAL, MIN_PUSH_INTERVAL, Secret, StreamConfig,
    is_shareable,
};
use perfmon_pdh::{AlertRule, Condition, CounterPath, CounterSpec, MAX_INTERVAL, MIN_INTERVAL};
use serde::{Deserialize, Serialize};

pub const MAX_HISTORY: usize = 36_000;

const PRESETS: [&str; 3] = [
    include_str!("../presets/general-system.toml"),
    include_str!("../presets/disk-network-io.toml"),
    include_str!("../presets/dotnet-memory.toml"),
];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default = "default_interval")]
    pub interval_ms: u64,
    /// Samples kept per counter.
    #[serde(default = "default_history")]
    pub history: usize,
    #[serde(default)]
    pub graph: GraphSettings,
    /// Where samples can be streamed to. Opening a profile never starts it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream: Option<StreamSettings>,
    /// When and how to record. Only headless mode looks at this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collect: Option<CollectSettings>,
    #[serde(default)]
    pub counters: Vec<ProfileCounter>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub alerts: Vec<AlertSettings>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogFormat {
    #[default]
    Csv,
    Json,
}

impl LogFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Csv => "csv",
            Self::Json => "json",
        }
    }
}

/// How a collector set records, and when it stops by itself.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CollectSettings {
    pub format: LogFormat,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_sec: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_size_mb: Option<u64>,
}

/// A fixed limit for a counter, and what to do when it is crossed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AlertSettings {
    pub counter: CounterPath,
    pub condition: Condition,
    pub threshold: f64,
    #[serde(default = "one")]
    pub samples: u32,
    /// Whether to show a Windows notification.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub notify: bool,
    /// Whether to send it at once to the URL being streamed to.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub push: bool,
    /// A command line to run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Whether the user agreed to run the command. A file cannot say so.
    #[serde(skip)]
    pub trusted: bool,
}

fn one() -> u32 {
    1
}

impl AlertSettings {
    pub fn rule(&self) -> AlertRule {
        AlertRule {
            counter: self.counter.clone(),
            condition: self.condition,
            threshold: self.threshold,
            samples: self.samples,
        }
    }

    /// Whether sampling `path` gives the rule something to watch.
    pub fn concerns(&self, path: &CounterPath) -> bool {
        let sampled = AlertRule {
            counter: path.clone(),
            ..self.rule()
        };
        self.rule().covers(path) || sampled.covers(&self.counter)
    }

    pub fn validate(&self) -> Result<(), String> {
        if !self.threshold.is_finite() {
            return Err(format!("the threshold for {} must be finite", self.counter));
        }
        if self.samples == 0 {
            return Err(format!("samples for {} must be at least 1", self.counter));
        }
        Ok(())
    }
}

fn default_interval() -> u64 {
    1000
}

fn default_history() -> usize {
    300
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum YAxis {
    Fixed,
    Auto,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GraphSettings {
    pub y_axis: YAxis,
    pub y_min: f64,
    pub y_max: f64,
    pub anomaly_bands: bool,
}

impl Default for GraphSettings {
    fn default() -> Self {
        Self {
            y_axis: YAxis::Fixed,
            y_min: 0.0,
            y_max: 100.0,
            anomaly_bands: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StreamSettings {
    pub url: String,
    #[serde(default = "default_push_interval")]
    pub interval_ms: u64,
    #[serde(default)]
    pub anomalies_only: bool,
    #[serde(default, skip_serializing_if = "AuthMode::is_none")]
    pub auth_mode: AuthMode,
    /// The header for the mode `header`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header_name: Option<String>,
    /// Names the variable that holds the token, header value or client secret.
    /// The secret itself is never written to a file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_env_var: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed_identity_resource: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub managed_identity_client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_token_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_scope: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
}

/// How streamed batches are authenticated.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum AuthMode {
    /// Send no credentials
    #[default]
    None,
    /// Send "Authorization: Bearer TOKEN"
    Bearer,
    /// Send a header of your choice, such as X-API-Key
    Header,
    /// Use the identity of the Azure machine this runs on
    ManagedIdentity,
    /// Exchange a client ID and secret for tokens
    #[serde(rename = "oauth2")]
    #[value(name = "oauth2")]
    OAuth2,
}

impl AuthMode {
    pub fn is_none(&self) -> bool {
        *self == Self::None
    }

    pub fn of(auth: &AuthProvider) -> Self {
        match auth {
            AuthProvider::None => Self::None,
            AuthProvider::BearerToken { .. } => Self::Bearer,
            AuthProvider::CustomHeader { .. } => Self::Header,
            AuthProvider::AzureManagedIdentity { .. } => Self::ManagedIdentity,
            AuthProvider::OAuth2ClientCredentials { .. } => Self::OAuth2,
        }
    }
}

/// Whether `name` can be a variable, and is not a reference to one or a token
/// that was pasted in its place.
pub fn is_variable_name(name: &str) -> bool {
    let valid = |c: char| c.is_ascii_alphanumeric() || c == '_';
    !name.is_empty() && name.len() <= 100 && name.chars().all(valid)
}

pub fn default_push_interval() -> u64 {
    2000
}

impl StreamSettings {
    pub fn new(url: String) -> Self {
        Self {
            url,
            interval_ms: default_push_interval(),
            anomalies_only: false,
            auth_mode: AuthMode::None,
            header_name: None,
            token_env_var: None,
            managed_identity_resource: None,
            managed_identity_client_id: None,
            oauth_token_url: None,
            oauth_client_id: None,
            oauth_scope: None,
            headers: BTreeMap::new(),
        }
    }

    /// Leaves out what may be secret, and returns what that is.
    pub fn without_secrets(config: StreamConfig) -> (Self, Vec<String>) {
        let (kept, omitted): (BTreeMap<_, _>, BTreeMap<_, _>) = config
            .headers
            .into_iter()
            .partition(|(_, value)| is_shareable(value));
        let mut settings = Self {
            interval_ms: config.interval.as_millis() as u64,
            anomalies_only: config.anomalies_only,
            headers: kept,
            auth_mode: AuthMode::of(&config.auth),
            ..Self::new(config.url)
        };
        let names = omitted.into_keys();
        let mut omitted: Vec<_> = names.map(|name| format!("the {name} header")).collect();
        match config.auth.secret() {
            Some(Secret::Variable { name, .. }) => settings.token_env_var = Some(name.clone()),
            Some(Secret::Typed(text)) if !text.is_empty() => omitted.push(match &config.auth {
                AuthProvider::BearerToken { .. } => "the token".into(),
                AuthProvider::CustomHeader { name, .. } => format!("the {name} header"),
                _ => "the client secret".into(),
            }),
            _ => {}
        }
        match config.auth {
            AuthProvider::None | AuthProvider::BearerToken { .. } => {}
            AuthProvider::CustomHeader { name, .. } => settings.header_name = Some(name),
            AuthProvider::AzureManagedIdentity {
                resource,
                client_id,
            } => {
                settings.managed_identity_resource = Some(resource);
                settings.managed_identity_client_id = client_id;
            }
            AuthProvider::OAuth2ClientCredentials {
                token_url,
                client_id,
                scope,
                ..
            } => {
                settings.oauth_token_url = Some(token_url);
                settings.oauth_client_id = Some(client_id);
                settings.oauth_scope = scope;
            }
        }
        (settings, omitted)
    }

    pub fn config(&self) -> StreamConfig {
        StreamConfig {
            url: self.url.clone(),
            headers: self.headers.clone().into_iter().collect(),
            interval: Duration::from_millis(self.interval_ms),
            anomalies_only: self.anomalies_only,
            auth: self.auth(),
            allow_insecure_http: false,
        }
    }

    fn auth(&self) -> AuthProvider {
        let secret = match &self.token_env_var {
            Some(name) => Secret::variable(name),
            None => Secret::Typed(String::new()),
        };
        let text = |text: &Option<String>| text.clone().unwrap_or_default();
        match self.auth_mode {
            AuthMode::None => AuthProvider::None,
            AuthMode::Bearer => AuthProvider::BearerToken { token: secret },
            AuthMode::Header => AuthProvider::CustomHeader {
                name: text(&self.header_name),
                value: secret,
            },
            AuthMode::ManagedIdentity => AuthProvider::AzureManagedIdentity {
                resource: self
                    .managed_identity_resource
                    .clone()
                    .unwrap_or_else(|| DEFAULT_RESOURCE.into()),
                client_id: self.managed_identity_client_id.clone(),
            },
            AuthMode::OAuth2 => AuthProvider::OAuth2ClientCredentials {
                token_url: text(&self.oauth_token_url),
                client_id: text(&self.oauth_client_id),
                client_secret: secret,
                scope: self.oauth_scope.clone(),
            },
        }
    }

    /// Whether a secret is needed that no variable is named for.
    pub fn lacks_secret(&self) -> bool {
        self.token_env_var.is_none()
            && matches!(
                self.auth_mode,
                AuthMode::Bearer | AuthMode::Header | AuthMode::OAuth2
            )
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileCounter {
    pub path: CounterPath,
    /// Instances of a wildcard path to leave out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<String>,
    /// Multiplier for the graph; chosen automatically when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<Rgb>,
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub visible: bool,
}

fn yes() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

impl From<CounterPath> for ProfileCounter {
    fn from(path: CounterPath) -> Self {
        Self {
            path,
            exclude: Vec::new(),
            scale: None,
            color: None,
            visible: true,
        }
    }
}

impl ProfileCounter {
    pub fn spec(&self) -> CounterSpec {
        CounterSpec {
            path: self.path.clone(),
            exclude: self.exclude.clone(),
        }
    }
}

/// A colour written as `#rrggbb`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Rgb(pub [u8; 3]);

impl fmt::Display for Rgb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [r, g, b] = self.0;
        write!(f, "#{r:02x}{g:02x}{b:02x}")
    }
}

impl FromStr for Rgb {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let digits = text.strip_prefix('#').unwrap_or_default();
        if digits.len() == 6
            && digits.bytes().all(|b| b.is_ascii_hexdigit())
            && let Ok(value) = u32::from_str_radix(digits, 16)
        {
            let [_, r, g, b] = value.to_be_bytes();
            return Ok(Self([r, g, b]));
        }
        Err(format!("\"{text}\" is not a colour like #1a2b3c"))
    }
}

impl TryFrom<String> for Rgb {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        text.parse()
    }
}

impl From<Rgb> for String {
    fn from(color: Rgb) -> Self {
        color.to_string()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ProfileError {
    #[error("could not access the profile: {0}")]
    Io(#[from] std::io::Error),
    #[error("not a valid profile: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("could not write the profile: {0}")]
    Write(#[from] toml::ser::Error),
    #[error("not a valid profile: {0}")]
    Invalid(String),
}

impl Profile {
    pub fn presets() -> Vec<Self> {
        let parse = |text: &&str| Self::parse(text).expect("built-in presets are valid");
        PRESETS.iter().map(parse).collect()
    }

    /// Finds a preset by any distinctive part of its name.
    pub fn preset(name: &str) -> Option<Self> {
        let name = name.to_lowercase();
        let mut matches = Self::presets()
            .into_iter()
            .filter(|p| p.name.to_lowercase().contains(&name));
        let found = matches.next();
        found.filter(|_| !name.is_empty() && matches.next().is_none())
    }

    pub fn parse(text: &str) -> Result<Self, ProfileError> {
        let profile: Self = toml::from_str(text)?;
        profile.validate().map_err(ProfileError::Invalid)?;
        Ok(profile)
    }

    pub fn load(path: &Path) -> Result<Self, ProfileError> {
        Self::parse(&fs::read_to_string(path)?)
    }

    pub fn save(&self, path: &Path) -> Result<(), ProfileError> {
        Ok(fs::write(path, toml::to_string_pretty(self)?)?)
    }

    fn validate(&self) -> Result<(), String> {
        let interval = MIN_INTERVAL.as_millis() as u64..=MAX_INTERVAL.as_millis() as u64;
        if !interval.contains(&self.interval_ms) {
            return Err(format!(
                "interval_ms must be from {} to {}",
                interval.start(),
                interval.end()
            ));
        }
        if !(2..=MAX_HISTORY).contains(&self.history) {
            return Err(format!("history must be from 2 to {MAX_HISTORY}"));
        }
        let GraphSettings { y_min, y_max, .. } = self.graph;
        if !(y_min.is_finite() && y_max.is_finite() && y_min < y_max) {
            return Err("y_min must be below y_max".into());
        }
        if let Some(stream) = &self.stream {
            let range = MIN_PUSH_INTERVAL.as_millis() as u64..=MAX_PUSH_INTERVAL.as_millis() as u64;
            if !range.contains(&stream.interval_ms) {
                return Err(format!(
                    "interval_ms of stream must be from {} to {}",
                    range.start(),
                    range.end()
                ));
            }
            if let Some(name) = &stream.token_env_var
                && !is_variable_name(name)
            {
                return Err(
                    "token_env_var must be the name of an environment variable, without ${}".into(),
                );
            }
        }
        for counter in &self.counters {
            if counter.scale.is_some_and(|s| !(s.is_finite() && s > 0.0)) {
                return Err(format!("the scale of {} must be positive", counter.path));
            }
        }
        if let Some(collect) = &self.collect
            && (collect.duration_sec == Some(0) || collect.max_size_mb == Some(0))
        {
            return Err("duration_sec and max_size_mb must be at least 1".into());
        }
        for alert in &self.alerts {
            alert.validate()?;
            if !self.counters.iter().any(|c| alert.concerns(&c.path)) {
                let counter = &alert.counter;
                return Err(format!("there is an alert for {counter}, but no counter"));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_load_by_partial_name() {
        assert_eq!(Profile::presets().len(), 3);
        assert_eq!(Profile::preset("general").unwrap().name, "General System");
        assert!(Profile::preset("m").is_none(), "ambiguous");
    }

    #[test]
    fn profiles_round_trip_and_stay_readable() {
        let mut profile = Profile::preset("disk").unwrap();
        profile.counters[0].color = Some(Rgb([1, 171, 255]));
        profile.counters[0].visible = false;
        profile.counters[5].exclude = vec!["Loopback".into()];
        let text = toml::to_string_pretty(&profile).unwrap();
        assert!(text.contains(r"path = '\PhysicalDisk(_Total)\Disk Read Bytes/sec'"));
        assert!(text.contains("#01abff"));
        assert_eq!(Profile::parse(&text).unwrap(), profile);
    }

    #[test]
    fn saved_streams_contain_no_secrets() {
        let config = StreamConfig {
            url: "https://example.com".into(),
            headers: vec![
                ("Authorization".into(), "Bearer ${PERFMON_TOKEN}".into()),
                ("X-Key".into(), "hunter2".into()),
            ],
            interval: Duration::from_secs(5),
            anomalies_only: true,
            auth: AuthProvider::None,
            allow_insecure_http: false,
        };
        let (stream, omitted) = StreamSettings::without_secrets(config);
        assert_eq!(omitted, ["the X-Key header"]);
        let mut profile = Profile::preset("disk").unwrap();
        profile.stream = Some(stream);
        let text = toml::to_string_pretty(&profile).unwrap();
        assert!(!text.contains("hunter2"));
        assert_eq!(Profile::parse(&text).unwrap(), profile);
        let config = profile.stream.unwrap().config();
        assert_eq!(config.headers[0].1, "Bearer ${PERFMON_TOKEN}");
    }

    fn providers(secret: Secret) -> [AuthProvider; 4] {
        [
            AuthProvider::BearerToken {
                token: secret.clone(),
            },
            AuthProvider::CustomHeader {
                name: "X-API-Key".into(),
                value: secret.clone(),
            },
            AuthProvider::AzureManagedIdentity {
                resource: "https://example.com".into(),
                client_id: Some("identity".into()),
            },
            AuthProvider::OAuth2ClientCredentials {
                token_url: "https://login.example.com/token".into(),
                client_id: "app".into(),
                client_secret: secret,
                scope: Some("api".into()),
            },
        ]
    }

    #[test]
    fn saved_authentication_names_secrets_but_never_contains_them() {
        let save = |auth: AuthProvider| {
            let mut config = StreamSettings::new("https://example.com".into()).config();
            config.auth = auth;
            config.allow_insecure_http = true;
            let (stream, omitted) = StreamSettings::without_secrets(config);
            let mut profile = Profile::preset("disk").unwrap();
            profile.stream = Some(stream);
            let text = toml::to_string_pretty(&profile).unwrap();
            assert_eq!(Profile::parse(&text).unwrap(), profile);
            assert!(!text.contains("insecure"), "consent is not saved");
            (text, profile.stream.unwrap().config().auth, omitted)
        };
        for auth in providers(Secret::parse("hunter2")) {
            let needs_secret = auth.secret().is_some();
            let (text, _, omitted) = save(auth);
            assert!(!text.contains("hunter2"), "{text}");
            assert_eq!(omitted.len(), usize::from(needs_secret));
        }
        for auth in providers(Secret::parse("${PERFMON_T}")) {
            let (_, restored, omitted) = save(auth.clone());
            assert_eq!(restored, auth);
            assert!(omitted.is_empty());
        }
    }

    #[test]
    fn a_token_is_not_taken_for_the_name_of_a_variable() {
        let profile = |name: &str| {
            Profile::parse(&format!(
                "name = 'x'\n[stream]\nurl = 'https://a'\nauth_mode = 'bearer'\n\
                 token_env_var = '{name}'"
            ))
        };
        assert!(profile("PERFMON_T").is_ok());
        for bad in ["", "eyJ0.eyJ1.x-y", "${PERFMON_T}"] {
            assert!(profile(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn alerts_round_trip_but_not_the_consent_to_run_them() {
        let text = r"
name = 'x'
[collect]
max_size_mb = 5
[[counters]]
path = '\Processor(*)\% Processor Time'
[[alerts]]
counter = '\Processor(_Total)\% Processor Time'
condition = 'above'
threshold = 90
notify = true
command = 'echo'
";
        let mut profile = Profile::parse(text).unwrap();
        let collect = profile.collect.clone().unwrap();
        assert_eq!(
            (collect.format, collect.max_size_mb),
            (LogFormat::Csv, Some(5))
        );
        assert_eq!(profile.alerts[0].samples, 1);
        profile.alerts[0].trusted = true;
        let text = toml::to_string_pretty(&profile).unwrap();
        profile.alerts[0].trusted = false;
        assert_eq!(Profile::parse(&text).unwrap(), profile);
        // Nothing would ever check this one.
        let other = text.replace("% Processor Time'\ncondition", "% User Time'\ncondition");
        assert_ne!(other, text);
        assert!(Profile::parse(&other).is_err());
    }

    #[test]
    fn rejects_unusable_settings() {
        let error = |extra: &str| {
            let text = format!("name = \"x\"\n{extra}");
            Profile::parse(&text).unwrap_err().to_string()
        };
        assert!(error("interval_ms = 5").contains("interval_ms"));
        assert!(error("[graph]\ny_min = 100.0").contains("y_min"));
        assert!(error("[[counters]]\npath = '\\A\\B'\nscale = 0.0").contains("scale"));
        assert!(error("[[counters]]\npath = '\\A\\B'\ncolor = 'red'").contains("colour"));
        assert!(error("[stream]\nurl = 'http://x'\ninterval_ms = 5").contains("stream"));
        assert!(error("[collect]\nduration_sec = 0").contains("duration_sec"));
        assert!(error("intervalms = 100").contains("intervalms"));
    }
}
