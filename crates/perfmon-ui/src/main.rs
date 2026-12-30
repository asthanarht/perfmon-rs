//! perfmon-rs: a Windows performance monitor with a GUI and a headless mode.
#![deny(unsafe_code)]

mod alerting;
mod collector_set;
mod format;
mod headless;
#[allow(unsafe_code)]
mod icon;
#[allow(unsafe_code)]
mod notification;
#[allow(unsafe_code)]
mod package;
mod profile;
mod search;
mod ui;

use std::{
    error::Error,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};

use clap::{Parser, ValueEnum};
use collector_set::Store;
use perfmon_export::StreamConfig;
use perfmon_pdh::CounterPath;
use profile::{AuthMode, Profile, ProfileCounter, StreamSettings, is_variable_name};

#[derive(Clone, Copy, PartialEq, ValueEnum)]
enum Renderer {
    /// Uses the least memory
    Software,
    /// Draws on the graphics card, whose driver can add 100 MB
    Hardware,
}

#[derive(Parser)]
#[command(name = "perfmon-rs", version, about = "Windows performance monitor")]
struct Cli {
    /// Sample without opening a window, writing CSV to stdout unless --output,
    /// --serve-metrics or --push-url is given
    #[arg(long)]
    headless: bool,

    /// Profile to start with: a .toml file, or part of a preset name such as
    /// "general", "disk" or ".net"
    #[arg(short, long, value_name = "FILE|PRESET")]
    profile: Option<String>,

    /// Counter to add, such as "\Processor(*)\% Processor Time"; repeatable
    #[arg(short, long = "counter", value_name = "PATH")]
    counters: Vec<CounterPath>,

    /// Milliseconds between samples
    #[arg(short, long, value_name = "MS", value_parser = clap::value_parser!(u64).range(100..=10_000))]
    interval: Option<u64>,

    /// Serve Prometheus metrics at /metrics on this port
    #[arg(long, value_name = "PORT")]
    serve_metrics: Option<u16>,

    /// Address the metrics server listens on; 0.0.0.0 allows remote scraping
    #[arg(long, value_name = "ADDRESS", default_value_t = IpAddr::V4(Ipv4Addr::LOCALHOST))]
    bind: IpAddr,

    /// POST batches of samples as JSON to URL, or to the one in the profile
    #[arg(long, value_name = "URL", num_args = 0..=1, default_missing_value = "")]
    push_url: Option<String>,

    /// Milliseconds between batches [default: 2000]
    #[arg(long, value_name = "MS", requires = "push_url", value_parser = clap::value_parser!(u64).range(100..=60_000))]
    push_interval_ms: Option<u64>,

    /// Header to send with batches, such as
    /// "Authorization: Bearer ${PERFMON_WEBHOOK_TOKEN}"; repeatable
    #[arg(long, value_name = "NAME: VALUE", requires = "push_url", value_parser = header)]
    push_header: Vec<(String, String)>,

    /// Push only counters that are anomalous, while they are
    #[arg(long, requires = "push_url")]
    push_anomalies_only: bool,

    /// How to authenticate batches [default: what the options below imply]
    #[arg(long, value_enum, value_name = "MODE", requires = "push_url")]
    push_auth: Option<AuthMode>,

    /// Environment variable with the token, header value or client secret
    #[arg(long, value_name = "VAR", requires = "push_url", value_parser = variable)]
    push_token_env: Option<String>,

    /// Header that carries the secret, such as X-API-Key
    #[arg(long, value_name = "NAME", requires = "push_url")]
    push_header_name: Option<String>,

    /// What to request a managed identity token for
    /// [default: https://monitor.azure.com]
    #[arg(long, value_name = "URI", requires = "push_url")]
    push_mi_resource: Option<String>,

    /// Client ID of a user-assigned managed identity
    #[arg(long, value_name = "ID", requires = "push_url")]
    push_mi_client_id: Option<String>,

    /// Where to exchange OAuth2 client credentials for tokens
    #[arg(long, value_name = "URL", requires = "push_url")]
    push_oauth_token_url: Option<String>,

    /// OAuth2 client ID; its secret comes from --push-token-env
    #[arg(long, value_name = "ID", requires = "push_url")]
    push_oauth_client_id: Option<String>,

    /// OAuth2 scope to request
    #[arg(long, value_name = "SCOPE", requires = "push_url")]
    push_oauth_scope: Option<String>,

