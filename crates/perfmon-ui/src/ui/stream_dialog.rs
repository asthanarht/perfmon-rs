//! The Stream to URL dialog.

use std::time::Duration;

use perfmon_export::{
    AuthProvider, DEFAULT_RESOURCE, MAX_PUSH_INTERVAL, MIN_PUSH_INTERVAL, Reply, Secret,
    StreamConfig, StreamStatus, is_shareable,
};

use crate::{
    profile::AuthMode,
    ui::{
        canvas::{Align, Font},
        geometry::Rect,
        widgets::{Button, CONTROL_HEIGHT, GAP, Id, Ui, id, left_of, right_of},
    },
};

const WIDTH: f32 = 600.0;
const LABELS: f32 = 110.0;
const LINE: f32 = 20.0;
/// The least and most room for what came of a test.
const RESULT: (f32, f32) = (40.0, 84.0);
/// Rows to type into; a profile can fill more.
const MAX_HEADERS: usize = 3;
const MENU_ITEM: f32 = 24.0;
const TOKEN: &str = "${PERFMON_WEBHOOK_TOKEN}";

const MODES: [(AuthMode, &str); 5] = [
    (AuthMode::None, "None"),
    (AuthMode::Bearer, "Bearer Token"),
    (AuthMode::Header, "Custom Header / API Key"),
    (AuthMode::ManagedIdentity, "Azure Managed Identity"),
    (AuthMode::OAuth2, "OAuth2 Client Credentials"),
];

#[derive(Default)]
enum Test {
    #[default]
    None,
    Running,
    Done(Result<Reply, String>),
}

pub struct StreamDialog {
    open: bool,
    url: String,
    auth: Auth,
    /// Whether to send credentials to this URL although it is not encrypted.
    consent: bool,
    /// Names and values, with an empty row to type into while there is room.
    headers: Vec<(String, String)>,
    interval_ms: u64,
    anomalies_only: bool,
    test: Test,
}

/// What was entered for each way to authenticate.
#[derive(Default)]
struct Auth {
    mode: AuthMode,
    /// The token, header value or client secret. Kept in memory only.
    secret: String,
    /// A variable without the usual prefix that the command line named.
    trusted: Option<String>,
    header: String,
    resource: String,
    identity: String,
    token_url: String,
    client_id: String,
    scope: String,
}

/// What the streamer is doing.
pub enum Activity {
    Off,
    /// Starting or stopping.
    Changing,
    On(StreamStatus),
}

pub enum Outcome {
    Test,
    Start,
    Stop,
}

impl Default for StreamDialog {
    fn default() -> Self {
        Self {
            open: false,
            url: String::new(),
            auth: Auth::default(),
            consent: false,
            headers: vec![Default::default()],
            interval_ms: 2000,
            anomalies_only: false,
            test: Test::None,
        }
    }
}

