//! One-click deploy of ticket-runner to its own DigitalOcean droplet.
//!
//! Settings live in `<app data>/ticket-runner.json` (mode 0600). The droplet's SSH key and known_hosts live in
//! `<app data>/ticket-runner/`, apart from the Fourss server's. The DigitalOcean token is the one saved for
//! Fourss in `deployment.json`: one account, one key.
//!
//! Deploy uploads `deploy/ticket-runner/{docker-compose.yml,deploy.sh}` and a generated `.env` to
//! `/opt/ticket-runner` and runs deploy.sh. HTTPS uploads `https.sh`, which puts nginx and a Let's Encrypt
//! certificate in front for `tickets.<domain>`.

use std::fs;
use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::deploy;

const FILE_NAME: &str = "ticket-runner.json";
const WORK_DIR: &str = "ticket-runner";
const IMAGE: &str = "techfa22/ticket-runner";
const REMOTE_DIR: &str = "/opt/ticket-runner";
/// The name in front of the user's domain: tickets.example.com.
pub const HOST_LABEL: &str = "tickets";
/// Postgres, the web process and the worker fit in 2 GB.
pub const DROPLET_SIZE: &str = "s-1vcpu-2gb";
const ADMIN_USERNAME: &str = "admin";
/// `host` value for a computer you already have; anything else means a DigitalOcean droplet.
pub const HOST_SERVER: &str = "server";
const COMPOSE_FILE: &str = include_str!("../../deploy/ticket-runner/docker-compose.yml");
const DEPLOY_SCRIPT: &str = include_str!("../../deploy/ticket-runner/deploy.sh");
const HTTPS_SCRIPT: &str = include_str!("../../deploy/ticket-runner/https.sh");
const UPDATE_SCRIPT: &str = include_str!("../../deploy/ticket-runner/update.sh");
pub const READY: &str = "Ticket runner is ready.";
/// GitHub pages the setup screen may open.
pub const GITHUB_OAUTH_NEW_URL: &str = "https://github.com/settings/applications/new";
pub const GITHUB_APP_NEW_URL: &str = "https://github.com/settings/apps/new";
/// Where a sending domain is added and verified.
pub const RESEND_DOMAINS_URL: &str = "https://resend.com/domains";
const RESEND_SEND_URL: &str = "https://api.resend.com/emails";
/// What ticket runner uses without EMAIL_FROM. Resend delivers it only to the Resend account's own address.
const TEST_SENDER: &str = "Ticket Runner <onboarding@resend.dev>";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct TicketRunnerConfig {
    /// "server" for a computer you already have, "" or "digitalocean" for a droplet Buho creates.
    pub host: String,
    /// The SSH user on your own computer (root, or one that can sudo without a password).
    pub ssh_user: String,
    pub region: String,
    pub droplet_id: u64,
    pub public_ip: String,
    pub ssh_public_key: String,
    pub ssh_private_key: String,
    pub ssh_key_id: String,
    pub version: String,
    pub postgres_password: String,
    pub secret_key: String,
    pub admin_password: String,
    pub github_client_id: String,
    pub github_client_secret: String,
    pub admin_github_logins: String,
    /// ALLOWED_GITHUB_LOGINS: who may sign in. Empty: anyone with a GitHub account.
    pub allowed_github_logins: String,
    pub github_app_id: String,
    pub github_app_slug: String,
    pub github_app_private_key: String,
    pub github_webhook_secret: String,
    /// RESEND_API_KEY: ticket runner emails project owners through Resend. Empty: it sends no email.
    pub resend_api_key: String,
    /// EMAIL_FROM, as a name and an address. No address: Resend's test sender.
    pub email_from_name: String,
    pub email_from_address: String,
    pub domain: String,
    pub https_ready: bool,
    pub installed: bool,
    /// The server updates itself to each newly published version (update.sh and its systemd timer).
    pub auto_update: bool,
    /// settings_fingerprint() of the GitHub settings the server last got. Empty: not known (an install from
    /// before this was kept), so an update is asked for once.
    pub applied_settings: String,
}

/// A change from the setup page. A missing field keeps the saved value; an empty string clears it.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TicketRunnerInput {
    pub region: Option<String>,
    pub github_client_id: Option<String>,
    pub github_client_secret: Option<String>,
    pub admin_github_logins: Option<String>,
    pub allowed_github_logins: Option<String>,
    pub github_app_id: Option<String>,
    pub github_app_slug: Option<String>,
    pub github_app_private_key: Option<String>,
    /// A .pem file chosen on this computer; read here, since the page cannot read files.
    pub github_app_private_key_path: Option<String>,
    pub github_webhook_secret: Option<String>,
    pub resend_api_key: Option<String>,
    pub email_from_name: Option<String>,
    pub email_from_address: Option<String>,
}

/// What the page sees. Secrets are reported as present or not, never sent back. The break-glass password is
/// the exception: it is shown so you can sign in.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TicketRunnerView {
    /// "digitalocean" or "server".
    pub host: String,
    pub ssh_user: String,
    pub has_ssh_key: bool,
    pub has_digital_ocean_token: bool,
    pub region: String,
    pub droplet_id: u64,
    pub public_ip: String,
    pub version: String,
    pub installed: bool,
    pub admin_username: String,
    pub admin_password: String,
    pub status: String,
    pub running: bool,
    pub app_url: String,
    pub domain: String,
    pub app_host: String,
    pub https_ready: bool,
    pub github_client_id: String,
    pub has_github_client_secret: bool,
    pub admin_github_logins: String,
    pub allowed_github_logins: String,
    pub github_app_id: String,
    pub github_app_slug: String,
    pub has_github_app_private_key: bool,
    pub has_github_webhook_secret: bool,
    pub has_resend_api_key: bool,
    pub email_from_name: String,
    pub email_from_address: String,
    pub oauth_callback_url: String,
    pub webhook_url: String,
    pub auto_update: bool,
    /// Installed, and the saved GitHub settings differ from what the server got: Update applies them.
    pub settings_pending: bool,
}

/// What the server says about its updates (update.sh --status).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct ServerUpdates {
    /// The version the server runs now.
    pub version: String,
    /// The update timer is on.
    pub auto_update: bool,
    /// The last automatic check: up-to-date, updated, rolled-back or failed ("" before the first).
    pub result: String,
    pub detail: String,
    /// UTC times, as 2026-12-19T15:00:00Z.
    pub checked_at: String,
    pub updated_at: String,
}

pub fn config_path(data_dir: &Path) -> PathBuf {
    data_dir.join(FILE_NAME)
}

fn work_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(WORK_DIR)
}

pub fn ensure_config(data_dir: &Path) -> Result<TicketRunnerConfig, String> {
    fs::create_dir_all(data_dir)
        .map_err(|err| format!("Could not create the app data folder: {err}"))?;
    let path = config_path(data_dir);
    if !path.is_file() {
        let config = TicketRunnerConfig::default();
        write_config(data_dir, &config)?;
        return Ok(config);
    }
    let text = fs::read_to_string(&path).map_err(|err| err.to_string())?;
    serde_json::from_str(&text).map_err(|err| format!("Ticket runner settings are unreadable: {err}"))
}

fn write_config(data_dir: &Path, config: &TicketRunnerConfig) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(config).map_err(|err| err.to_string())?;
    deploy::write_private_file(&config_path(data_dir), &bytes)
}

pub fn save_input(data_dir: &Path, input: TicketRunnerInput) -> Result<TicketRunnerConfig, String> {
    let mut config = ensure_config(data_dir)?;
    apply_input(&mut config, input)?;
    write_config(data_dir, &config)?;
    Ok(config)
}