    /// Allow credentials to be sent over http to other computers, where anyone
    /// on the network can read them
    #[arg(long)]
    allow_insecure_http: bool,

    /// Stop after this many seconds
    #[arg(short, long, visible_alias = "duration-sec", value_name = "SECONDS", requires = "headless", value_parser = clap::value_parser!(u64).range(1..))]
    duration: Option<u64>,

    /// Stop before the output grows beyond this many megabytes
    #[arg(long, value_name = "MB", requires = "headless", value_parser = clap::value_parser!(u64).range(1..=1_048_576))]
    max_size_mb: Option<u64>,

    /// Record the user defined data collector set NAME to its reports folder
    #[arg(long, value_name = "NAME", requires = "headless", conflicts_with_all = ["profile", "counters", "output"])]
    collector_set: Option<String>,

    /// Write samples to a .csv or .json file
    #[arg(short, long, value_name = "FILE", requires = "headless")]
    output: Option<PathBuf>,

    /// Print available counter paths, optionally only those containing WORDS
    #[arg(long, value_name = "WORDS", num_args = 0..=1, default_missing_value = "")]
    list: Option<String>,

    /// How Direct2D draws the window
    #[arg(long, value_enum, default_value_t = Renderer::Software, conflicts_with = "headless")]
    renderer: Renderer,

    /// Log to replay in the window: .csv, .json or .blg
    #[arg(value_name = "LOG", conflicts_with = "headless")]
    log: Option<PathBuf>,

    /// The same as LOG
    #[arg(long, value_name = "FILE", conflicts_with_all = ["headless", "log"])]
    replay: Option<PathBuf>,
}

fn header(text: &str) -> Result<(String, String), String> {
    let (name, value) = text.split_once(':').ok_or("expected \"Name: value\"")?;
    Ok((name.trim().to_owned(), value.trim().to_owned()))
}

fn variable(text: &str) -> Result<String, String> {
    if is_variable_name(text) {
        Ok(text.to_owned())
    } else {
        Err("expected the name of an environment variable, not its value".into())
    }
}

impl Cli {
    /// Where to push samples. A URL given here replaces all of the profile's
    /// settings, so that its headers never reach another server.
    fn resolve_stream(&self, profile: &Profile) -> Result<Option<StreamConfig>, String> {
        let url = match self.push_url.as_deref() {
            // A collector set runs unattended, as it was defined.
            None if self.collector_set.is_some() && profile.stream.is_some() => Some(""),
            url => url,
        };
        let mut settings = match url {
            None => return Ok(None),
            Some("") => {
                let stream = profile.stream.clone();
                stream.ok_or("--push-url needs a URL, because the profile has none")?
            }
            Some(url) => StreamSettings::new(url.to_owned()),
        };
        self.change_auth(&mut settings)?;
        if settings.lacks_secret() {
            return Err(
                "name the environment variable that holds the secret with --push-token-env, \
                 or as token_env_var in the profile"
                    .into(),
            );
        }
        let mut config = settings.config();
        if self.push_token_env.is_some() {
            config.auth.trust_variable();
        }
        config.allow_insecure_http = self.allow_insecure_http;
        if let Some(ms) = self.push_interval_ms {
            config.interval = Duration::from_millis(ms);
        }
        config.anomalies_only |= self.push_anomalies_only;
        config.headers.extend(self.push_header.iter().cloned());
        config
            .resolve()
            .map_err(|e| e.replace("allow this explicitly", "add --allow-insecure-http"))?;
        Ok(Some(config))
    }