impl StreamDialog {
    pub fn open(&mut self, ui: &mut Ui) {
        self.open = true;
        self.test = Test::None;
        ui.focus(id("stream-url"));
        ui.redraw();
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn fill(&mut self, config: StreamConfig) {
        self.url = config.url;
        self.interval_ms = config.interval.as_millis() as u64;
        self.anomalies_only = config.anomalies_only;
        self.auth = Auth::new(config.auth);
        self.consent = config.allow_insecure_http;
        self.headers = config.headers;
        self.tidy();
    }

    pub fn config(&self) -> StreamConfig {
        let filled = self.headers.iter().filter(|h| !is_blank(h));
        StreamConfig {
            url: self.url.trim().to_owned(),
            headers: filled.cloned().collect(),
            interval: Duration::from_millis(self.interval_ms),
            anomalies_only: self.anomalies_only,
            auth: self.auth.provider(),
            allow_insecure_http: self.consent,
        }
    }

    pub fn reset_test(&mut self) {
        self.test = Test::None;
    }

    pub fn testing(&mut self) {
        self.test = Test::Running;
    }

    pub fn tested(&mut self, result: Result<Reply, String>) {
        self.test = Test::Done(result);
    }

    fn tidy(&mut self) {
        if self.headers.len() < MAX_HEADERS && self.headers.last().is_none_or(|h| !is_blank(h)) {
            self.headers.push(Default::default());
        }
    }

    pub fn show(&mut self, ui: &mut Ui, activity: &Activity) -> Option<Outcome> {
        if !self.open {
            return None;
        }
        let row = CONTROL_HEIGHT + GAP;
        let rows = 3 + self.auth.rows() + self.headers.len();
        let height = 26.0 + GAP + rows as f32 * row + LINE + GAP * 3.0 + CONTROL_HEIGHT + 24.0;
        let room = ui.canvas.area().height() - 8.0 - height;
        let result = room.clamp(RESULT.0, RESULT.1);
        let inside = ui.begin_modal(WIDTH, height + result, None);
        let theme = ui.theme();
        let mut rest = inside;
        let title = rest.cut_top(26.0);
        let name = "Stream to URL";
        ui.canvas
            .text(title, name, Font::Heading, theme.text_strong, Align::Left);
        rest.cut_top(GAP);
        let mut footer = rest.cut_bottom(CONTROL_HEIGHT);
        let idle = matches!(activity, Activity::Off);

        let mut next = |ui: &mut Ui, label: &str| {
            let mut line = rest.cut_top(row).cut_top(CONTROL_HEIGHT);
            ui.label(line.cut_left(LABELS), label);
            line
        };
        let place = next(ui, "URL");
        let example = "https://example.com/ingest";
        // Consent is for one address.
        if ui.text_field(id("stream-url"), place, &mut self.url, example, idle) {
            self.consent = false;
        }
        let mut place = next(ui, "Authentication");
        let label = format!("{} ▼", self.auth.label());
        let button = Button::new(&label).enabled(idle);
        let place = left_of(&mut place, ui.button_width(&button));
        ui.menu_button(id("stream-auth"), place, &button);
        if self.auth.show(ui, &mut next, idle) {
            self.consent = false;
        }
        for (i, (name, value)) in self.headers.iter_mut().enumerate() {
            let mut place = next(ui, if i == 0 { "Other headers" } else { "" });
            let left = left_of(&mut place, 150.0);
            ui.text_field(id(("stream-name", i)), left, name, "Name", idle);
            secret(ui, id(("stream-value", i)), place, value, "Value", idle);
        }
        let mut place = next(ui, "Flush interval");
        let field = left_of(&mut place, 80.0);
        let range = MIN_PUSH_INTERVAL.as_millis() as f64..=MAX_PUSH_INTERVAL.as_millis() as f64;
        let ms = self.interval_ms as f64;
        if let Some(ms) = ui.number_field(id("stream-interval"), field, ms, range, idle) {
            self.interval_ms = ms as u64;
        }
        ui.weak(left_of(&mut place, 36.0), "ms");
        for (only, label) in [(false, "All samples"), (true, "Anomalies only")] {
            let on = self.anomalies_only == only;
            if !idle {
                if on {
                    ui.label(place, label);
                }
                continue;
            }
            let space = left_of(&mut place, ui.width(label) + 30.0);
            if ui.radio(id(("stream-send", only)), space, label, on) {
                self.anomalies_only = only;
                ui.redraw();
            }
        }
        if idle {
            let headers = self.headers.len();
            self.tidy();
            if self.headers.len() != headers {
                ui.redraw();
            }
        }
        let note = rest.cut_top(LINE);
        if self.config().exposes_credentials() {
            let text = "Send credentials over http, where anyone on the network can read them";
            if idle {
                let mut place = note;
                place.right = place.left + ui.width(text) + 30.0;
                if ui.checkbox(id("stream-consent"), place, text, &mut self.consent) {
                    self.test = Test::None;
                }
            } else {
                let text = "Anyone on the network can read the credentials, as this is http.";
                ui.canvas
                    .text(note, text, Font::Body, theme.error, Align::Left);
            }
        } else {
            let text =
                "${PERFMON_…} stands for an environment variable, to keep secrets out of profiles.";
            ui.weak(note, text);
        }
        rest.cut_top(GAP);
        ui.rule(rest.left, rest.right, rest.top);
        rest.cut_top(GAP);
        self.result(ui, rest.cut_top(result), activity);

        let mut outcome = None;
        let test = Button::new("Test URL")
            .hint("Get a token if needed, and send one sample marked as a test")
            .enabled(!matches!(self.test, Test::Running));
        let place = left_of(&mut footer, ui.button_width(&test));
        if ui.button(id("stream-test"), place, &test) {
            outcome = Some(Outcome::Test);
        }
        let button = match activity {
            Activity::Off => Button::primary("Start streaming"),
            Activity::Changing => Button::primary("Please wait…").enabled(false),
            Activity::On(_) => Button::new("Stop streaming"),
        };
        let place = right_of(&mut footer, ui.button_width(&button));
        let close = Button::new("Close");
        let left = right_of(&mut footer, ui.button_width(&close));
        let close = ui.button(id("stream-close"), left, &close);
        if ui.button(id("stream-toggle"), place, &button) {
            outcome = Some(if idle { Outcome::Start } else { Outcome::Stop });
        }
        if ui.end_modal(inside) || close {
            self.open = false;
            ui.close_popup();
            ui.clear_focus();
            ui.redraw();
        }
        self.show_menu(ui);
        outcome
    }

    /// The open list of ways to authenticate, drawn over the dialog.
    fn show_menu(&mut self, ui: &mut Ui) {
        if !ui.is_open(id("stream-auth")) {
            return;
        }
        let mut place = ui.begin_popup(210.0, MODES.len() as f32 * MENU_ITEM);
        let mut chosen = None;
        for (mode, label) in MODES {
            let item = Button::menu_item(label, mode == self.auth.mode);
            if ui.button(id(("stream-mode", mode)), place.cut_top(MENU_ITEM), &item) {
                chosen = Some(mode);
            }
        }
        ui.end_popup();
        if let Some(mode) = chosen {
            self.auth.switch(mode);
            self.test = Test::None;
            ui.close_popup();
            ui.redraw();
        }
    }

    fn result(&self, ui: &mut Ui, mut area: Rect, activity: &Activity) {
        let theme = ui.theme();
        ui.push_clip(area);
        if let Activity::On(status) = activity {
            let line = summary(status);
            ui.strong(area.cut_top(LINE), &line);
            if let (Some(error), Test::None) = (&status.last_error, &self.test) {
                let (text, color) = if status.failing {
                    (error.clone(), theme.error)
                } else {
                    (format!("Recovered from: {error}"), theme.text_weak)
                };
                ui.canvas.wrapped(area, &text, Font::Body, color);
            }
        }
        match &self.test {
            Test::None => {}
            Test::Running => ui.weak(area.cut_top(LINE), "Waiting for an answer…"),
            Test::Done(Ok(reply)) => {
                let good = reply.is_success();
                let verdict = if good { "Accepted" } else { "Refused" };
                let mut text = format!("{verdict}: HTTP {} {}", reply.status, reply.reason);
                if let Some(lifetime) = reply.token_lifetime {
                    let minutes = lifetime.as_secs().div_ceil(60);
                    text = format!("Got a token, valid for {minutes} min. {text}");
                }
                let color = if good { theme.text } else { theme.error };
                let line = area.cut_top(LINE);
                ui.canvas.text(line, &text, Font::Body, color, Align::Left);
                let words: Vec<_> = reply.body.split_whitespace().collect();
                let body: String = words.join(" ").chars().take(300).collect();
                let body = if body.is_empty() {
                    "The response was empty.".into()
                } else {
                    body
                };
                ui.canvas.wrapped(area, &body, Font::Body, theme.text_weak);
            }
            Test::Done(Err(error)) => {
                ui.canvas.wrapped(area, error, Font::Body, theme.error);
            }
        }
        ui.pop_clip();
    }
}

impl Auth {
    fn new(provider: AuthProvider) -> Self {
        let mut auth = Self {
            mode: AuthMode::of(&provider),
            resource: DEFAULT_RESOURCE.into(),
            ..Self::default()
        };
        if let Some(secret) = provider.secret() {
            auth.secret = secret.text();
            if let Secret::Variable {
                name,
                trusted: true,
            } = secret
            {
                auth.trusted = Some(name.clone());
            }
        }
        match provider {
            AuthProvider::None | AuthProvider::BearerToken { .. } => {}
            AuthProvider::CustomHeader { name, .. } => auth.header = name,
            AuthProvider::AzureManagedIdentity {
                resource,
                client_id,
            } => {
                auth.resource = resource;
                auth.identity = client_id.unwrap_or_default();
            }
            AuthProvider::OAuth2ClientCredentials {
                token_url,
                client_id,
                scope,
                ..
            } => {
                auth.token_url = token_url;
                auth.client_id = client_id;
                auth.scope = scope.unwrap_or_default();
            }
        }
        auth
    }

