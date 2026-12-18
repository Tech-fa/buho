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
pub const READY: &str = "Ticket runner is ready.";
/// GitHub pages the setup screen may open.
pub const GITHUB_OAUTH_NEW_URL: &str = "https://github.com/settings/applications/new";
pub const GITHUB_APP_NEW_URL: &str = "https://github.com/settings/apps/new";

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
    pub github_app_id: String,
    pub github_app_slug: String,
    pub github_app_private_key: String,
    pub github_webhook_secret: String,
    pub domain: String,
    pub https_ready: bool,
    pub installed: bool,
}

/// A change from the setup page. A missing field keeps the saved value; an empty string clears it.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TicketRunnerInput {
    pub region: Option<String>,
    pub github_client_id: Option<String>,
    pub github_client_secret: Option<String>,
    pub admin_github_logins: Option<String>,
    pub github_app_id: Option<String>,
    pub github_app_slug: Option<String>,
    pub github_app_private_key: Option<String>,
    /// A .pem file chosen on this computer; read here, since the page cannot read files.
    pub github_app_private_key_path: Option<String>,
    pub github_webhook_secret: Option<String>,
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
    pub github_app_id: String,
    pub github_app_slug: String,
    pub has_github_app_private_key: bool,
    pub has_github_webhook_secret: bool,
    pub oauth_callback_url: String,
    pub webhook_url: String,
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
    Ok(())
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
    let domain = deploy::normalize_domain(domain)?;
    if domain.starts_with(&format!("{HOST_LABEL}.")) {
        return Err(format!(
            "Type the domain you own, such as example.com. We add {HOST_LABEL}. in front of it."
        ));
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
        ("GITHUB_APP_ID", config.github_app_id.clone()),
        ("GITHUB_APP_SLUG", config.github_app_slug.clone()),
        ("GITHUB_APP_PRIVATE_KEY", config.github_app_private_key.replace('\n', "\\n")),
        ("GITHUB_WEBHOOK_SECRET", config.github_webhook_secret.clone()),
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
        github_client_id: config.github_client_id.clone(),
        has_github_client_secret: !config.github_client_secret.is_empty(),
        admin_github_logins: config.admin_github_logins.clone(),
        github_app_id: config.github_app_id.clone(),
        github_app_slug: config.github_app_slug.clone(),
        has_github_app_private_key: !config.github_app_private_key.is_empty(),
        has_github_webhook_secret: !config.github_webhook_secret.is_empty(),
        oauth_callback_url: if url.is_empty() {
            String::new()
        } else {
            format!("{url}/api/auth/github/callback")
        },
        webhook_url: if url.is_empty() { String::new() } else { format!("{url}/api/github/webhook") },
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
    write_config(data_dir, &config)?;

    if config.https_ready {
        report("Checking that your domain still points at the computer.".into());
        if let Err(err) = apply_https(data_dir, &config, &remote) {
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

/// Fails with "port-busy" when something other than an earlier Buho install listens on 80, 443 or 8000.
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
    apply_https(data_dir, &config, &remote)?;
    config.https_ready = true;
    write_config(data_dir, &config)?;
    Ok(config)
}

fn apply_https(data_dir: &Path, config: &TicketRunnerConfig, remote: &Remote) -> Result<(), String> {
    let host = app_host(&config.domain);
    if !deploy::host_points_at(&host, &config.public_ip) {
        return Err(format!(
            "{host} does not point at {} yet. Wait a few minutes, then try again.",
            config.public_ip
        ));
    }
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
        assert!(save_domain(&dir, "tickets.example.com").is_err());
        let saved = save_domain(&dir, "Example.com.").unwrap();
        assert_eq!(saved.domain, "example.com");
        assert_eq!(app_host(&saved.domain), "tickets.example.com");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