    /// Applies the options about authentication.
    fn change_auth(&self, stream: &mut StreamSettings) -> Result<(), String> {
        use AuthMode::{Bearer, Header, ManagedIdentity, OAuth2};
        let options: [(&str, &Option<String>, &[AuthMode]); 7] = [
            ("header-name", &self.push_header_name, &[Header]),
            ("mi-resource", &self.push_mi_resource, &[ManagedIdentity]),
            ("mi-client-id", &self.push_mi_client_id, &[ManagedIdentity]),
            ("oauth-token-url", &self.push_oauth_token_url, &[OAuth2]),
            ("oauth-client-id", &self.push_oauth_client_id, &[OAuth2]),
            ("oauth-scope", &self.push_oauth_scope, &[OAuth2]),
            ("token-env", &self.push_token_env, &[Bearer, Header, OAuth2]),
        ];
        let given = || options.iter().filter(|(_, value, _)| value.is_some());
        let own = Some(stream.auth_mode).filter(|mode| !mode.is_none());
        let implied = || given().next().map(|(_, _, modes)| modes[0]);
        let mode = self.push_auth.or(own).or_else(implied).unwrap_or_default();
        if let Some((name, ..)) = given().find(|(_, _, modes)| !modes.contains(&mode)) {
            let mode = mode.to_possible_value().expect("no mode is hidden");
            let mode = mode.get_name();
            return Err(format!(
                "--push-{name} does not apply to --push-auth {mode}"
            ));
        }
        if mode != stream.auth_mode {
            *stream = StreamSettings {
                interval_ms: stream.interval_ms,
                anomalies_only: stream.anomalies_only,
                headers: std::mem::take(&mut stream.headers),
                auth_mode: mode,
                ..StreamSettings::new(std::mem::take(&mut stream.url))
            };
        }
        for (value, setting) in [
            (&self.push_header_name, &mut stream.header_name),
            (&self.push_token_env, &mut stream.token_env_var),
            (
                &self.push_mi_resource,
                &mut stream.managed_identity_resource,
            ),
            (
                &self.push_mi_client_id,
                &mut stream.managed_identity_client_id,
            ),
            (&self.push_oauth_token_url, &mut stream.oauth_token_url),
            (&self.push_oauth_client_id, &mut stream.oauth_client_id),
            (&self.push_oauth_scope, &mut stream.oauth_scope),
        ] {
            if value.is_some() {
                setting.clone_from(value);
            }
        }
        Ok(())
    }

    /// The requested profile. Explicit counters replace the default preset
    /// but add to a profile that was asked for by name.
    fn resolve_profile(&self) -> Result<Profile, Box<dyn Error>> {
        let mut profile = match &self.profile {
            Some(name) if Path::new(name).extension().is_some_and(|e| e == "toml") => {
                Profile::load(Path::new(name)).map_err(|e| format!("{name}: {e}"))?
            }
            Some(name) => Profile::preset(name).ok_or_else(|| {
                let names: Vec<_> = Profile::presets().into_iter().map(|p| p.name).collect();
                format!(
                    "\"{name}\" is not a .toml file or one of the presets: {}",
                    names.join(", ")
                )
            })?,
            None => {
                let mut general = Profile::presets().swap_remove(0);
                if !self.counters.is_empty() {
                    general.name = "Custom".into();
                    general.description.clear();
                    general.counters.clear();
                }
                general
            }
        };
        let extra = self.counters.iter().cloned().map(ProfileCounter::from);
        profile.counters.extend(extra);
        if let Some(interval) = self.interval {
            profile.interval_ms = interval;
        }
        Ok(profile)
    }

    fn run(self) -> Result<(), Box<dyn Error>> {
        if let Some(filter) = &self.list {
            return headless::list(filter);
        }
        let mut profile = match &self.collector_set {
            Some(name) => Store::open()?.load(name)?,
            None => self.resolve_profile()?,
        };
        if let Some(interval) = self.interval {
            profile.interval_ms = interval;
        }
        let stream = self.resolve_stream(&profile)?;
        let metrics = self
            .serve_metrics
            .map(|port| SocketAddr::new(self.bind, port));
        if self.headless {
            // Naming a file on the command line is consent to its commands.
            for alert in &mut profile.alerts {
                alert.trusted = true;
            }
            let collect = profile.collect.clone().unwrap_or_default();
            let set = match &self.collector_set {
                Some(name) => Some(Store::open()?.begin(name, &collect)?),
                None => None,
            };
            let duration = self.duration.or(collect.duration_sec);
            let max_size = self.max_size_mb.or(collect.max_size_mb);
            return headless::run(headless::Options {
                output: self.output.or(set.as_ref().map(|run| run.output.clone())),
                set,
                duration: duration.map(Duration::from_secs),
                max_size: max_size.map(|mb| mb.saturating_mul(1 << 20)),
                profile,
                metrics,
                stream,
            });
        }
        perfmon_pdh::console::close_if_unshared();
        ui::run(ui::Options {
            profile,
            metrics,
            stream,
            bind: self.bind,
            log: self.log.or(self.replay),
            hardware: self.renderer == Renderer::Hardware,
        })
    }
}