    fn provider(&self) -> AuthProvider {
        let mut secret = Secret::parse(&self.secret);
        if let Secret::Variable { name, trusted } = &mut secret {
            *trusted = self.trusted.as_ref() == Some(name);
        }
        let text = |text: &str| text.trim().to_owned();
        let optional = |t: &str| Some(text(t)).filter(|t| !t.is_empty());
        match self.mode {
            AuthMode::None => AuthProvider::None,
            AuthMode::Bearer => AuthProvider::BearerToken { token: secret },
            AuthMode::Header => AuthProvider::CustomHeader {
                name: text(&self.header),
                value: secret,
            },
            AuthMode::ManagedIdentity => AuthProvider::AzureManagedIdentity {
                resource: optional(&self.resource).unwrap_or_else(|| DEFAULT_RESOURCE.into()),
                client_id: optional(&self.identity),
            },
            AuthMode::OAuth2 => AuthProvider::OAuth2ClientCredentials {
                token_url: text(&self.token_url),
                client_id: text(&self.client_id),
                client_secret: secret,
                scope: optional(&self.scope),
            },
        }
    }

    fn label(&self) -> &'static str {
        let named = MODES.iter().find(|(mode, _)| *mode == self.mode);
        named.map_or("", |(_, label)| label)
    }