fn apply_input(config: &mut TicketRunnerConfig, input: TicketRunnerInput) -> Result<(), String> {
    if let Some(region) = input.region {
        let region = region.trim();
        if !region.is_empty() && !deploy::valid_region(region) {
            return Err("Choose a place close to your team.".into());
        }
        config.region = region.to_string();
    }
    if let Some(value) = input.github_client_id {
        config.github_client_id = checked_name(&value, "The GitHub client ID", 100)?;
    }
    if let Some(value) = input.github_client_secret {
        config.github_client_secret = checked_secret(&value, "The GitHub client secret")?;
    }
    if let Some(value) = input.admin_github_logins {
        config.admin_github_logins = github_logins(&value)?;
    }
    if let Some(value) = input.allowed_github_logins {
        config.allowed_github_logins = github_logins(&value)?;
    }
    if let Some(value) = input.github_app_id {
        let value = value.trim();
        if !value.is_empty() && (value.len() > 20 || !value.chars().all(|c| c.is_ascii_digit())) {
            return Err("The GitHub App ID is a number, shown on the App's settings page.".into());
        }
        config.github_app_id = value.to_string();
    }
    if let Some(value) = input.github_app_slug {
        let value = value.trim().to_ascii_lowercase();
        if !value.is_empty()
            && (value.len() > 100 || !value.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
        {
            return Err("The GitHub App slug is the App's name in its URL, such as my-ticket-runner.".into());
        }
        config.github_app_slug = value;
    }
    if let Some(path) = input.github_app_private_key_path.filter(|p| !p.trim().is_empty()) {
        config.github_app_private_key = private_key(&read_pem(Path::new(path.trim()))?)?;
    } else if let Some(value) = input.github_app_private_key {
        config.github_app_private_key = private_key(&value)?;
    }
    if let Some(value) = input.github_webhook_secret {
        config.github_webhook_secret = checked_secret(&value, "The webhook secret")?;
    }
    if let Some(value) = input.resend_api_key {
        let value = checked_secret(&value, "The Resend API key")?;
        if !value.is_empty() && !value.starts_with("re_") {
            return Err("A Resend API key starts with re_. Copy it again from Resend.".into());
        }
        config.resend_api_key = value;
    }
    if let Some(value) = input.email_from_name {
        config.email_from_name = sender_name(&value)?;
    }
    if let Some(value) = input.email_from_address {
        let value = value.trim().to_ascii_lowercase();
        if !value.is_empty() && (!deploy::acceptable_email(&value) || value.contains(['\'', '"', '<', '>', ',', '\\'])) {
            return Err("Type the sending address in full, such as notify@example.com.".into());
        }
        config.email_from_address = value;
    }
    Ok(())
}

/// The name people see on the email. It goes in front of <address> and, single-quoted, into .env.
fn sender_name(value: &str) -> Result<String, String> {
    let value = value.trim();
    if value.chars().count() > 60
        || value.chars().any(|c| c.is_control() || matches!(c, '\'' | '"' | '<' | '>' | ',' | ';' | ':' | '@' | '\\' | '(' | ')' | '[' | ']'))
    {
        return Err("The sender name can only have letters, numbers, spaces, dots and dashes, up to 60.".into());
    }
    Ok(value.to_string())
}

/// EMAIL_FROM: "Name <address>". Empty without an address: ticket runner then uses Resend's test sender.
fn email_from(config: &TicketRunnerConfig) -> String {
    if config.email_from_address.is_empty() {
        return String::new();
    }
    let name = if config.email_from_name.is_empty() { "Ticket Runner" } else { &config.email_from_name };
    format!("{name} <{}>", config.email_from_address)
}

/// Sends one email with the saved key and address, from this computer. Ticket runner ignores email that fails, so
/// this is where a wrong key or an address Resend does not accept shows up.
pub fn send_test_email(data_dir: &Path, to: &str) -> Result<(), String> {
    send_email(RESEND_SEND_URL, &ensure_config(data_dir)?, to)
}

fn send_email(endpoint: &str, config: &TicketRunnerConfig, to: &str) -> Result<(), String> {
    if config.resend_api_key.is_empty() {
        return Err("Save the Resend API key first.".into());
    }
    let to = to.trim();
    if !deploy::acceptable_email(to) {
        return Err("Type the email address to send the test to.".into());
    }
    let from = match email_from(config) {
        from if from.is_empty() => TEST_SENDER.to_string(),
        from => from,
    };
    let sent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(20))
        .redirects(0)
        .build()
        .post(endpoint)
        .set("Authorization", &format!("Bearer {}", config.resend_api_key))
        .send_json(json!({
            "from": from,
            "to": [to],
            "subject": "Ticket runner test email",
            "text": "Email from ticket runner works. Buho sent this test.",
        }));
    match sent {
        Ok(response) if response.status() < 300 => Ok(()),
        Ok(response) => Err(format!("Resend did not send it (it answered {}).", response.status())),
        Err(ureq::Error::Status(code, response)) => {
            let body: Value = serde_json::from_str(&response.into_string().unwrap_or_default()).unwrap_or_default();
            let said: String = body["message"].as_str().unwrap_or_default().chars().take(300).collect();
            Err(if code == 401 || said.to_lowercase().contains("api key is invalid") {
                "Resend does not accept this API key. Create a new one and save it here.".into()
            } else if said.is_empty() {
                format!("Resend did not send it (it answered {code}).")
            } else {
                format!("Resend did not send it: {said}")
            })
        }
        Err(_) => Err("Buho could not reach Resend. Check the internet connection, then try again.".into()),
    }
}

/// Letters, digits, dot, dash and underscore; empty clears.
fn checked_name(value: &str, label: &str, max: usize) -> Result<String, String> {
    let value = value.trim();
    if value.len() > max
        || !value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    {
        return Err(format!("{label} has characters it should not have. Copy it again."));
    }
    Ok(value.to_string())
}

/// Written single-quoted into .env, so it cannot hold a quote, a space or a line break.
fn checked_secret(value: &str, label: &str) -> Result<String, String> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(String::new());
    }
    deploy::reject_secret_text(label, value)?;
    if value.contains('\'') {
        return Err(format!("{label} cannot contain a quote (')."));
    }
    Ok(value.to_string())
}

/// "alice, Bob" -> "alice,bob". GitHub logins are letters, digits and single dashes, at most 39 characters.
fn github_logins(value: &str) -> Result<String, String> {
    let mut logins = Vec::new();
    for raw in value.split(|c: char| c == ',' || c.is_whitespace()) {
        let login = raw.trim().trim_start_matches('@').to_ascii_lowercase();
        if login.is_empty() {
            continue;
        }
        let ok = login.len() <= 39
            && login.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            && !login.starts_with('-')
            && !login.ends_with('-')
            && !login.contains("--");
        if !ok {
            return Err(format!("{login} is not a GitHub login. Type logins separated by commas."));
        }
        if !logins.contains(&login) {
            logins.push(login);
        }
    }
    Ok(logins.join(","))
}

/// The App's .pem text. Stored with real newlines; written to .env with literal \n, which ticket-runner reads.
fn private_key(value: &str) -> Result<String, String> {
    let value = value.trim().replace("\r\n", "\n");
    if value.is_empty() {
        return Ok(String::new());
    }
    let looks_like_pem = value.starts_with("-----BEGIN ")
        && value.contains("PRIVATE KEY-----")
        && value.trim_end().ends_with("-----");
    if !looks_like_pem || value.len() > 10_000 || value.contains('\'') {
        return Err("Paste the whole .pem file the GitHub App gave you, from -----BEGIN to the last -----.".into());
    }
    if value
        .chars()
        .any(|c| c.is_control() && c != '\n')
    {
        return Err("The private key has characters a .pem file does not have. Paste it again.".into());
    }
    Ok(value)
}

pub fn is_own_server(config: &TicketRunnerConfig) -> bool {
    config.host == HOST_SERVER
}

fn login_user(config: &TicketRunnerConfig) -> String {
    let user = config.ssh_user.trim();
    if is_own_server(config) && !user.is_empty() {
        user.to_string()
    } else {
        "root".into()
    }
}

/// Chooses between a DigitalOcean droplet and a computer you already have.
pub fn save_host(data_dir: &Path, host: &str) -> Result<TicketRunnerConfig, String> {
    let own = match host {
        HOST_SERVER => true,
        "digitalocean" => false,
        _ => return Err("Choose DigitalOcean, or a computer you already have.".into()),
    };
    let mut config = ensure_config(data_dir)?;
    if own == is_own_server(&config) {
        return Ok(config);
    }
    if config.droplet_id != 0 {
        return Err("Remove the DigitalOcean computer first. After that, you can use a computer you already have.".into());
    }
    if is_own_server(&config) && !config.public_ip.is_empty() {
        return Err("Forget this computer first. After that, you can use DigitalOcean.".into());
    }
    // Each kind of host has its own key: Buho makes one for DigitalOcean, you bring one for your computer.
    config.ssh_private_key.clear();
    config.ssh_public_key.clear();
    config.ssh_key_id.clear();
    config.installed = false;
    config.https_ready = false;
    config.host = if own { HOST_SERVER.into() } else { String::new() };
    write_config(data_dir, &config)?;
    Ok(config)
}