fn main() -> ExitCode {
    match Cli::parse().run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use perfmon_export::{AuthProvider, DEFAULT_RESOURCE, Secret};

    use super::*;

    fn resolve(args: &[&str]) -> Result<Profile, Box<dyn Error>> {
        Cli::try_parse_from([&["perfmon-rs"], args].concat())?.resolve_profile()
    }

    #[test]
    fn combines_profiles_and_counters() {
        let counter = r"\Memory\Pages/sec";
        let only = resolve(&["-c", counter, "-i", "250"]).unwrap();
        assert_eq!((only.counters.len(), only.interval_ms), (1, 250));
        let presets = resolve(&["-p", "disk"]).unwrap().counters.len();
        let both = resolve(&["-p", "disk", "-c", counter]).unwrap();
        assert_eq!(both.counters.len(), presets + 1);
        assert!(resolve(&["-p", "nope"]).is_err());
        assert!(resolve(&["-i", "50"]).is_err());
        assert!(resolve(&["-c", "nonsense"]).is_err());
    }

    #[test]
    fn a_new_url_does_not_get_the_headers_of_the_profile() {
        let text = "name = 'x'\n[stream]\nurl = 'https://a'\nauth_mode = 'managed-identity'\n\
                    headers = { K = 'v' }";
        let profile = Profile::parse(text).unwrap();
        let stream = |args: &[&str]| {
            let cli = Cli::try_parse_from([&["perfmon-rs"], args].concat()).unwrap();
            cli.resolve_stream(&profile)
        };
        assert_eq!(stream(&[]), Ok(None));
        let own = stream(&["--push-url", "--push-interval-ms", "500"]);
        let own = own.unwrap().unwrap();
        assert_eq!((own.url.as_str(), own.headers.len()), ("https://a", 1));
        assert_eq!(own.interval, Duration::from_millis(500));
        let other = stream(&["--push-url", "https://b", "--push-header", "X: a:b"]);
        let other = other.unwrap().unwrap();
        assert_eq!(other.headers, [("X".to_owned(), "a:b".to_owned())]);
        assert_eq!(other.auth, AuthProvider::None);
        assert!(stream(&["--push-url", "nonsense"]).is_err());
        assert!(Cli::try_parse_from(["perfmon-rs", "--push-anomalies-only"]).is_err());
    }

    #[test]
    fn authentication_follows_from_the_options() {
        let profile = Profile::parse(
            "name = 'x'\n[stream]\nurl = 'https://a'\nauth_mode = 'header'\n\
             header_name = 'X-Key'\ntoken_env_var = 'PERFMON_NOT_SET'",
        )
        .unwrap();
        // This variable always exists, but only the user may choose it.
        let user = Secret::Variable {
            name: "USERNAME".into(),
            trusted: true,
        };
        let auth = |args: &str| {
            let args = ["perfmon-rs", "--push-url"]
                .into_iter()
                .chain(args.split(' '));
            let cli = Cli::try_parse_from(args).map_err(|e| e.to_string())?;
            Ok::<_, String>(cli.resolve_stream(&profile)?.unwrap().auth)
        };
        let error = |args: &str| auth(args).unwrap_err();
        let bearer = AuthProvider::BearerToken {
            token: user.clone(),
        };
        assert_eq!(auth("https://b --push-token-env USERNAME"), Ok(bearer));
        let header = AuthProvider::CustomHeader {
            name: "X-Key".into(),
            value: user.clone(),
        };
        // The profile's own URL keeps the profile's header.
        assert_eq!(auth("--push-token-env USERNAME"), Ok(header));
        let identity = AuthProvider::AzureManagedIdentity {
            resource: DEFAULT_RESOURCE.into(),
            client_id: Some("id".into()),
        };
        assert_eq!(
            auth("https://b --push-mi-client-id id"),
            Ok(identity.clone())
        );
        let switched = auth("--push-auth managed-identity --push-mi-client-id id");
        assert_eq!(switched, Ok(identity));
        let oauth = AuthProvider::OAuth2ClientCredentials {
            token_url: "https://t".into(),
            client_id: "id".into(),
            client_secret: user,
            scope: None,
        };
        let args = "https://b --push-oauth-token-url https://t --push-oauth-client-id id \
                    --push-token-env USERNAME";
        assert_eq!(auth(args), Ok(oauth));

        assert!(error("https://b --push-auth bearer").contains("--push-token-env"));
        assert!(
            error("https://b --push-auth bearer --push-header-name X").contains("does not apply")
        );
        assert!(error("https://b --push-token-env a.b").contains("not its value"));
        let plain = "http://b --push-token-env USERNAME";
        assert!(error(plain).contains("--allow-insecure-http"));
        assert!(auth(&format!("{plain} --allow-insecure-http")).is_ok());
    }
}