    /// A secret that was typed for one purpose is not sent for another.
    fn switch(&mut self, mode: AuthMode) {
        if mode != self.mode {
            self.mode = mode;
            self.secret.clear();
            if self.resource.is_empty() {
                self.resource = DEFAULT_RESOURCE.into();
            }
        }
    }

    fn rows(&self) -> usize {
        match self.mode {
            AuthMode::None => 0,
            AuthMode::Bearer | AuthMode::Header => 1,
            AuthMode::ManagedIdentity => 2,
            AuthMode::OAuth2 => 3,
        }
    }

    /// Draws the fields of the mode. Returns whether the address that gets
    /// the secret changed.
    fn show(
        &mut self,
        ui: &mut Ui,
        next: &mut impl FnMut(&mut Ui, &str) -> Rect,
        idle: bool,
    ) -> bool {
        let hidden = id("stream-secret");
        match self.mode {
            AuthMode::None => {}
            AuthMode::Bearer => {
                let place = next(ui, "Token");
                secret(ui, hidden, place, &mut self.secret, TOKEN, idle);
            }
            AuthMode::Header => {
                let mut place = next(ui, "Header");
                let left = left_of(&mut place, 150.0);
                let name = id("stream-header");
                ui.text_field(name, left, &mut self.header, "X-API-Key", idle);
                secret(ui, hidden, place, &mut self.secret, TOKEN, idle);
            }
            AuthMode::ManagedIdentity => {
                let place = next(ui, "Resource");
                let field = id("stream-resource");
                ui.text_field(field, place, &mut self.resource, DEFAULT_RESOURCE, idle);
                let place = next(ui, "Client ID");
                let example = "Only for a user-assigned identity";
                let field = id("stream-identity");
                ui.text_field(field, place, &mut self.identity, example, idle);
            }
            AuthMode::OAuth2 => {
                let place = next(ui, "Token URL");
                let example = "https://login.example.com/oauth2/token";
                let field = id("stream-token-url");
                let changed = ui.text_field(field, place, &mut self.token_url, example, idle);
                let mut place = next(ui, "Client");
                let left = left_of(&mut place, 210.0);
                let field = id("stream-client");
                ui.text_field(field, left, &mut self.client_id, "Client ID", idle);
                let example = "Secret or ${PERFMON_…}";
                secret(ui, hidden, place, &mut self.secret, example, idle);
                let place = next(ui, "Scope");
                let field = id("stream-scope");
                ui.text_field(field, place, &mut self.scope, "Optional", idle);
                return changed;
            }
        }
        false
    }
}