/// Saves your own computer: its IP address, the SSH user and a private key file (read and kept here).
/// An empty `key_path` keeps the key already saved.
pub fn save_own_server(
    data_dir: &Path,
    ip: &str,
    user: &str,
    key_path: &Path,
) -> Result<TicketRunnerConfig, String> {
    let mut config = ensure_config(data_dir)?;
    if config.droplet_id != 0 {
        return Err("Remove the DigitalOcean computer first. After that, you can use a computer you already have.".into());
    }
    let ip = ip.trim();
    deploy::require_target_ip(ip)?;
    let user = match user.trim() {
        "" => "root",
        trimmed => trimmed,
    };
    if !deploy::valid_ssh_user(user) {
        return Err("Type the user name you use to sign in to that computer, such as root.".into());
    }
    if key_path.as_os_str().is_empty() {
        if config.ssh_private_key.is_empty() {
            return Err("Choose the private key file.".into());
        }
    } else {
        let private_key = deploy::load_private_key(key_path)?;
        config.ssh_public_key = deploy::public_from_private(&work_dir(data_dir), &private_key)?;
        config.ssh_private_key = private_key;
        config.ssh_key_id.clear();
    }
    if config.public_ip != ip {
        // Another computer: nothing is installed there yet, and its SSH identity is new.
        config.installed = false;
        config.https_ready = false;
        let _ = fs::remove_file(work_dir(data_dir).join("known_hosts"));
    }
    config.public_ip = ip.to_string();
    config.ssh_user = user.to_string();
    config.host = HOST_SERVER.into();
    write_config(data_dir, &config)?;
    Ok(config)
}

fn read_pem(path: &Path) -> Result<String, String> {
    let size = fs::metadata(path)
        .map_err(|_| "Could not open that file. Choose the .pem file again.".to_string())?
        .len();
    if size > 10_000 {
        return Err("That file is too big for a GitHub App private key. Choose the .pem file.".into());
    }
    fs::read_to_string(path).map_err(|_| "Could not read that file. Choose the .pem file again.".into())
}

pub fn save_domain(data_dir: &Path, domain: &str) -> Result<TicketRunnerConfig, String> {
    let mut config = ensure_config(data_dir)?;
    let mut domain = deploy::normalize_domain(domain)?;
    // tickets.example.com typed in full means example.com: we add tickets. ourselves.
    if let Some(rest) = domain.strip_prefix(&format!("{HOST_LABEL}.")) {
        domain = deploy::normalize_domain(rest)?;
    }
    if domain != config.domain {
        config.https_ready = false;
    }
    config.domain = domain;
    write_config(data_dir, &config)?;
    Ok(config)
}

pub fn app_host(domain: &str) -> String {
    if domain.is_empty() {
        String::new()
    } else {
        format!("{HOST_LABEL}.{domain}")
    }
}

/// The address people open, and ticket-runner's PUBLIC_URL.
pub fn public_url(config: &TicketRunnerConfig) -> String {
    if config.https_ready && !config.domain.is_empty() {
        format!("https://{}", app_host(&config.domain))
    } else if !config.public_ip.is_empty() {
        format!("http://{}:8000", config.public_ip)
    } else {
        String::new()
    }
}

/// A hash of the settings the server reads from its .env and that the page changes (GitHub sign-in, admin
/// logins, the GitHub App, email). Nothing secret is kept: only this hash.
pub fn settings_fingerprint(config: &TicketRunnerConfig) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    for value in [
        &config.github_client_id,
        &config.github_client_secret,
        &config.admin_github_logins,
        &config.allowed_github_logins,
        &config.github_app_id,
        &config.github_app_slug,
        &config.github_app_private_key,
        &config.github_webhook_secret,
    ] {
        hasher.update(value.as_bytes());
        hasher.update([0u8]);
    }
    // Only when set, so servers from before email was a setting are not asked to update for nothing.
    for (key, value) in [("resend", &config.resend_api_key), ("from", &email_from(config))] {
        if !value.is_empty() {
            hasher.update(format!("{key}={value}\0"));
        }
    }
    hasher.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

pub fn settings_pending(config: &TicketRunnerConfig) -> bool {
    config.installed && config.applied_settings != settings_fingerprint(config)
}

fn quoted(key: &str, value: &str) -> String {
    format!("{key}='{value}'\n")
}

/// The server's .env. Values are single-quoted so Compose takes them literally (no $ expansion, no # comments).
pub fn env_file(config: &TicketRunnerConfig) -> String {
    let mut out = String::new();
    out.push_str(&quoted("TICKET_RUNNER_VERSION", &config.version));
    out.push_str(&quoted("POSTGRES_PASSWORD", &config.postgres_password));
    out.push_str(&quoted("SECRET_KEY", &config.secret_key));
    out.push_str(&quoted("PUBLIC_URL", &public_url(config)));
    out.push_str(&quoted("APP_USERNAME", ADMIN_USERNAME));
    out.push_str(&quoted("APP_PASSWORD", &config.admin_password));
    if config.https_ready {
        out.push_str(&quoted("TICKET_RUNNER_BIND", "127.0.0.1:8000"));
        out.push_str(&quoted("TRUSTED_PROXIES", "127.0.0.1,::1"));
    } else {
        out.push_str(&quoted("TICKET_RUNNER_BIND", "8000"));
    }
    let optional = [
        ("GITHUB_CLIENT_ID", config.github_client_id.clone()),
        ("GITHUB_CLIENT_SECRET", config.github_client_secret.clone()),
        ("ADMIN_GITHUB_LOGINS", config.admin_github_logins.clone()),
        ("ALLOWED_GITHUB_LOGINS", config.allowed_github_logins.clone()),
        ("GITHUB_APP_ID", config.github_app_id.clone()),
        ("GITHUB_APP_SLUG", config.github_app_slug.clone()),
        ("GITHUB_APP_PRIVATE_KEY", config.github_app_private_key.replace('\n', "\\n")),
        ("GITHUB_WEBHOOK_SECRET", config.github_webhook_secret.clone()),
        ("RESEND_API_KEY", config.resend_api_key.clone()),
        ("EMAIL_FROM", email_from(config)),
    ];
    for (key, value) in optional {
        if !value.is_empty() {
            out.push_str(&quoted(key, &value));
        }
    }
    out
}

pub fn view(
    config: &TicketRunnerConfig,
    has_digital_ocean_token: bool,
    status: &str,
    running: bool,
) -> TicketRunnerView {
    let url = public_url(config);
    let installed_url = if config.installed { url.clone() } else { String::new() };
    TicketRunnerView {
        host: if is_own_server(config) { HOST_SERVER.into() } else { "digitalocean".into() },
        ssh_user: login_user(config),
        has_ssh_key: !config.ssh_private_key.is_empty(),
        has_digital_ocean_token,
        region: if config.region.is_empty() { "nyc3".into() } else { config.region.clone() },
        droplet_id: config.droplet_id,
        public_ip: config.public_ip.clone(),
        version: config.version.clone(),
        installed: config.installed,
        admin_username: ADMIN_USERNAME.into(),
        admin_password: if config.installed { config.admin_password.clone() } else { String::new() },
        status: status.to_string(),
        running,
        app_url: installed_url,
        domain: config.domain.clone(),
        app_host: app_host(&config.domain),
        https_ready: config.https_ready,
        auto_update: config.auto_update,
        github_client_id: config.github_client_id.clone(),
        has_github_client_secret: !config.github_client_secret.is_empty(),
        admin_github_logins: config.admin_github_logins.clone(),
        allowed_github_logins: config.allowed_github_logins.clone(),
        github_app_id: config.github_app_id.clone(),
        github_app_slug: config.github_app_slug.clone(),
        has_github_app_private_key: !config.github_app_private_key.is_empty(),
        has_github_webhook_secret: !config.github_webhook_secret.is_empty(),
        has_resend_api_key: !config.resend_api_key.is_empty(),
        email_from_name: config.email_from_name.clone(),
        email_from_address: config.email_from_address.clone(),
        oauth_callback_url: if url.is_empty() {
            String::new()
        } else {
            format!("{url}/api/auth/github/callback")
        },
        webhook_url: if url.is_empty() { String::new() } else { format!("{url}/api/github/webhook") },
        settings_pending: settings_pending(config),
    }
}

fn digital_ocean_token(data_dir: &Path) -> Result<String, String> {
    let token = deploy::ensure_config(data_dir)?.digital_ocean_token;
    if token.trim().is_empty() {
        Err("Save your DigitalOcean key first.".into())
    } else {
        Ok(token)
    }
}

pub fn has_digital_ocean_token(data_dir: &Path) -> bool {
    digital_ocean_token(data_dir).is_ok()
}

struct Remote {
    key: PathBuf,
    known_hosts: PathBuf,
    user: String,
    ip: String,
}

impl Remote {
    fn open(data_dir: &Path, config: &TicketRunnerConfig) -> Result<Self, String> {
        deploy::require_ip(&config.public_ip)?;
        let dir = work_dir(data_dir);
        let key = deploy::write_private_key(&dir, &config.ssh_private_key)?;
        Ok(Remote {
            key,
            known_hosts: dir.join("known_hosts"),
            user: login_user(config),
            ip: config.public_ip.clone(),
        })
    }

    fn run(&self, command: &str) -> Result<(), String> {
        // A user other than root runs it through `sudo -n`.
        deploy::ssh_run(&self.key, &self.known_hosts, &self.user, &self.ip, command)
    }

    fn read(&self, command: &str) -> Result<String, String> {
        deploy::ssh_read(&self.key, &self.known_hosts, &self.user, &self.ip, command)
    }

    fn place(&self, local: &Path, name: &str, mode: &str) -> Result<(), String> {
        deploy::place_file(
            &self.key,
            &self.known_hosts,
            &self.user,
            &self.ip,
            local,
            &format!("{REMOTE_DIR}/{name}"),
            mode,
        )
    }

    /// Writes `contents` to a private local file in the work folder and places it on the server.
    fn upload(&self, data_dir: &Path, name: &str, contents: &str, mode: &str) -> Result<(), String> {
        let local = work_dir(data_dir).join(name);
        deploy::write_private_file(&local, contents.as_bytes())?;
        self.place(&local, name, mode)
    }
}

pub fn provision(data_dir: &Path, report: &mut dyn FnMut(String)) -> Result<TicketRunnerConfig, String> {
    let mut config = ensure_config(data_dir)?;
    let own_server = is_own_server(&config);
    if own_server && (config.public_ip.is_empty() || config.ssh_private_key.is_empty()) {
        return Err("Save your computer's IP address, user name and private key first.".into());
    }
    let token = if own_server { String::new() } else { digital_ocean_token(data_dir)? };
    fs::create_dir_all(work_dir(data_dir)).map_err(|err| err.to_string())?;

    report("Finding the newest ticket runner.".into());
    config.version = deploy::highest_published(IMAGE)?;
    if config.region.is_empty() {
        config.region = deploy::ensure_config(data_dir)?.region;
    }
    if config.postgres_password.is_empty() {
        // URL-safe: it becomes part of DATABASE_URL.
        config.postgres_password = deploy::random_token(32);
    }
    if config.secret_key.is_empty() {
        config.secret_key = deploy::random_token(48);
    }
    if config.admin_password.is_empty() {
        config.admin_password = deploy::random_token(20);
    }
    write_config(data_dir, &config)?;

    if !own_server {
        create_droplet(data_dir, &token, &mut config, report)?;
    }

    let remote = Remote::open(data_dir, &config)?;
    report("Waiting for the computer to accept a sign-in.".into());
    deploy::wait_for_ssh(&remote.ip)?;
    if own_server {
        if !config.installed {
            // Never take over a computer that already serves something on these ports: https.sh would replace
            // its nginx setup. A folder from an earlier Buho attempt means the ports are ours.
            remote.run(PORT_CHECK)?;
        }
    } else {
        let _ = remote.run("cloud-init status --wait || true");
    }

    report("Installing ticket runner. This takes a few minutes.".into());
    remote.upload(data_dir, "docker-compose.yml", COMPOSE_FILE, "644")?;
    remote.upload(data_dir, "deploy.sh", DEPLOY_SCRIPT, "755")?;
    remote.upload(data_dir, ".env", &env_file(&config), "600")?;
    remote.run(&format!("bash {REMOTE_DIR}/deploy.sh"))?;
    config.installed = true;
    config.applied_settings = settings_fingerprint(&config);
    write_config(data_dir, &config)?;
    // Keep the updater current; a reinstall keeps auto-update on if it was.
    remote.upload(data_dir, "update.sh", UPDATE_SCRIPT, "755")?;
    if config.auto_update {
        remote.run(&format!("bash {REMOTE_DIR}/update.sh --install"))?;
    }

    if config.https_ready {
        report("Checking that your domain still points at the computer.".into());
        if let Err(err) = apply_https(data_dir, &config, &remote, report) {
            config.https_ready = false;
            write_config(data_dir, &config)?;
            // Back to plain HTTP: write the http .env and restart, so PUBLIC_URL matches what works.
            remote.upload(data_dir, ".env", &env_file(&config), "600")?;
            let _ = remote.run(&format!("bash {REMOTE_DIR}/deploy.sh"));
            return Err(err);
        }
    }
    Ok(config)
}

/// Turns the server's auto-update on or off. Needs ticket runner installed.
pub fn set_auto_update(data_dir: &Path, enabled: bool) -> Result<ServerUpdates, String> {
    let mut config = ensure_config(data_dir)?;
    if !config.installed {
        return Err("Install ticket runner first.".into());
    }
    let remote = Remote::open(data_dir, &config)?;
    remote.upload(data_dir, "update.sh", UPDATE_SCRIPT, "755")?;
    let flag = if enabled { "--install" } else { "--remove" };
    remote.run(&format!("bash {REMOTE_DIR}/update.sh {flag}"))?;
    config.auto_update = enabled;
    write_config(data_dir, &config)?;
    server_updates_with(data_dir, &mut config, &remote)
}

/// Reads the running version and the last automatic update from the server, and keeps the saved version and
/// auto-update setting in step with what the server says.
pub fn server_updates(data_dir: &Path) -> Result<ServerUpdates, String> {
    let mut config = ensure_config(data_dir)?;
    if !config.installed {
        return Ok(ServerUpdates::default());
    }
    let remote = Remote::open(data_dir, &config)?;
    // Installs from before auto-update have no update.sh yet.
    remote.upload(data_dir, "update.sh", UPDATE_SCRIPT, "755")?;
    server_updates_with(data_dir, &mut config, &remote)
}

fn server_updates_with(
    data_dir: &Path,
    config: &mut TicketRunnerConfig,
    remote: &Remote,
) -> Result<ServerUpdates, String> {
    let printed = remote.read(&format!("bash {REMOTE_DIR}/update.sh --status"))?;
    let status = parse_server_updates(&printed)?;
    if (!status.version.is_empty() && status.version != config.version) || status.auto_update != config.auto_update {
        if !status.version.is_empty() {
            config.version = status.version.clone();
        }
        config.auto_update = status.auto_update;
        write_config(data_dir, config)?;
    }
    Ok(status)
}

/// The last line that is a JSON object: apt or sudo may print other lines first.
fn parse_server_updates(printed: &str) -> Result<ServerUpdates, String> {
    printed
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| line.starts_with('{'))
        .and_then(|line| serde_json::from_str(line).ok())
        .ok_or_else(|| "The server did not say which version it runs.".to_string())
}