fn is_blank((name, value): &(String, String)) -> bool {
    name.trim().is_empty() && value.trim().is_empty()
}

/// A field that hides its text unless that only refers to a secret.
fn secret(ui: &mut Ui, id: Id, place: Rect, text: &mut String, example: &str, enabled: bool) {
    if is_shareable(text) {
        ui.text_field(id, place, text, example, enabled);
    } else {
        ui.secret_field(id, place, text, example, enabled);
    }
}

pub fn summary(status: &StreamStatus) -> String {
    let state = match (status.failing, status.last_status_code) {
        (_, Some(code)) => format!("Last status {code}"),
        (true, None) => "No answer".into(),
        (false, None) => "Nothing sent yet".into(),
    };
    let plural = if status.sent_batches == 1 { "" } else { "es" };
    format!(
        "{state}, {} batch{plural} delivered, {} dropped",
        status.sent_batches, status.dropped_batches
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_config_survives_the_form() {
        let mut config = StreamConfig {
            url: "https://example.com".into(),
            headers: vec![
                ("Authorization".into(), "Basic x".into()),
                ("X-Key".into(), "y".into()),
            ],
            interval: Duration::from_secs(5),
            anomalies_only: true,
            auth: AuthProvider::None,
            allow_insecure_http: false,
        };
        let mut dialog = StreamDialog::default();
        dialog.fill(config.clone());
        assert_eq!(dialog.config(), config);
        assert_eq!(dialog.headers.len(), 3, "one to type into");
        config.headers.clear();
        let named = |trusted| Secret::Variable {
            name: "KEY".into(),
            trusted,
        };
        for auth in [
            AuthProvider::None,
            AuthProvider::BearerToken { token: named(true) },
            AuthProvider::CustomHeader {
                name: "X-Key".into(),
                value: Secret::Typed("y".into()),
            },
            AuthProvider::AzureManagedIdentity {
                resource: "https://example.com".into(),
                client_id: Some("id".into()),
            },
            AuthProvider::OAuth2ClientCredentials {
                token_url: "https://t".into(),
                client_id: "id".into(),
                client_secret: named(false),
                scope: Some("s".into()),
            },
        ] {
            config.auth = auth;
            dialog.fill(config.clone());
            assert_eq!(dialog.config(), config);
        }
    }

    #[test]
    fn a_secret_is_not_kept_for_another_way_to_authenticate() {
        let mut auth = Auth::new(AuthProvider::BearerToken {
            token: Secret::Typed("x".into()),
        });
        auth.switch(AuthMode::Bearer);
        assert_eq!(auth.secret, "x");
        auth.switch(AuthMode::Header);
        assert_eq!(auth.secret, "");
    }
}