/// Fails with "port-busy" when something other than an earlier Buho install listens on 80, 443 or 8000.
/// How many log lines one "load" brings.
const LOG_PAGE: usize = 200;
/// Longest log line shown; the rest of it is cut.
const LOG_LINE_MAX: usize = 4000;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ServerLogLine {
    /// Docker's own time for the line, in UTC with nanoseconds.
    pub time: String,
    /// web, worker or db.
    pub source: String,
    pub text: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerLogs {
    /// Oldest first.
    pub lines: Vec<ServerLogLine>,
    pub has_more: bool,
}

/// One page of the server's logs. `before` is the time of the oldest line already shown ("" for the newest
/// page) and `seen` is how many shown lines carry exactly that time, so a page never repeats or loses a line
/// however many lines the server wrote in between.
pub fn server_logs(data_dir: &Path, source: &str, before: &str, seen: usize) -> Result<ServerLogs, String> {
    let config = ensure_config(data_dir)?;
    let command = logs_command(source, before, seen)?;
    let printed = Remote::open(data_dir, &config)?.read(&command)?;
    Ok(parse_logs(&printed, &config, seen))
}

fn logs_command(source: &str, before: &str, seen: usize) -> Result<String, String> {
    let services = match source {
        "all" => "web worker db",
        "web" | "worker" | "db" => source,
        _ => return Err("Choose which logs to show.".into()),
    };
    // `before` goes into a shell command: only what a timestamp is made of.
    if before.len() > 40 || !before.chars().all(|c| c.is_ascii_digit() || "-:.TZ".contains(c)) {
        return Err("That is not a log time.".into());
    }
    // One more than a page, to know whether there is more.
    let wanted = LOG_PAGE + 1 + if before.is_empty() { 0 } else { seen };
    // Older pages read the whole log on the server and send only the page: `docker logs --tail` counts from the
    // newest line, before --until is applied.
    let tail = if before.is_empty() { format!("--tail {wanted} ") } else { String::new() };
    Ok(format!(
        "docker ps -q >/dev/null || exit 1; export LC_ALL=C; for s in {services}; do \
         for id in $(docker ps -aq --filter label=com.docker.compose.project=ticket-runner --filter label=com.docker.compose.service=$s); do \
         docker logs --timestamps {tail}$id 2>&1 | awk -v s=$s -v t={before} '(t == \"\" || $1 <= t) {{ print s, $0 }}' | tail -n {wanted}; \
         done; done | sort -s -k2,2 | tail -n {wanted}"
    ))
}

fn parse_logs(printed: &str, config: &TicketRunnerConfig, seen: usize) -> ServerLogs {
    let secrets = log_secrets(config);
    let mut lines: Vec<ServerLogLine> = printed
        .split('\n')
        .filter_map(|line| {
            let (source, rest) = line.split_once(' ')?;
            let (time, text) = rest.split_once(' ').unwrap_or((rest, ""));
            if !matches!(source, "web" | "worker" | "db") || !time.ends_with('Z') || !time.starts_with("20") {
                return None;
            }
            let mut text = text.trim_end_matches('\r').to_string();
            for secret in &secrets {
                text = text.replace(secret.as_str(), "[hidden]");
            }
            if text.chars().count() > LOG_LINE_MAX {
                text = text.chars().take(LOG_LINE_MAX).collect::<String>() + "…";
            }
            Some(ServerLogLine { time: time.into(), source: source.into(), text })
        })
        .collect();
    lines.truncate(lines.len().saturating_sub(seen));
    let has_more = lines.len() > LOG_PAGE;
    lines.drain(..lines.len().saturating_sub(LOG_PAGE));
    ServerLogs { lines, has_more }
}

/// The saved secrets, so a log line that prints one does not bring it to the page.
fn log_secrets(config: &TicketRunnerConfig) -> Vec<String> {
    [
        &config.postgres_password,
        &config.secret_key,
        &config.admin_password,
        &config.github_client_secret,
        &config.github_app_private_key,
        &config.github_webhook_secret,
        &config.resend_api_key,
    ]
    .iter()
    .flat_map(|value| value.lines())
    .map(str::trim)
    .filter(|line| line.len() >= 8 && !line.starts_with("-----"))
    .map(String::from)
    .collect()
}

const PORT_CHECK: &str = "if [ ! -f /opt/ticket-runner/.env ] && ss -ltnH 2>/dev/null | awk '{print $4}' | grep -Eq '[:.](80|443|8000)$'; then echo port-busy; exit 1; fi";

/// Makes the SSH key, registers it with DigitalOcean and creates the droplet, as far as each is not done yet.
fn create_droplet(
    data_dir: &Path,
    token: &str,
    config: &mut TicketRunnerConfig,
    report: &mut dyn FnMut(String),
) -> Result<(), String> {
    if config.ssh_private_key.is_empty() || config.ssh_public_key.is_empty() {
        report(deploy::working_message());
        let (private_key, public_key) =
            deploy::generate_ssh_keypair(&work_dir(data_dir), "buho-ticket-runner")?;
        config.ssh_private_key = private_key;
        config.ssh_public_key = public_key;
        config.ssh_key_id.clear();
        write_config(data_dir, &config)?;
    }
    if config.ssh_key_id.is_empty() {
        report(deploy::working_message());
        let created = deploy::do_request(
            token,
            "POST",
            "/account/keys",
            Some(json!({ "name": "buho-ticket-runner", "public_key": config.ssh_public_key })),
        )?;
        config.ssh_key_id = created
            .pointer("/ssh_key/id")
            .and_then(Value::as_u64)
            .map(|id| id.to_string())
            .ok_or_else(|| "DigitalOcean did not finish saving the key. Try again.".to_string())?;
        write_config(data_dir, &config)?;
    }
    if config.droplet_id == 0 || config.public_ip.is_empty() {
        if config.droplet_id == 0 {
            report("Creating a computer for ticket runner.".into());
            let key_id: u64 = config
                .ssh_key_id
                .parse()
                .map_err(|_| "The saved SSH key id is not a number.".to_string())?;
            let created = deploy::do_request(
                token,
                "POST",
                "/droplets",
                Some(json!({
                    "name": "ticket-runner",
                    "region": config.region,
                    "size": DROPLET_SIZE,
                    "image": "ubuntu-24-04-x64",
                    "ssh_keys": [key_id],
                    "tags": ["ticket-runner"],
                })),
            )?;
            config.droplet_id = created
                .pointer("/droplet/id")
                .and_then(Value::as_u64)
                .ok_or_else(|| "DigitalOcean did not finish creating the computer. Try again.".to_string())?;
            // A new computer has a new SSH identity.
            let _ = fs::remove_file(work_dir(data_dir).join("known_hosts"));
            write_config(data_dir, &config)?;
        }
        report("Waiting for the computer to come online.".into());
        config.public_ip = deploy::wait_for_droplet_ip(token, config.droplet_id)?;
        write_config(data_dir, config)?;
    }
    Ok(())
}

pub fn install_https(data_dir: &Path, report: &mut dyn FnMut(String)) -> Result<TicketRunnerConfig, String> {
    let mut config = ensure_config(data_dir)?;
    if !config.installed || config.ssh_private_key.is_empty() {
        return Err("Create ticket runner before you add a domain.".into());
    }
    deploy::normalize_domain(&config.domain)?;
    let remote = Remote::open(data_dir, &config)?;
    report("Checking that your domain points at the computer.".into());
    apply_https(data_dir, &config, &remote, report)?;
    config.https_ready = true;
    write_config(data_dir, &config)?;
    Ok(config)
}

fn apply_https(
    data_dir: &Path,
    config: &TicketRunnerConfig,
    remote: &Remote,
    report: &mut dyn FnMut(String),
) -> Result<(), String> {
    let host = app_host(&config.domain);
    if !deploy::host_points_at(&host, &config.public_ip) {
        return Err(format!(
            "{host} does not point at {} yet. Wait a few minutes, then try again.",
            config.public_ip
        ));
    }
    report("Checking that ports 80 and 443 are open.".into());
    let blocked: Vec<u16> = [80, 443]
        .into_iter()
        .filter(|port| port_blocked(&config.public_ip, *port))
        .collect();
    if !blocked.is_empty() {
        return Err(blocked_ports_message(&blocked));
    }
    report("Getting a certificate from Let's Encrypt. This takes a minute or two.".into());
    remote.upload(data_dir, "https.sh", HTTPS_SCRIPT, "755")?;
    // Let's Encrypt's expiry notices go to the Fourss sign-in email when there is one.
    let email = deploy::ensure_config(data_dir)
        .map(|fourss| fourss.admin_email)
        .unwrap_or_default();
    remote.run(&format!(
        "APP_HOST={} PUBLIC_IP={} CERT_EMAIL={} bash {REMOTE_DIR}/https.sh",
        deploy::shell_quote(&host),
        deploy::shell_quote(&config.public_ip),
        deploy::shell_quote(email.trim()),
    ))
}

/// One line of the "what is still missing" list under the domain.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DomainCheck {
    pub ok: bool,
    pub label: String,
    /// What to do when not ok; empty when ok.
    pub fix: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DomainChecks {
    pub checks: Vec<DomainCheck>,
    /// Everything is in place: HTTPS can be turned on.
    pub ready: bool,
}

/// Checks from this computer what HTTPS needs: the A record, and ports 80 and 443 open to the internet.
/// Runs the three checks side by side; a blocked port takes up to ten seconds to tell.
pub fn domain_checks(data_dir: &Path) -> Result<DomainChecks, String> {
    let config = ensure_config(data_dir)?;
    if config.domain.is_empty() || config.public_ip.is_empty() {
        return Ok(DomainChecks { checks: Vec::new(), ready: false });
    }
    let host = app_host(&config.domain);
    let ip = config.public_ip.clone();
    let ports: Vec<_> = [80u16, 443]
        .into_iter()
        .map(|port| {
            let ip = ip.clone();
            (port, std::thread::spawn(move || port_blocked(&ip, port)))
        })
        .collect();
    let found = resolve_ips(&host);
    let mut checks = vec![dns_check(&host, &config.domain, &ip, &found)];
    for (port, handle) in ports {
        let blocked = handle.join().unwrap_or(true);
        checks.push(port_check(port, blocked));
    }
    let ready = checks.iter().all(|check| check.ok);
    Ok(DomainChecks { checks, ready })
}

fn resolve_ips(host: &str) -> Vec<String> {
    use std::net::ToSocketAddrs;
    let mut ips: Vec<String> = (host, 443)
        .to_socket_addrs()
        .map(|addrs| addrs.map(|addr| addr.ip().to_string()).collect())
        .unwrap_or_default();
    ips.sort();
    ips.dedup();
    ips
}

fn dns_check(host: &str, domain: &str, ip: &str, found: &[String]) -> DomainCheck {
    let label = format!("{host} points at {ip}");
    let fix = if found.iter().any(|f| f == ip) {
        String::new()
    } else if found.is_empty() {
        format!(
            "Add an A record where you manage {domain}: name {HOST_LABEL}, value {ip}. \
             A new record can take a few minutes to show up."
        )
    } else {
        format!(
            "{host} points at {} now. Change its A record to {ip}, and remove any other A or AAAA \
             record for {HOST_LABEL}.",
            found.join(", ")
        )
    };
    DomainCheck { ok: fix.is_empty(), label, fix }
}

fn port_check(port: u16, blocked: bool) -> DomainCheck {
    let name = if port == 443 { "HTTPS" } else { "HTTP" };
    DomainCheck {
        ok: !blocked,
        label: format!("Port {port} ({name}) is open to the internet"),
        fix: if blocked {
            format!(
                "Allow incoming TCP on port {port} from anywhere in your provider's firewall. On AWS that \
                 is the instance's security group: add an inbound rule for {name}."
            )
        } else {
            String::new()
        },
    }
}

/// True when a firewall in front of the computer drops connections to the port. A refused
/// connection means the port is reachable and only nothing listens yet, which is fine before setup.
fn port_blocked(ip: &str, port: u16) -> bool {
    let Ok(address) = format!("{ip}:{port}").parse::<SocketAddr>() else {
        return false;
    };
    // Two tries, so one lost packet does not count as a firewall.
    (0..2).all(|_| match TcpStream::connect_timeout(&address, Duration::from_secs(5)) {
        Ok(_) => false,
        Err(err) => err.kind() != ErrorKind::ConnectionRefused,
    })
}

fn blocked_ports_message(ports: &[u16]) -> String {
    let list = ports.iter().map(u16::to_string).collect::<Vec<_>>().join(" and ");
    let noun = if ports.len() == 1 { "port" } else { "ports" };
    format!(
        "The firewall in front of your computer blocks {noun} {list}. Allow incoming TCP on ports 80 and 443 \
         from anywhere (on AWS: the instance's security group, inbound rules HTTP and HTTPS; on other hosts: \
         the cloud firewall), then choose The row is in place again."
    )
}

/// Deletes the droplet. The settings, passwords and GitHub values stay, so Deploy makes a fresh one.
pub fn delete_server(data_dir: &Path) -> Result<TicketRunnerConfig, String> {
    let mut config = ensure_config(data_dir)?;
    if is_own_server(&config) {
        return forget_own_server(data_dir, config);
    }
    if config.droplet_id != 0 {
        let token = digital_ocean_token(data_dir)?;
        let path = format!("/droplets/{}", config.droplet_id);
        match deploy::do_request(&token, "DELETE", &path, None) {
            Ok(_) => {}
            Err(err) if err.contains("404") => {}
            Err(err) => return Err(err),
        }
    }
    config.droplet_id = 0;
    config.public_ip.clear();
    config.installed = false;
    config.https_ready = false;
    // The new computer starts with an empty database: keep nothing that belonged to the old one.
    config.postgres_password.clear();
    let _ = fs::remove_file(work_dir(data_dir).join("known_hosts"));
    write_config(data_dir, &config)?;
    Ok(config)
}

/// Forgets your own computer without touching it: ticket runner keeps running there until you stop it.
/// The database password and secret key stay saved, so adding the same computer again finds its data.
fn forget_own_server(data_dir: &Path, mut config: TicketRunnerConfig) -> Result<TicketRunnerConfig, String> {
    config.public_ip.clear();
    config.ssh_private_key.clear();
    config.ssh_public_key.clear();
    config.installed = false;
    config.https_ready = false;
    let _ = fs::remove_file(work_dir(data_dir).join("known_hosts"));
    let _ = fs::remove_file(work_dir(data_dir).join("ssh").join("id_ed25519"));
    write_config(data_dir, &config)?;
    Ok(config)
}

/// User-facing text for a failed deploy or HTTPS step.
pub fn plain_failure(message: &str) -> String {
    let lower = message.to_lowercase();
    if lower.contains("https-not-answering") {
        return "HTTPS is set up on the computer, but it does not answer. Check that nothing else on it uses port 443, then try again.".into();
    }
    if lower.contains("https-setup") {
        return "We could not secure the domain. Check that the name points at this computer, then try again."
            .into();
    }
    if lower.contains("port-busy") {
        return "Something else on that computer already uses port 80, 443 or 8000. Use a computer that does not run a website, or free those ports, then try again.".into();
    }
    if lower.contains("sudo") && lower.contains("password") {
        return "That user cannot run sudo without a password. Sign in as root, or allow that user to use sudo without a password.".into();
    }
    if lower.contains("did not answer on port 8000") {
        return "Ticket runner did not start. Wait a moment, then choose Deploy again.".into();
    }
    deploy::plain_failure(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installed() -> TicketRunnerConfig {
        TicketRunnerConfig {
            public_ip: "203.0.113.20".into(),
            version: "0.1.3".into(),
            postgres_password: "pg".into(),
            secret_key: "sk".into(),
            admin_password: "pw".into(),
            installed: true,
            ..Default::default()
        }
    }

    #[test]
    fn log_pages_do_not_repeat_or_lose_lines() {
        let line = |n: usize| format!("web 2026-12-24T10:00:00.{:09}Z line {n}\n", n / 2);
        let newest: String = (100..301).map(line).collect();
        let page = parse_logs(&newest, &installed(), 0);
        assert!(page.has_more && page.lines.len() == 200);
        assert_eq!(page.lines[0].text, "line 101");
        // Line 100 has the same time as line 101, which is already shown.
        let older: String = (0..102).map(line).collect();
        let page = parse_logs(&older, &installed(), 1);
        assert!(!page.has_more);
        assert_eq!((page.lines.len(), page.lines[100].text.as_str()), (101, "line 100"));
        assert!(parse_logs("", &installed(), 0).lines.is_empty());
    }

    #[test]
    fn logs_hide_saved_secrets() {
        let mut config = installed();
        config.postgres_password = "long-db-password".into();
        let page = parse_logs("db 2026-12-24T10:00:00.1Z url=x:long-db-password@db\nnoise\n", &config, 0);
        assert_eq!(page.lines.len(), 1);
        assert_eq!(page.lines[0].text, "url=x:[hidden]@db");
    }

    #[test]
    fn the_logs_command_takes_only_known_values() {
        assert!(logs_command("web; reboot", "", 0).is_err());
        assert!(logs_command("web", "2026$(reboot)", 0).is_err());
        assert!(logs_command("all", "", 0).unwrap().contains("--tail 201 "));
        let older = logs_command("db", "2026-12-24T10:00:00.000000001Z", 3).unwrap();
        assert!(older.contains("tail -n 204") && !older.contains("--tail"));
    }

    #[test]
    fn env_file_uses_the_ip_until_https_is_ready() {
        let env = env_file(&installed());
        assert!(env.contains("PUBLIC_URL='http://203.0.113.20:8000'\n"));
        assert!(env.contains("TICKET_RUNNER_BIND='8000'\n"));
        assert!(env.contains("TICKET_RUNNER_VERSION='0.1.3'\n"));
        assert!(env.contains("APP_USERNAME='admin'\nAPP_PASSWORD='pw'\n"));
        assert!(!env.contains("TRUSTED_PROXIES"));
        assert!(!env.contains("GITHUB_"));
    }

    #[test]
    fn env_file_switches_to_https_and_localhost() {
        let mut config = installed();
        config.domain = "example.com".into();
        config.https_ready = true;
        let env = env_file(&config);
        assert!(env.contains("PUBLIC_URL='https://tickets.example.com'\n"));
        assert!(env.contains("TICKET_RUNNER_BIND='127.0.0.1:8000'\n"));
        assert!(env.contains("TRUSTED_PROXIES='127.0.0.1,::1'\n"));
    }

    #[test]
    fn env_file_writes_the_private_key_on_one_line() {
        let mut config = installed();
        config.github_app_private_key =
            "-----BEGIN RSA PRIVATE KEY-----\nabc\ndef\n-----END RSA PRIVATE KEY-----".into();
        let env = env_file(&config);
        assert!(env.contains(
            "GITHUB_APP_PRIVATE_KEY='-----BEGIN RSA PRIVATE KEY-----\\nabc\\ndef\\n-----END RSA PRIVATE KEY-----'\n"
        ));
        assert_eq!(env.lines().filter(|l| l.starts_with("GITHUB_APP_PRIVATE_KEY")).count(), 1);
    }

    #[test]
    fn input_keeps_missing_fields_and_clears_empty_ones() {
        let mut config = TicketRunnerConfig {
            github_client_id: "Iv1.abc".into(),
            github_client_secret: "secret".into(),
            ..Default::default()
        };
        apply_input(
            &mut config,
            TicketRunnerInput { github_client_secret: Some(String::new()), ..Default::default() },
        )
        .unwrap();
        assert_eq!(config.github_client_id, "Iv1.abc");
        assert_eq!(config.github_client_secret, "");
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("buho-tr-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn own_server_uses_its_user_and_needs_no_digital_ocean() {
        let mut config = installed();
        config.droplet_id = 0;
        config.host = HOST_SERVER.into();
        config.ssh_user = "deploy".into();
        config.ssh_private_key = "key".into();
        let shown = view(&config, false, "", false);
        assert_eq!(shown.host, "server");
        assert_eq!(shown.ssh_user, "deploy");
        assert!(shown.has_ssh_key);
        assert_eq!(login_user(&config), "deploy");
        config.host.clear();
        assert_eq!(login_user(&config), "root", "a droplet is always reached as root");
    }

    #[test]
    fn switching_hosts_is_refused_while_a_server_is_in_use() {
        let dir = temp_dir("host");
        let mut config = installed();
        config.host = HOST_SERVER.into();
        write_config(&dir, &config).unwrap();
        assert!(save_host(&dir, "digitalocean").unwrap_err().contains("Forget this computer"));
        config.host.clear();
        config.droplet_id = 5;
        write_config(&dir, &config).unwrap();
        assert!(save_host(&dir, HOST_SERVER).unwrap_err().contains("Remove the DigitalOcean computer"));
        assert!(save_host(&dir, "elsewhere").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn switching_hosts_drops_the_other_hosts_key() {
        let dir = temp_dir("switch");
        let mut config = TicketRunnerConfig {
            ssh_private_key: "droplet key".into(),
            ssh_key_id: "7".into(),
            ..Default::default()
        };
        write_config(&dir, &config).unwrap();
        config = save_host(&dir, HOST_SERVER).unwrap();
        assert!(is_own_server(&config));
        assert!(config.ssh_private_key.is_empty() && config.ssh_key_id.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn own_server_checks_the_address_user_and_key() {
        let dir = temp_dir("own");
        assert!(save_own_server(&dir, "not-an-ip", "root", Path::new("")).is_err());
        assert!(save_own_server(&dir, "203.0.113.9", "bad user!", Path::new("")).is_err());
        let missing_key = save_own_server(&dir, "203.0.113.9", "root", Path::new("")).unwrap_err();
        assert!(missing_key.contains("private key"));
        let public = dir.join("id.pub");
        std::fs::write(&public, "ssh-ed25519 AAAA test").unwrap();
        assert!(save_own_server(&dir, "203.0.113.9", "root", &public).unwrap_err().contains("PRIVATE KEY"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn own_server_with_a_real_key_is_saved_and_forgotten() {
        let dir = temp_dir("real");
        let key = dir.join("id_test");
        let made = std::process::Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-f"])
            .arg(&key)
            .status();
        if !matches!(made, Ok(status) if status.success()) {
            return; // no ssh-keygen here
        }
        let config = save_own_server(&dir, "203.0.113.9", "", &key).unwrap();
        assert_eq!(config.ssh_user, "root");
        assert!(config.ssh_public_key.starts_with("ssh-ed25519 "));
        let mut config = config;
        config.installed = true;
        config.postgres_password = "kept".into();
        write_config(&dir, &config).unwrap();
        let forgotten = delete_server(&dir).unwrap();
        assert!(forgotten.public_ip.is_empty() && forgotten.ssh_private_key.is_empty() && !forgotten.installed);
        assert_eq!(forgotten.postgres_password, "kept", "the database on that computer still uses it");
        assert!(is_own_server(&forgotten));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn private_key_can_come_from_a_file() {
        let path = std::env::temp_dir().join(format!("buho-tr-key-{}.pem", std::process::id()));
        std::fs::write(&path, "-----BEGIN RSA PRIVATE KEY-----\nabc\n-----END RSA PRIVATE KEY-----\n").unwrap();
        let mut config = TicketRunnerConfig::default();
        apply_input(
            &mut config,
            TicketRunnerInput {
                github_app_private_key_path: Some(path.display().to_string()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(config.github_app_private_key, "-----BEGIN RSA PRIVATE KEY-----\nabc\n-----END RSA PRIVATE KEY-----");
        let _ = std::fs::remove_file(&path);
        let missing = TicketRunnerInput {
            github_app_private_key_path: Some("/no/such/file.pem".into()),
            ..Default::default()
        };
        assert!(apply_input(&mut config, missing).is_err());
    }

    #[test]
    fn logins_are_normalised_and_checked() {
        assert_eq!(github_logins(" @Alice, bob  alice").unwrap(), "alice,bob");
        assert!(github_logins("not a/login").is_err());
        assert!(github_logins("-bad").is_err());
        assert_eq!(github_logins("").unwrap(), "");
    }

    #[test]
    fn secrets_cannot_break_the_env_file() {
        assert!(checked_secret("ab'c", "Secret").is_err());
        assert!(checked_secret("a b", "Secret").is_err());
        assert_eq!(checked_secret("  abc123 ", "Secret").unwrap(), "abc123");
        assert!(private_key("not a key").is_err());
        assert!(private_key("-----BEGIN RSA PRIVATE KEY-----\nab'c\n-----END RSA PRIVATE KEY-----").is_err());
        assert_eq!(
            private_key("-----BEGIN RSA PRIVATE KEY-----\r\nabc\r\n-----END RSA PRIVATE KEY-----\n").unwrap(),
            "-----BEGIN RSA PRIVATE KEY-----\nabc\n-----END RSA PRIVATE KEY-----"
        );
    }

    #[test]
    fn view_hides_secrets_and_shows_the_github_urls() {
        let mut config = installed();
        config.github_client_secret = "secret".into();
        config.github_app_private_key = "pem".into();
        let view = view(&config, true, "", false);
        assert!(view.has_github_client_secret);
        assert!(view.has_github_app_private_key);
        assert!(!view.has_github_webhook_secret);
        assert_eq!(view.app_url, "http://203.0.113.20:8000");
        assert_eq!(view.oauth_callback_url, "http://203.0.113.20:8000/api/auth/github/callback");
        assert_eq!(view.webhook_url, "http://203.0.113.20:8000/api/github/webhook");
        assert_eq!(view.admin_password, "pw");
        let json = serde_json::to_string(&view).unwrap();
        assert!(!json.contains("secret\""));
        assert!(!json.contains("\"pem\""));
    }

    #[test]
    fn view_before_install_has_no_password_or_url() {
        let mut config = installed();
        config.installed = false;
        let view = view(&config, false, "", false);
        assert_eq!(view.admin_password, "");
        assert_eq!(view.app_url, "");
    }

    #[test]
    fn domain_checks_say_what_to_fix() {
        let ip = "203.0.113.20";
        let host = "tickets.example.com";
        assert!(dns_check(host, "example.com", ip, &[ip.into()]).ok);
        let missing = dns_check(host, "example.com", ip, &[]);
        assert!(!missing.ok && missing.fix.contains("name tickets, value 203.0.113.20"), "{}", missing.fix);
        let wrong = dns_check(host, "example.com", ip, &["198.51.100.1".into()]);
        assert!(!wrong.ok && wrong.fix.contains("points at 198.51.100.1 now"), "{}", wrong.fix);
        let blocked = port_check(443, true);
        assert!(!blocked.ok && blocked.fix.contains("security group"));
        assert!(port_check(80, false).ok && port_check(80, false).fix.is_empty());
    }

    #[test]
    fn server_update_status_is_read_from_the_last_json_line() {
        let printed = "Reading package lists...\n{\"version\": \"0.1.7\", \"autoUpdate\": true, \"result\": \"updated\", \
             \"detail\": \"Updated from 0.1.6 to 0.1.7.\", \"checkedAt\": \"2026-12-19T15:00:00Z\", \
             \"updatedAt\": \"2026-12-19T15:00:00Z\"}\n";
        let status = parse_server_updates(printed).unwrap();
        assert_eq!(status.version, "0.1.7");
        assert!(status.auto_update);
        assert_eq!(status.result, "updated");
        assert!(parse_server_updates("nothing here").is_err());
    }

    #[test]
    fn the_sign_in_allowlist_reaches_the_server_only_when_set() {
        let dir = temp_dir("allowlist");
        assert!(!env_file(&installed()).contains("ALLOWED_GITHUB_LOGINS"));
        let config = save_input(
            &dir,
            TicketRunnerInput { allowed_github_logins: Some("@Alice, bob".into()), ..Default::default() },
        )
        .unwrap();
        assert_eq!(config.allowed_github_logins, "alice,bob");
        assert!(env_file(&config).contains("ALLOWED_GITHUB_LOGINS='alice,bob'\n"));
        let bad = TicketRunnerInput { allowed_github_logins: Some("not a login!".into()), ..Default::default() };
        assert!(save_input(&dir, bad).is_err());
    }

    #[test]
    fn changed_settings_wait_for_an_update() {
        let mut config = installed();
        assert!(settings_pending(&config), "unknown from an older install: ask once");
        config.applied_settings = settings_fingerprint(&config);
        assert!(!settings_pending(&config));
        config.admin_github_logins = "alice,bob".into();
        assert!(settings_pending(&config));
        config.applied_settings = settings_fingerprint(&config);
        config.version = "9.9.9".into(); // the server updating itself is not a settings change
        assert!(!settings_pending(&config));
        config.installed = false;
        config.github_app_id = "123".into();
        assert!(!settings_pending(&config), "nothing to apply before the first install");
    }

    #[test]
    fn email_settings_reach_the_server_only_when_set() {
        let dir = temp_dir("email");
        let before = settings_fingerprint(&installed());
        assert!(!env_file(&installed()).contains("RESEND") && !env_file(&installed()).contains("EMAIL_FROM"));
        let save = |input| save_input(&dir, input);
        let config = save(TicketRunnerInput {
            resend_api_key: Some(" re_key$1 ".into()),
            email_from_address: Some("Notify@Example.com".into()),
            ..Default::default()
        })
        .unwrap();
        let env = env_file(&config);
        assert!(env.contains("RESEND_API_KEY='re_key$1'\nEMAIL_FROM='Ticket Runner <notify@example.com>'\n"), "{env}");
        assert!(!serde_json::to_string(&view(&config, false, "", false)).unwrap().contains("re_key"));
        let named = save(TicketRunnerInput { email_from_name: Some("My Board".into()), ..Default::default() }).unwrap();
        assert!(env_file(&named).contains("EMAIL_FROM='My Board <notify@example.com>'\n"));

        for bad in [
            TicketRunnerInput { resend_api_key: Some("sk_other".into()), ..Default::default() },
            TicketRunnerInput { email_from_address: Some("not-an-address".into()), ..Default::default() },
            TicketRunnerInput { email_from_address: Some("a'b@example.com".into()), ..Default::default() },
            TicketRunnerInput { email_from_name: Some("Me <x@y.z>".into()), ..Default::default() },
            TicketRunnerInput { email_from_name: Some("it's\nme".into()), ..Default::default() },
        ] {
            assert!(save(bad).is_err());
        }

        let mut server = installed();
        server.applied_settings = before.clone();
        assert!(!settings_pending(&server), "no email: same as before this setting existed");
        server.resend_api_key = "re_a".into();
        assert!(settings_pending(&server));
        server.resend_api_key.clear();
        assert_eq!(settings_fingerprint(&server), before);
    }

    #[test]
    fn a_test_email_says_why_it_failed() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let url = format!("http://{}/emails", server.server_addr());
        let answers = [
            (200, r#"{"id":"1"}"#),
            (401, r#"{"message":"API key is invalid"}"#),
            (403, r#"{"message":"The example.com domain is not verified."}"#),
        ];
        let seen = std::thread::spawn(move || {
            answers.map(|(code, answer)| {
                let mut request = server.recv().unwrap();
                let mut body = String::new();
                request.as_reader().read_to_string(&mut body).unwrap();
                let auth = request.headers().iter().find(|h| h.field.equiv("Authorization")).unwrap().value.to_string();
                request.respond(tiny_http::Response::from_string(answer).with_status_code(code)).unwrap();
                (auth, serde_json::from_str::<Value>(&body).unwrap())
            })
        });
        let mut config = installed();
        assert!(send_email(&url, &config, "me@example.com").unwrap_err().contains("Save the Resend API key"));
        config.resend_api_key = "re_a".into();
        assert!(send_email(&url, &config, "nobody").is_err());
        send_email(&url, &config, "me@example.com").unwrap();
        config.email_from_address = "notify@example.com".into();
        assert!(send_email(&url, &config, "me@example.com").unwrap_err().contains("does not accept this API key"));
        assert!(send_email(&url, &config, "me@example.com").unwrap_err().contains("domain is not verified"));
        let seen = seen.join().unwrap();
        assert_eq!(seen[0].0, "Bearer re_a");
        assert_eq!(seen[0].1["from"], TEST_SENDER);
        assert_eq!(seen[1].1["from"], "Ticket Runner <notify@example.com>");
        assert_eq!(seen[1].1["to"], json!(["me@example.com"]));
    }

    #[test]
    fn auto_update_is_off_unless_turned_on() {
        let config: TicketRunnerConfig = serde_json::from_str("{}").unwrap();
        assert!(!config.auto_update);
    }

    #[test]
    fn blocked_ports_are_named_with_where_to_open_them() {
        let one = blocked_ports_message(&[443]);
        assert!(one.contains("blocks port 443.") && one.contains("security group"), "{one}");
        assert!(blocked_ports_message(&[80, 443]).contains("blocks ports 80 and 443."));
    }

    #[test]
    fn a_refused_port_is_open_not_blocked() {
        // Bind and drop: the port is now closed on this machine, so connecting is refused at once.
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        assert!(!port_blocked("127.0.0.1", port));
        assert!(!port_blocked("not-an-ip", 443));
    }

    #[test]
    fn domain_is_the_users_domain_not_the_tickets_host() {
        let dir = std::env::temp_dir().join(format!(
            "buho-tr-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(save_domain(&dir, "https://tickets.example.com/").unwrap().domain, "example.com");
        let saved = save_domain(&dir, "Example.com.").unwrap();
        assert_eq!(saved.domain, "example.com");
        assert_eq!(app_host(&saved.domain), "tickets.example.com");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
