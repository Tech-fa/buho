use std::cmp::Ordering;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const FILE_NAME: &str = "deployment.json";
const API: &str = "https://api.digitalocean.com/v2";
pub const BILLING_URL: &str = "https://cloud.digitalocean.com/account/billing";
pub const TOKEN_URL: &str = "https://cloud.digitalocean.com/account/api/tokens";
pub const RESEND_URL: &str = "https://resend.com/api-keys";
pub const DROPLET_SIZE: &str = "s-2vcpu-4gb";
const DEFAULT_FROM_EMAIL: &str = "notifications@resend.dev";
const API_IMAGE: &str = "techfa22/fourss-api";
const UI_IMAGE: &str = "techfa22/fourss-ui";
const COMPOSE_FILE: &str = include_str!("../../deploy/docker-compose.yml");
const DEPLOY_SCRIPT: &str = include_str!("../../deploy/deploy.sh");
const HTTPS_SCRIPT: &str = include_str!("../../deploy/https.sh");
const BACKUP_SCRIPT: &str = r#"set -euo pipefail
umask 077
root=$(mktemp -d /tmp/buho-backup-work.XXXXXX)
cleanup() { rm -rf "$root"; }
trap cleanup EXIT
cd /opt/fourss
compose=(docker compose --env-file desktop-shell/deploy/.env -f desktop-shell/deploy/docker-compose.yml)
"${compose[@]}" exec -T mysql sh -c 'exec mysqldump -uroot -p"$MYSQL_ROOT_PASSWORD" --single-transaction --routines --triggers --no-tablespaces --hex-blob --set-gtid-purged=OFF --default-character-set=utf8mb4 "$MYSQL_DATABASE"' > "$root/database.sql"
test -s "$root/database.sql"
mkdir -p "$root/storage"
cid=$("${compose[@]}" ps -q api)
cid=${cid%%$'\n'*}
if [ -z "$cid" ]; then
  echo "The app is not running." >&2
  exit 1
fi
docker cp "$cid:/app/storage/." "$root/storage/"
find "$root/storage" ! -type d ! -type f -exec rm -f {} +
tar -C "$root" -cf __TAR__ database.sql storage
chmod 600 __TAR__
"#;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DeploymentConfig {
    #[serde(default)]
    pub digital_ocean_token: String,
    #[serde(default)]
    pub resend_api_key: String,
    #[serde(default)]
    pub from_email: String,
    #[serde(default)]
    pub admin_email: String,
    #[serde(default)]
    pub admin_password: String,
    #[serde(default = "default_region")]
    pub region: String,
    #[serde(default)]
    pub size: String,
    #[serde(default)]
    pub ssh_public_key: String,
    #[serde(default)]
    pub ssh_private_key: String,
    #[serde(default)]
    pub ssh_key_id: String,
    #[serde(default)]
    pub droplet_id: u64,
    #[serde(default)]
    pub droplet_name: String,
    #[serde(default)]
    pub public_ip: String,
    #[serde(default)]
    pub db_password: String,
    #[serde(default)]
    pub encryption_key: String,
    #[serde(default)]
    pub secret_key: String,
    #[serde(default)]
    pub api_version: String,
    #[serde(default)]
    pub ui_version: String,
    #[serde(default)]
    pub domain: String,
    #[serde(default)]
    pub https_ready: bool,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub ssh_user: String,
    #[serde(default)]
    pub installed: bool,
}

fn default_region() -> String {
    "nyc3".into()
}

impl Default for DeploymentConfig {
    fn default() -> Self {
        Self {
            digital_ocean_token: String::new(),
            resend_api_key: String::new(),
            from_email: String::new(),
            admin_email: String::new(),
            admin_password: String::new(),
            region: default_region(),
            size: String::new(),
            ssh_public_key: String::new(),
            ssh_private_key: String::new(),
            ssh_key_id: String::new(),
            droplet_id: 0,
            droplet_name: String::new(),
            public_ip: String::new(),
            db_password: String::new(),
            encryption_key: String::new(),
            secret_key: String::new(),
            api_version: String::new(),
            ui_version: String::new(),
            domain: String::new(),
            https_ready: false,
            host: String::new(),
            ssh_user: String::new(),
            installed: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeploymentInput {
    pub digital_ocean_token: String,
    pub resend_api_key: String,
    pub from_email: String,
    pub admin_email: String,
    pub region: String,
    pub size: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeploymentView {
    pub has_digital_ocean_token: bool,
    pub has_resend_api_key: bool,
    pub region: String,
    pub size: String,
    pub droplet_id: u64,
    pub droplet_name: String,
    pub public_ip: String,
    pub from_email: String,
    pub admin_email: String,
    pub admin_password: String,
    pub status: String,
    pub running: bool,
    pub app_url: String,
    pub api_version: String,
    pub ui_version: String,
    pub domain: String,
    pub app_host: String,
    pub api_host: String,
    pub https_ready: bool,
    pub host: String,
    pub ssh_user: String,
    pub has_ssh_key: bool,
    pub installed: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ReleaseVersions {
    pub api_version: String,
    pub ui_version: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RegionChoice {
    pub slug: String,
    pub name: String,
}

pub fn config_path(data_dir: &Path) -> PathBuf {
    data_dir.join(FILE_NAME)
}

pub fn load_config(data_dir: &Path) -> Option<DeploymentConfig> {
    let path = config_path(data_dir);
    if !path.is_file() {
        return None;
    }
    read_config(&path).ok()
}

pub fn ensure_config(data_dir: &Path) -> Result<DeploymentConfig, String> {
    fs::create_dir_all(data_dir)
        .map_err(|err| format!("Could not create the app data folder: {err}"))?;
    let path = config_path(data_dir);
    if !path.is_file() {
        let config = DeploymentConfig::default();
        write_config(&path, &config)?;
        return Ok(config);
    }
    read_config(&path)
}

pub fn save_input(data_dir: &Path, input: DeploymentInput) -> Result<DeploymentConfig, String> {
    let mut config = ensure_config(data_dir)?;
    if let Some(token) = nonempty(&input.digital_ocean_token) {
        reject_secret_text("DigitalOcean API token", token)?;
        config.digital_ocean_token = token.to_string();
    }
    if let Some(key) = nonempty(&input.resend_api_key) {
        reject_secret_text("Resend API key", key)?;
        config.resend_api_key = key.to_string();
    }
    if let Some(email) = nonempty(&input.from_email) {
        let email = effective_from_email(email);
        if !acceptable_email(&email) {
            return Err("Type the address people should see when the app emails them.".into());
        }
        config.from_email = email;
    }
    if let Some(email) = nonempty(&input.admin_email) {
        let email = email.trim().to_lowercase();
        if !acceptable_email(&email) {
            return Err(
                "Type an email address you can open, such as the one you use for work.".into(),
            );
        }
        config.admin_email = email;
    }
    if let Some(region) = nonempty(&input.region) {
        if !valid_region(region) {
            return Err("Choose a place close to your team.".into());
        }
        config.region = region.to_string();
    }
    config.size = DROPLET_SIZE.into();
    write_config(&config_path(data_dir), &config)?;
    Ok(config)
}

pub fn delete_droplet(data_dir: &Path) -> Result<DeploymentConfig, String> {
    let mut config = ensure_config(data_dir)?;
    if is_own_server(&config) {
        config.installed = false;
        config.public_ip.clear();
        config.ssh_user.clear();
        config.ssh_private_key.clear();
        config.ssh_public_key.clear();
        config.ssh_key_id.clear();
        config.https_ready = false;
        let _ = fs::remove_file(data_dir.join("known_hosts"));
        write_config(&config_path(data_dir), &config)?;
        return Ok(config);
    }
    if config.droplet_id != 0 {
        let path = format!("/droplets/{}", config.droplet_id);
        match do_request(&config.digital_ocean_token, "DELETE", &path, None) {
            Ok(_) => {}
            Err(err) if err.contains("404") => {}
            Err(err) => return Err(err),
        }
    }
    config.droplet_id = 0;
    config.public_ip.clear();
    config.https_ready = false;
    write_config(&config_path(data_dir), &config)?;
    Ok(config)
}

pub fn forget_resource(data_dir: &Path, kind: &str) -> Result<DeploymentConfig, String> {
    let mut config = ensure_config(data_dir)?;
    match kind {
        "token" => {
            if config.droplet_id != 0 {
                return Err(
                    "Remove the computer first. After that, you can remove the DigitalOcean key."
                        .into(),
                );
            }
            config.digital_ocean_token.clear();
        }
        "resend" => config.resend_api_key.clear(),
        _ => return Err("That item cannot be removed.".into()),
    }
    write_config(&config_path(data_dir), &config)?;
    Ok(config)
}

pub fn save_host(data_dir: &Path, host: &str) -> Result<DeploymentConfig, String> {
    let host = match host {
        "digitalocean" | HOST_SERVER => host,
        _ => {
            return Err("Choose DigitalOcean, or a computer you already have.".into());
        }
    };
    let mut config = ensure_config(data_dir)?;
    if shown_host(&config) == host {
        config.host = host.to_string();
        write_config(&config_path(data_dir), &config)?;
        return Ok(config);
    }
    if config.droplet_id != 0 {
        return Err(
            "Remove the DigitalOcean computer first. After that, you can use a computer you already have."
                .into(),
        );
    }
    if is_own_server(&config) && config.installed {
        return Err("Forget this computer first. After that, you can use DigitalOcean.".into());
    }
    if host == HOST_SERVER && !config.ssh_key_id.is_empty() {
        config.ssh_private_key.clear();
        config.ssh_public_key.clear();
        config.ssh_key_id.clear();
    }
    config.host = host.to_string();
    write_config(&config_path(data_dir), &config)?;
    Ok(config)
}

pub fn save_own_server(
    data_dir: &Path,
    ip: &str,
    user: &str,
    key_path: &Path,
) -> Result<DeploymentConfig, String> {
    let mut config = ensure_config(data_dir)?;
    if config.droplet_id != 0 {
        return Err(
            "Remove the DigitalOcean computer first. After that, you can use a computer you already have."
                .into(),
        );
    }
    let ip = ip.trim();
    require_target_ip(ip)?;
    let user = match user.trim() {
        "" => "root",
        trimmed => trimmed,
    };
    if !valid_ssh_user(user) {
        return Err("Type the user name you use to sign in to that computer, such as root.".into());
    }
    if key_path.as_os_str().is_empty() {
        if config.ssh_private_key.is_empty() {
            return Err("Choose the private key file.".into());
        }
    } else {
        let private_key = load_private_key(key_path)?;
        let public_key = public_from_private(data_dir, &private_key)?;
        config.ssh_private_key = private_key;
        config.ssh_public_key = public_key;
        config.ssh_key_id.clear();
    }
    if config.public_ip != ip {
        config.https_ready = false;
        config.installed = false;
        let _ = fs::remove_file(data_dir.join("known_hosts"));
    }
    config.public_ip = ip.to_string();
    config.ssh_user = user.to_string();
    config.host = HOST_SERVER.into();
    write_config(&config_path(data_dir), &config)?;
    Ok(config)
}

pub fn clear_own_server(data_dir: &Path) -> Result<DeploymentConfig, String> {
    let mut config = ensure_config(data_dir)?;
    if !is_own_server(&config) {
        return Err("Choose a computer you already have first.".into());
    }
    if config.installed || config.droplet_id != 0 {
        return Err("Forget this computer from the section below first.".into());
    }
    config.public_ip.clear();
    config.ssh_user.clear();
    config.ssh_private_key.clear();
    config.ssh_public_key.clear();
    config.ssh_key_id.clear();
    write_config(&config_path(data_dir), &config)?;
    Ok(config)
}

pub fn verify_token(token: &str) -> Result<(), String> {
    if token.trim().is_empty() {
        return Err("Paste the key from DigitalOcean.".into());
    }
    do_request(token.trim(), "GET", "/account", None).map(|_| ())
}

pub fn export_configuration(data_dir: &Path, destination: &Path) -> Result<(), String> {
    if destination.as_os_str().is_empty() {
        return Err("Choose where to save the copy.".into());
    }
    if destination == config_path(data_dir) {
        return Err("Choose a different folder for the copy.".into());
    }
    let config = ensure_config(data_dir)?;
    if !app_is_installed(&config) {
        return Err("Finish making your app before you save a copy.".into());
    }
    let bytes = serde_json::to_vec_pretty(&config).map_err(|err| err.to_string())?;
    write_private_file(destination, &bytes)
}

pub fn download_backup(data_dir: &Path, destination: &Path) -> Result<(), String> {
    if destination.as_os_str().is_empty() {
        return Err("Choose where to save the download.".into());
    }
    if destination.is_dir() {
        return Err("Choose a file name for the download.".into());
    }
    if destination == config_path(data_dir) {
        return Err("Choose a different file for the download.".into());
    }
    let config = ensure_config(data_dir)?;
    if !app_is_installed(&config) || config.ssh_private_key.is_empty() {
        return Err("Finish making your app before you download your database and files.".into());
    }
    require_ip(&config.public_ip)?;
    let remote = backup_tar_path(&backup_token())?;
    let command = backup_command(&remote)?;
    let key_path = write_private_key(data_dir, &config.ssh_private_key)?;
    let known_hosts = data_dir.join("known_hosts");
    let local_tar = data_dir.join(remote.rsplit('/').next().unwrap_or("buho-backup.tar"));
    if destination == local_tar {
        return Err("Choose a different file for the download.".into());
    }
    let _remove_local = RemoveFile(local_tar.clone());
    let user = login_user(&config);
    let fetched = fetch_backup(
        &key_path,
        &known_hosts,
        &user,
        &config.public_ip,
        &remote,
        &command,
        &local_tar,
        destination,
    );
    let _ = ssh_run(
        &key_path,
        &known_hosts,
        &user,
        &config.public_ip,
        &format!("rm -f {}", shell_quote(&remote)),
    );
    fetched
}

pub fn shown_backup_error(err: String) -> String {
    let lower = err.to_lowercase();
    if lower.contains("the app is not running") {
        return "The app is not running on that computer yet. Wait until it is ready, then try again."
            .into();
    }
    if lower.contains("remote command failed")
        || lower.contains("scp failed")
        || lower.contains("ssh failed")
        || lower.contains("could not download")
        || err.len() > 240
    {
        return "We could not download your database and files. Wait a moment, then try again."
            .into();
    }
    err
}

pub fn list_regions(token: &str) -> Result<Vec<RegionChoice>, String> {
    let body = do_request(token, "GET", "/regions?per_page=200", None)?;
    let regions = body
        .get("regions")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            "DigitalOcean did not offer any places. Try again in a moment.".to_string()
        })?;
    let mut listed = Vec::new();
    for region in regions {
        if !region_is_offered(region) {
            continue;
        }
        let Some(slug) = region.get("slug").and_then(Value::as_str) else {
            continue;
        };
        let name = region.get("name").and_then(Value::as_str).unwrap_or(slug);
        listed.push(RegionChoice {
            slug: slug.to_string(),
            name: name.to_string(),
        });
    }
    listed.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(listed)
}

pub fn save_domain(data_dir: &Path, domain: &str) -> Result<DeploymentConfig, String> {
    let domain = normalize_domain(domain)?;
    let mut config = ensure_config(data_dir)?;
    if config.public_ip.is_empty() {
        return Err("Finish making your app before you add a domain.".into());
    }
    if config.domain != domain {
        config.https_ready = false;
    }
    config.domain = domain;
    write_config(&config_path(data_dir), &config)?;
    Ok(config)
}

pub fn install_https(
    data_dir: &Path,
    report: &mut dyn FnMut(String),
) -> Result<DeploymentConfig, String> {
    let mut config = ensure_config(data_dir)?;
    require_https_target(&config)?;
    report("Checking that your domain names point at the computer.".into());
    ensure_dns(&config)?;
    report("Securing your domain. This can take a while. Leave this window open.".into());
    let key_path = write_private_key(data_dir, &config.ssh_private_key)?;
    let known_hosts = data_dir.join("known_hosts");
    apply_https(&config, data_dir, &key_path, &known_hosts)?;
    config.https_ready = true;
    write_config(&config_path(data_dir), &config)?;
    report("Your app is ready.".into());
    Ok(config)
}

pub fn view(config: DeploymentConfig, status: &str, running: bool) -> DeploymentView {
    let domain = normalize_domain(&config.domain).unwrap_or_default();
    let app_host = app_host(&domain);
    let api_host = api_host(&domain);
    let app_url = if config.https_ready && !app_host.is_empty() {
        format!("https://{app_host}")
    } else if config.public_ip.is_empty() {
        String::new()
    } else {
        format!("http://{}", config.public_ip)
    };
    let host = shown_host(&config);
    let ssh_user = config.ssh_user.clone();
    let has_ssh_key = !config.ssh_private_key.is_empty();
    let installed = app_is_installed(&config);
    DeploymentView {
        has_digital_ocean_token: !config.digital_ocean_token.is_empty(),
        has_resend_api_key: !config.resend_api_key.is_empty(),
        region: config.region,
        size: if config.size.is_empty() {
            DROPLET_SIZE.into()
        } else {
            config.size
        },
        droplet_id: config.droplet_id,
        droplet_name: config.droplet_name,
        public_ip: config.public_ip,
        from_email: effective_from_email(&config.from_email),
        admin_email: shown_email(&config.admin_email),
        admin_password: config.admin_password,
        status: status.to_string(),
        running,
        app_url,
        api_version: config.api_version,
        ui_version: config.ui_version,
        domain,
        app_host,
        api_host,
        https_ready: config.https_ready,
        host,
        ssh_user,
        has_ssh_key,
        installed,
    }
}

pub fn available_versions() -> Result<ReleaseVersions, String> {
    Ok(ReleaseVersions {
        api_version: highest_published(API_IMAGE)?,
        ui_version: highest_published(UI_IMAGE)?,
    })
}

pub fn provision(
    data_dir: &Path,
    report: &mut dyn FnMut(String),
) -> Result<DeploymentConfig, String> {
    let mut config = ensure_config(data_dir)?;
    deploy_blockers(&config)?;
    config.from_email = effective_from_email(&config.from_email);
    let release = available_versions()?;
    config.api_version = release.api_version;
    config.ui_version = release.ui_version;
    write_config(&config_path(data_dir), &config)?;
    let own_server = is_own_server(&config);
    let new_app = if own_server {
        config.encryption_key.trim().is_empty()
    } else {
        config.droplet_id == 0
    };
    config.encryption_key = encryption_key_for_app(&config.encryption_key, new_app);
    if config.admin_password.is_empty() {
        config.admin_password = random_token(20);
    }
    if config.db_password.is_empty() {
        config.db_password = random_token(24);
    }
    if config.secret_key.is_empty() {
        config.secret_key = random_token(32);
    }
    if !own_server {
        config.size = DROPLET_SIZE.into();
        if config.droplet_name.is_empty() {
            config.droplet_name = "fourss-backend".into();
        }
    }
    write_config(&config_path(data_dir), &config)?;

    if !own_server {
        if config.ssh_private_key.is_empty() || config.ssh_public_key.is_empty() {
            report(working_message());
            generate_ssh_key(data_dir, &mut config)?;
            write_config(&config_path(data_dir), &config)?;
        }
        if config.ssh_key_id.is_empty() {
            report(working_message());
            let created = do_request(
                &config.digital_ocean_token,
                "POST",
                "/account/keys",
                Some(json!({
                    "name": "documents-shell",
                    "public_key": config.ssh_public_key,
                })),
            )?;
            config.ssh_key_id = created
                .pointer("/ssh_key/id")
                .and_then(Value::as_u64)
                .map(|id| id.to_string())
                .ok_or_else(|| {
                    "DigitalOcean did not finish saving the key. Try again.".to_string()
                })?;
            write_config(&config_path(data_dir), &config)?;
        }

        if config.droplet_id == 0 || config.public_ip.is_empty() {
            report(working_message());
            let key_id: u64 = config
                .ssh_key_id
                .parse()
                .map_err(|_| "The saved SSH key id is not a number.".to_string())?;
            let created = do_request(
                &config.digital_ocean_token,
                "POST",
                "/droplets",
                Some(json!({
                    "name": config.droplet_name,
                    "region": config.region,
                    "size": config.size,
                    "image": "ubuntu-24-04-x64",
                    "ssh_keys": [key_id],
                    "tags": ["fourss-backend"],
                })),
            )?;
            config.droplet_id = created
                .pointer("/droplet/id")
                .and_then(Value::as_u64)
                .ok_or_else(|| {
                    "DigitalOcean did not finish creating the computer. Try again.".to_string()
                })?;
            write_config(&config_path(data_dir), &config)?;
            report(working_message());
            config.public_ip = wait_for_ip(&config)?;
            require_ip(&config.public_ip)?;
            write_config(&config_path(data_dir), &config)?;
        }
    }
    require_ip(&config.public_ip)?;
    let user = login_user(&config);

    let key_path = write_private_key(data_dir, &config.ssh_private_key)?;
    let known_hosts = data_dir.join("known_hosts");
    report(working_message());
    wait_for_ssh(&config.public_ip)?;
    if !own_server {
        let _ = ssh_run(
            &key_path,
            &known_hosts,
            &user,
            &config.public_ip,
            "cloud-init status --wait || true",
        );
    }

    report(working_message());
    upload_runtime(
        data_dir,
        &key_path,
        &known_hosts,
        &user,
        &config.public_ip,
        &config.api_version,
        &config.ui_version,
    )?;
    upload_env(&config, data_dir, &key_path, &known_hosts)?;

    report(working_message());
    ssh_run(
        &key_path,
        &known_hosts,
        &user,
        &config.public_ip,
        &format!(
            "PUBLIC_IP={} bash /opt/fourss/desktop-shell/deploy/deploy.sh",
            shell_quote(&config.public_ip)
        ),
    )?;
    if own_server {
        config.installed = true;
        write_config(&config_path(data_dir), &config)?;
    }
    if config.https_ready {
        report("Checking that your domain names still point at the computer.".into());
        if let Err(err) = ensure_dns(&config)
            .and_then(|_| apply_https(&config, data_dir, &key_path, &known_hosts))
        {
            config.https_ready = false;
            write_config(&config_path(data_dir), &config)?;
            return Err(err);
        }
    }
    report("Your app is ready.".into());
    Ok(config)
}

fn require_field(value: &str, label: &str) -> Result<(), String> {
    if value.trim().is_empty() {
        Err(format!("{label} is needed before we can make your app."))
    } else {
        Ok(())
    }
}

fn wait_for_ip(config: &DeploymentConfig) -> Result<String, String> {
    wait_for_droplet_ip(&config.digital_ocean_token, config.droplet_id)
}

/// Waits until DigitalOcean reports a public IPv4 address for the droplet.
pub(crate) fn wait_for_droplet_ip(token: &str, droplet_id: u64) -> Result<String, String> {
    let deadline = Instant::now() + Duration::from_secs(180);
    let path = format!("/droplets/{droplet_id}");
    loop {
        let body = do_request(token, "GET", &path, None)?;
        if let Some(ip) = public_ip(&body) {
            return Ok(ip);
        }
        if Instant::now() > deadline {
            return Err(
                "The computer is taking too long to come online. Wait a moment, then try again."
                    .into(),
            );
        }
        std::thread::sleep(Duration::from_secs(5));
    }
}

pub(crate) fn public_ip(body: &Value) -> Option<String> {
    let networks = body.pointer("/droplet/networks/v4")?.as_array()?;
    networks.iter().find_map(|network| {
        let kind = network.get("type").and_then(Value::as_str)?;
        if kind == "public" {
            network
                .get("ip_address")
                .and_then(Value::as_str)
                .map(str::to_string)
        } else {
            None
        }
    })
}

pub(crate) fn wait_for_ssh(ip: &str) -> Result<(), String> {
    let address: SocketAddr = format!("{ip}:22")
        .parse()
        .map_err(|_| format!("{ip} is not a usable IP address."))?;
    let deadline = Instant::now() + Duration::from_secs(180);
    while Instant::now() < deadline {
        if TcpStream::connect_timeout(&address, Duration::from_secs(3)).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_secs(3));
    }
    Err(
        "SSH did not open on that computer in time. Check the IP address and that port 22 is open."
            .into(),
    )
}

fn generate_ssh_key(data_dir: &Path, config: &mut DeploymentConfig) -> Result<(), String> {
    let (private_key, public_key) = generate_ssh_keypair(data_dir, "documents-shell")?;
    config.ssh_private_key = private_key;
    config.ssh_public_key = public_key;
    Ok(())
}

/// Makes a new ed25519 key in `<dir>/ssh/` and returns (private key, public key).
pub(crate) fn generate_ssh_keypair(dir: &Path, comment: &str) -> Result<(String, String), String> {
    let dir = dir.join("ssh");
    fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
    let key = dir.join("id_ed25519");
    let _ = fs::remove_file(&key);
    let _ = fs::remove_file(dir.join("id_ed25519.pub"));
    let status = Command::new("ssh-keygen")
        .args([
            "-t",
            "ed25519",
            "-f",
            &key.to_string_lossy(),
            "-N",
            "",
            "-C",
            comment,
        ])
        .status()
        .map_err(|err| format!("ssh-keygen failed: {err}"))?;
    if !status.success() {
        return Err("ssh-keygen could not create a key.".into());
    }
    let private_key = fs::read_to_string(&key).map_err(|err| err.to_string())?;
    let public_key = fs::read_to_string(dir.join("id_ed25519.pub"))
        .map_err(|err| err.to_string())?
        .trim()
        .to_string();
    Ok((private_key, public_key))
}

pub(crate) fn write_private_key(data_dir: &Path, private_key: &str) -> Result<PathBuf, String> {
    let path = data_dir.join("ssh").join("id_ed25519");
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(&path)
            .map_err(|err| err.to_string())?;
        file.write_all(private_key.as_bytes())
            .map_err(|err| err.to_string())?;
    }
    #[cfg(not(unix))]
    {
        fs::write(&path, private_key).map_err(|err| err.to_string())?;
    }
    // OpenSSH offers the .pub beside this file. A public key left from an
    // older key is what the server sees, so this private key never gets tried.
    let _ = fs::remove_file(path.with_file_name("id_ed25519.pub"));
    let _ = fs::remove_file(path.with_file_name("id_ed25519-cert.pub"));
    Ok(path)
}

fn pinned_compose(api_version: &str, ui_version: &str) -> String {
    COMPOSE_FILE
        .replace(
            &format!("{API_IMAGE}:latest"),
            &format!("{API_IMAGE}:{api_version}"),
        )
        .replace(
            &format!("{UI_IMAGE}:latest"),
            &format!("{UI_IMAGE}:{ui_version}"),
        )
}

pub(crate) fn highest_published(image: &str) -> Result<String, String> {
    let tags = docker_hub_tags(image)?;
    highest_version(&tags).ok_or_else(|| {
        "The newest app is not published yet. Try again after the next build.".into()
    })
}

fn docker_hub_tags(image: &str) -> Result<Vec<String>, String> {
    let mut url = format!("https://hub.docker.com/v2/repositories/{image}/tags?page_size=100");
    let mut tags = Vec::new();
    for _ in 0..10 {
        if !url.starts_with("https://hub.docker.com/") {
            break;
        }
        let response = match ureq::get(&url).call() {
            Ok(response) => response,
            Err(ureq::Error::Status(404, _)) => {
                return Err(
                    "The newest app is not published yet. Try again after the next build.".into(),
                );
            }
            Err(_) => {
                return Err(
                    "We could not find the newest app. Check the internet connection, then try again."
                        .into(),
                );
            }
        };
        let text = response.into_string().unwrap_or_default();
        let body: Value = serde_json::from_str(&text).map_err(|_| {
            "We could not find the newest app. Check the internet connection, then try again."
                .to_string()
        })?;
        if let Some(results) = body.get("results").and_then(Value::as_array) {
            for result in results {
                if let Some(name) = result.get("name").and_then(Value::as_str) {
                    tags.push(name.to_string());
                }
            }
        }
        match body.get("next").and_then(Value::as_str) {
            Some(next) if !next.is_empty() => url = next.to_string(),
            _ => break,
        }
    }
    Ok(tags)
}

fn highest_version(tags: &[String]) -> Option<String> {
    let mut best: Option<(Vec<u64>, String)> = None;
    for tag in tags {
        let Some(parts) = parse_version(tag) else {
            continue;
        };
        let replace = match &best {
            None => true,
            Some((current, _)) => cmp_version(&parts, current) == Ordering::Greater,
        };
        if replace {
            best = Some((parts, tag.clone()));
        }
    }
    best.map(|(_, tag)| tag)
}

fn parse_version(tag: &str) -> Option<Vec<u64>> {
    if tag.is_empty() || tag == "latest" {
        return None;
    }
    let mut parts = Vec::new();
    for part in tag.split('.') {
        if part.is_empty() || !part.chars().all(|character| character.is_ascii_digit()) {
            return None;
        }
        parts.push(part.parse().ok()?);
    }
    if parts.is_empty() { None } else { Some(parts) }
}

fn cmp_version(left: &[u64], right: &[u64]) -> Ordering {
    let len = left.len().max(right.len());
    for index in 0..len {
        let ordering = left
            .get(index)
            .copied()
            .unwrap_or(0)
            .cmp(&right.get(index).copied().unwrap_or(0));
        if ordering != Ordering::Equal {
            return ordering;
        }
    }
    Ordering::Equal
}

fn upload_runtime(
    data_dir: &Path,
    key: &Path,
    known_hosts: &Path,
    user: &str,
    ip: &str,
    api_version: &str,
    ui_version: &str,
) -> Result<(), String> {
    let compose_path = data_dir.join("docker-compose.yml");
    let script_path = data_dir.join("deploy.sh");
    let compose = pinned_compose(api_version, ui_version);
    fs::write(&compose_path, compose).map_err(|err| err.to_string())?;
    fs::write(&script_path, DEPLOY_SCRIPT).map_err(|err| err.to_string())?;
    place_file(
        key,
        known_hosts,
        user,
        ip,
        &compose_path,
        "/opt/fourss/desktop-shell/deploy/docker-compose.yml",
        "644",
    )?;
    place_file(
        key,
        known_hosts,
        user,
        ip,
        &script_path,
        "/opt/fourss/desktop-shell/deploy/deploy.sh",
        "755",
    )
}

fn droplet_env(config: &DeploymentConfig) -> String {
    format!(
        "DB_HOST=mysql\nDB_PORT=3306\nDB_USER=documents\nDB_PASSWORD={db}\nDB_NAME=documents\nNODE_ENV=production\nPORT=3012\nRESEND_API_KEY={resend}\nFRONTEND_URL=http://{ip}\nAPI_PUBLIC_URL=http://{ip}:3012\nFILE_STORAGE_DIR=storage\nFROM_EMAIL={from}\nENCRYPTION_KEY={encryption}\nENVIRONMENT=production\nADMIN_EMAIL={admin}\nADMIN_PASSWORD={admin_password}\nSECRET_KEY={secret}\nREDIS_URI=redis://redis:6379\nRABBIT_HOST=amqp://guest:guest@rabbitmq:5672\nPUBLIC_IP={ip}\n",
        db = config.db_password,
        resend = config.resend_api_key,
        ip = config.public_ip,
        from = config.from_email,
        encryption = config.encryption_key,
        admin = config.admin_email,
        admin_password = config.admin_password,
        secret = config.secret_key,
    )
}

fn upload_env(
    config: &DeploymentConfig,
    data_dir: &Path,
    key: &Path,
    known_hosts: &Path,
) -> Result<(), String> {
    let env_path = data_dir.join("droplet.env");
    let contents = droplet_env(config);
    write_private_file(&env_path, contents.as_bytes())?;
    let user = login_user(config);
    place_file(
        key,
        known_hosts,
        &user,
        &config.public_ip,
        &env_path,
        "/opt/fourss/desktop-shell/deploy/.env",
        "600",
    )
}

pub(crate) fn ssh_run(
    key: &Path,
    known_hosts: &Path,
    user: &str,
    ip: &str,
    remote: &str,
) -> Result<(), String> {
    ssh_exec(key, known_hosts, user, ip, remote, true)
}

/// Like ssh_run, but returns what the command printed (stdout).
pub(crate) fn ssh_read(
    key: &Path,
    known_hosts: &Path,
    user: &str,
    ip: &str,
    remote: &str,
) -> Result<String, String> {
    let remote = remote_command(user, remote);
    ssh_destination(user, ip)?;
    let output = ssh_command(key, known_hosts, user, ip)
        .arg(remote)
        .output()
        .map_err(|err| format!("ssh failed to start: {err}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(format!("Remote command failed: {}", command_output(&output)))
    }
}

fn ssh_exec(
    key: &Path,
    known_hosts: &Path,
    user: &str,
    ip: &str,
    remote: &str,
    elevate: bool,
) -> Result<(), String> {
    let remote = if elevate {
        remote_command(user, remote)
    } else {
        remote.to_string()
    };
    ssh_destination(user, ip)?;
    let output = ssh_command(key, known_hosts, user, ip)
        .arg(remote)
        .output()
        .map_err(|err| format!("ssh failed to start: {err}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "Remote command failed: {}",
            command_output(&output)
        ))
    }
}

fn command_output(output: &Output) -> String {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let mut text = String::new();
    if !stdout.trim().is_empty() {
        text.push_str(stdout.trim());
    }
    if !stderr.trim().is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(stderr.trim());
    }
    if text.is_empty() {
        format!("exit {}", output.status)
    } else {
        text
    }
}

fn ssh_command(key: &Path, known_hosts: &Path, user: &str, ip: &str) -> Command {
    let mut command = Command::new("ssh");
    command.args(ssh_base_args(key, known_hosts));
    command.arg(ssh_destination(user, ip).unwrap_or_else(|_| "invalid@invalid".into()));
    command
}

fn scp_command(key: &Path, known_hosts: &Path) -> Command {
    let mut command = Command::new("scp");
    command.args(ssh_base_args(key, known_hosts));
    command
}

fn ssh_base_args(key: &Path, known_hosts: &Path) -> Vec<String> {
    vec![
        "-i".into(),
        key.display().to_string(),
        "-o".into(),
        "IdentitiesOnly=yes".into(),
        "-o".into(),
        "StrictHostKeyChecking=accept-new".into(),
        "-o".into(),
        "ServerAliveInterval=30".into(),
        "-o".into(),
        "ServerAliveCountMax=20".into(),
        "-o".into(),
        format!("UserKnownHostsFile={}", known_hosts.display()),
    ]
}

fn backup_token() -> String {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    let mut token = format!("{millis:x}{:x}", std::process::id());
    while token.len() < 8 {
        token.push('0');
    }
    token.truncate(32);
    token
}

fn backup_tar_path(token: &str) -> Result<String, String> {
    if (8..=32).contains(&token.len())
        && token
            .chars()
            .all(|character| character.is_ascii_alphanumeric())
    {
        Ok(format!("/tmp/buho-backup-{token}.tar"))
    } else {
        Err("Could not name the download.".into())
    }
}

fn backup_remote_script(remote_tar: &str) -> Result<String, String> {
    let Some(token) = remote_tar
        .strip_prefix("/tmp/buho-backup-")
        .and_then(|rest| rest.strip_suffix(".tar"))
    else {
        return Err("Could not name the download.".into());
    };
    let remote_tar = backup_tar_path(token)?;
    let quoted = shell_quote(&remote_tar);
    Ok(BACKUP_SCRIPT.replace("__TAR__", &quoted))
}

fn backup_command(remote_tar: &str) -> Result<String, String> {
    let script = backup_remote_script(remote_tar)?;
    Ok(format!("bash -c {}", shell_quote(&script)))
}

fn fetch_backup(
    key: &Path,
    known_hosts: &Path,
    user: &str,
    ip: &str,
    remote_tar: &str,
    command: &str,
    local_tar: &Path,
    destination: &Path,
) -> Result<(), String> {
    ssh_run(key, known_hosts, user, ip, command)?;
    if user != "root" {
        ssh_run(
            key,
            known_hosts,
            user,
            ip,
            &format!("chmod 644 {}", shell_quote(remote_tar)),
        )?;
    }
    let source = format!("{}:{remote_tar}", ssh_destination(user, ip)?);
    let status = scp_command(key, known_hosts)
        .arg(source)
        .arg(local_tar)
        .status()
        .map_err(|err| format!("scp failed to start: {err}"))?;
    if !status.success() {
        return Err("Could not download the backup.".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(local_tar, fs::Permissions::from_mode(0o600));
    }
    pack_backup(local_tar, destination)
}

fn pack_backup(bundle: &Path, destination: &Path) -> Result<(), String> {
    let outcome = pack_backup_into(bundle, destination);
    if outcome.is_err() {
        let _ = fs::remove_file(destination);
    }
    outcome
}

fn pack_backup_into(bundle: &Path, destination: &Path) -> Result<(), String> {
    let file = File::open(bundle).map_err(|err| format!("Could not read the backup: {err}"))?;
    let mut archive = tar::Archive::new(file);
    let mut zip_file = create_private_file(destination)?;
    let mut zip = zip::ZipWriter::new(&mut zip_file);
    let directory = backup_file_options(0o700).compression_method(zip::CompressionMethod::Stored);
    zip.add_directory("storage/", directory)
        .map_err(|err| format!("Could not save the download: {err}"))?;
    let mut saw_database = false;
    let entries = archive
        .entries()
        .map_err(|err| format!("Could not read the backup: {err}"))?;
    for entry in entries {
        let mut entry = entry.map_err(|err| format!("Could not read the backup: {err}"))?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry
            .path()
            .map_err(|_| "The backup contained a file name we will not save.".to_string())?
            .into_owned();
        let Some(name) = backup_zip_name(&path)? else {
            continue;
        };
        if name == "database.sql" {
            if saw_database || entry.size() == 0 {
                return Err("The backup did not include the database.".into());
            }
            saw_database = true;
        }
        zip.start_file(name, backup_file_options(0o600))
            .map_err(|err| format!("Could not save the download: {err}"))?;
        io::copy(&mut entry, &mut zip)
            .map_err(|err| format!("Could not save the download: {err}"))?;
    }
    if !saw_database {
        return Err("The backup did not include the database.".into());
    }
    zip.finish()
        .map_err(|err| format!("Could not save the download: {err}"))?;
    Ok(())
}

fn backup_file_options(mode: u32) -> zip::write::SimpleFileOptions {
    zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .unix_permissions(mode)
}

fn backup_zip_name(path: &Path) -> Result<Option<String>, String> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => {
                let text = part.to_str().ok_or_else(|| {
                    "The backup contained a file name we will not save.".to_string()
                })?;
                if text.is_empty()
                    || text == "."
                    || text == ".."
                    || text.len() > 200
                    || text.contains(['/', '\\', '\0'])
                    || text.chars().any(|character| character.is_control())
                {
                    return Err("The backup contained a file name we will not save.".into());
                }
                parts.push(text.to_string());
            }
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err("The backup contained a file name we will not save.".into());
            }
        }
    }
    match parts.as_slice() {
        [name] if name == "database.sql" => Ok(Some("database.sql".into())),
        [folder, _, ..] if folder == "storage" => Ok(Some(parts.join("/"))),
        _ => Ok(None),
    }
}

struct RemoveFile(PathBuf);

impl Drop for RemoveFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn create_private_file(path: &Path) -> Result<File, String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .map_err(|err| err.to_string())
    }
    #[cfg(not(unix))]
    {
        fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(path)
            .map_err(|err| err.to_string())
    }
}

pub(crate) fn do_request(token: &str, method: &str, path: &str, body: Option<Value>) -> Result<Value, String> {
    let url = format!("{API}{path}");
    let request = match method {
        "GET" => ureq::get(&url),
        "POST" => ureq::post(&url),
        "DELETE" => ureq::delete(&url),
        _ => return Err(format!("Unsupported method {method}.")),
    };
    let response = if let Some(body) = body {
        request
            .set("Authorization", &format!("Bearer {token}"))
            .set("Content-Type", "application/json")
            .send_json(body)
    } else {
        request
            .set("Authorization", &format!("Bearer {token}"))
            .call()
    };
    match response {
        Ok(response) => {
            let text = response.into_string().unwrap_or_default();
            if text.trim().is_empty() {
                Ok(Value::Null)
            } else {
                serde_json::from_str(&text)
                    .map_err(|err| format!("DigitalOcean returned unreadable JSON: {err}"))
            }
        }
        Err(ureq::Error::Status(code, response)) => {
            let text = response.into_string().unwrap_or_default();
            let message = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|value| {
                    value
                        .get("message")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .unwrap_or(text);
            if message.to_lowercase().contains("payment") {
                Err(format!(
                    "{message} Add a card at {BILLING_URL} and try again."
                ))
            } else {
                Err(format!("DigitalOcean returned {code}: {message}"))
            }
        }
        Err(err) => Err(format!("DigitalOcean request failed: {err}")),
    }
}

fn write_config(path: &Path, config: &DeploymentConfig) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    let bytes = serde_json::to_vec_pretty(config).map_err(|err| err.to_string())?;
    write_private_file(path, &bytes)
}

fn read_config(path: &Path) -> Result<DeploymentConfig, String> {
    let text = fs::read_to_string(path).map_err(|err| err.to_string())?;
    serde_json::from_str(&text).map_err(|err| format!("Deployment settings are unreadable: {err}"))
}

pub(crate) fn random_token(len: usize) -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let mut bytes = vec![0u8; len];
    let mut file = File::open("/dev/urandom").expect("urandom");
    file.read_exact(&mut bytes).expect("urandom");
    bytes
        .into_iter()
        .map(|byte| ALPHABET[(byte as usize) % ALPHABET.len()] as char)
        .collect()
}

fn require_https_target(config: &DeploymentConfig) -> Result<(), String> {
    if !app_is_installed(config) || config.ssh_private_key.is_empty() {
        return Err("Finish making your app before you add a domain.".into());
    }
    normalize_domain(&config.domain)?;
    if !acceptable_email(&config.admin_email) {
        return Err("Save the email address you use to sign in before you add a domain.".into());
    }
    Ok(())
}

fn ensure_dns(config: &DeploymentConfig) -> Result<(), String> {
    let domain = normalize_domain(&config.domain)?;
    let app = app_host(&domain);
    let api = api_host(&domain);
    if host_points_at(&app, &config.public_ip) && host_points_at(&api, &config.public_ip) {
        Ok(())
    } else {
        Err(format!(
            "{app} and {api} do not both point at {} yet. Wait a few minutes, then try again.",
            config.public_ip
        ))
    }
}

pub(crate) fn host_points_at(host: &str, ip: &str) -> bool {
    let Ok(expected) = ip.parse::<IpAddr>() else {
        return false;
    };
    match (host, 443).to_socket_addrs() {
        Ok(addrs) => addrs.map(|addr| addr.ip()).any(|found| found == expected),
        Err(_) => false,
    }
}

fn apply_https(
    config: &DeploymentConfig,
    data_dir: &Path,
    key: &Path,
    known_hosts: &Path,
) -> Result<(), String> {
    let domain = normalize_domain(&config.domain)?;
    let user = login_user(config);
    upload_https_script(data_dir, key, known_hosts, &user, &config.public_ip)?;
    ssh_run(
        key,
        known_hosts,
        &user,
        &config.public_ip,
        &format!(
            "APP_HOST={} API_HOST={} PUBLIC_IP={} ADMIN_EMAIL={} bash /opt/fourss/desktop-shell/deploy/https.sh",
            shell_quote(&app_host(&domain)),
            shell_quote(&api_host(&domain)),
            shell_quote(&config.public_ip),
            shell_quote(&config.admin_email),
        ),
    )
    .map_err(|err| format!("https-setup: {err}"))
}

fn upload_https_script(
    data_dir: &Path,
    key: &Path,
    known_hosts: &Path,
    user: &str,
    ip: &str,
) -> Result<(), String> {
    let script_path = data_dir.join("https.sh");
    fs::write(&script_path, HTTPS_SCRIPT).map_err(|err| err.to_string())?;
    place_file(
        key,
        known_hosts,
        user,
        ip,
        &script_path,
        "/opt/fourss/desktop-shell/deploy/https.sh",
        "755",
    )
    .map_err(|err| {
        if err.starts_with("https-setup:") {
            err
        } else {
            format!("https-setup: {err}")
        }
    })
}

pub fn normalize_domain(value: &str) -> Result<String, String> {
    // Accept a pasted address too: https://example.com/, example.com:443, user@example.com.
    let mut domain = value.trim().to_ascii_lowercase();
    if let Some(at) = domain.find("://") {
        domain = domain[at + 3..].to_string();
    }
    if let Some(end) = domain.find(['/', '?', '#']) {
        domain.truncate(end);
    }
    if let Some(at) = domain.rfind('@') {
        domain = domain[at + 1..].to_string();
    }
    if let Some((host, port)) = domain.rsplit_once(':') {
        if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) {
            domain = host.to_string();
        }
    }
    let domain = domain.trim().trim_end_matches('.').to_string();
    if domain.is_empty() {
        return Err("Type the domain you own, such as example.com.".into());
    }
    if domain.len() > 253 || domain.parse::<IpAddr>().is_ok() || !domain_labels_ok(&domain) {
        return Err(format!(
            "\"{}\" is not a domain. Type the domain you own, such as example.com.",
            value.trim()
        ));
    }
    if domain.starts_with("4ss-app.") || domain.starts_with("4ss-app-api.") {
        return Err(
            "Type the domain you own, such as example.com. We add 4ss-app. in front of it.".into(),
        );
    }
    Ok(domain)
}

fn domain_labels_ok(domain: &str) -> bool {
    let labels: Vec<&str> = domain.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let ending = labels.last().copied().unwrap_or("");
    if ending.len() < 2
        || !ending
            .chars()
            .all(|character| character.is_ascii_alphabetic())
    {
        return false;
    }
    labels.iter().all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || character == '-')
    })
}

pub fn app_host(domain: &str) -> String {
    if domain.is_empty() {
        String::new()
    } else {
        format!("4ss-app.{domain}")
    }
}

pub fn api_host(domain: &str) -> String {
    if domain.is_empty() {
        String::new()
    } else {
        format!("4ss-app-api.{domain}")
    }
}

pub(crate) fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

pub(crate) fn nonempty(value: &str) -> Option<&str> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

pub(crate) fn reject_secret_text(label: &str, value: &str) -> Result<(), String> {
    if value
        .chars()
        .any(|character| character.is_control() || character.is_whitespace())
    {
        Err(format!("{label} cannot contain spaces or line breaks."))
    } else if value.len() > 500 {
        Err(format!("{label} is too long."))
    } else {
        Ok(())
    }
}

pub(crate) fn working_message() -> String {
    "Working on making your app. This can take a while. Leave this window open.".into()
}

fn region_is_offered(region: &Value) -> bool {
    if region.get("available").and_then(Value::as_bool) != Some(true) {
        return false;
    }
    region
        .get("sizes")
        .and_then(Value::as_array)
        .map(|sizes| sizes.iter().any(|size| size.as_str() == Some(DROPLET_SIZE)))
        .unwrap_or(false)
}

pub fn plain_failure(message: &str) -> String {
    let lower = message.to_lowercase();
    if lower.contains("point at") {
        return message.to_string();
    }
    if lower.contains("password is required")
        || lower.contains("a terminal is required to read the password")
        || lower.contains("not in the sudoers")
        || lower.contains("not allowed to execute")
    {
        return "That user cannot run commands as root without a password. Use root, or a user that can.".into();
    }
    if lower.contains("permission denied") && lower.contains("publickey") {
        return "The computer refused this key for that user. Check the user name and the private key.".into();
    }
    if lower.contains("host key verification failed")
        || lower.contains("remote host identification has changed")
    {
        return "This computer's SSH identity changed. Forget the computer and save it again."
            .into();
    }
    if lower.contains("https-setup") {
        return "We could not secure the domain. Check that both names point at this computer, then try again.".into();
    }
    let place_unavailable = lower.contains("invalid region")
        || ((lower.contains("region") || lower.contains("size"))
            && (lower.contains("not available") || lower.contains("unavailable")));
    if place_unavailable {
        return "That place is not available. Choose another place close to your team, then try again.".into();
    }
    if lower.contains("not authorized") || lower.contains("returned 403") {
        return "DigitalOcean did not accept this key. Create a new key and choose Full Access, as in the picture.".into();
    }
    if lower.contains("payment") || lower.contains("billing") {
        return format!(
            "DigitalOcean needs a payment card on the account before it can create the computer. Add a card at {BILLING_URL}, then try again."
        );
    }
    if lower.contains("remote command failed")
        || lower.contains("failed to solve")
        || message.len() > 240
    {
        return "We could not finish making your app. Wait a moment, then try again.".into();
    }
    message.to_string()
}

fn shown_email(value: &str) -> String {
    if acceptable_email(value) {
        value.to_string()
    } else {
        String::new()
    }
}

fn effective_from_email(value: &str) -> String {
    let value = value.trim().to_lowercase();
    if value.is_empty() || value == "onboarding@resend.dev" {
        DEFAULT_FROM_EMAIL.to_string()
    } else {
        value
    }
}

pub(crate) fn acceptable_email(value: &str) -> bool {
    valid_sign_in_email(value)
}

fn encryption_key_for_app(current: &str, new_app: bool) -> String {
    if !new_app && !current.trim().is_empty() {
        current.to_string()
    } else {
        random_token(32)
    }
}

fn valid_sign_in_email(value: &str) -> bool {
    let Some((name, domain)) = value.split_once('@') else {
        return false;
    };
    let Some((host, ending)) = domain.rsplit_once('.') else {
        return false;
    };
    !name.is_empty()
        && !host.is_empty()
        && ending.len() >= 2
        && value.len() <= 200
        && !value
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
        && name.chars().all(|character| character.is_ascii())
        && domain
            .chars()
            .all(|character| character.is_ascii() && character != '@')
}

pub(crate) fn valid_region(value: &str) -> bool {
    let mut chars = value.chars();
    matches!(chars.next(), Some(first) if first.is_ascii_lowercase())
        && value.len() <= 32
        && value
            .chars()
            .all(|character| character.is_ascii_lowercase() || character.is_ascii_digit())
}

pub(crate) fn require_ip(value: &str) -> Result<IpAddr, String> {
    value
        .parse()
        .map_err(|_| format!("{value} is not a usable IP address."))
}

const HOST_SERVER: &str = "server";

fn shown_host(config: &DeploymentConfig) -> String {
    if is_own_server(config) {
        HOST_SERVER.into()
    } else {
        "digitalocean".into()
    }
}

fn is_own_server(config: &DeploymentConfig) -> bool {
    config.host == HOST_SERVER
}

fn login_user(config: &DeploymentConfig) -> String {
    if is_own_server(config) {
        let user = config.ssh_user.trim();
        if user.is_empty() {
            "root".into()
        } else {
            user.to_string()
        }
    } else {
        "root".into()
    }
}

fn app_is_installed(config: &DeploymentConfig) -> bool {
    if require_ip(&config.public_ip).is_err() || config.ssh_private_key.is_empty() {
        return false;
    }
    if is_own_server(config) {
        config.installed
    } else {
        config.droplet_id != 0
    }
}

fn deploy_blockers(config: &DeploymentConfig) -> Result<(), String> {
    if is_own_server(config) {
        require_target_ip(&config.public_ip)?;
        if config.ssh_private_key.trim().is_empty() {
            return Err("Choose the private key file.".into());
        }
        if !valid_ssh_user(&login_user(config)) {
            return Err(
                "Type the user name you use to sign in to that computer, such as root.".into(),
            );
        }
    } else {
        require_field(&config.digital_ocean_token, "The DigitalOcean key")?;
        require_field(&config.region, "A place close to your team")?;
    }
    require_field(&config.resend_api_key, "The email key")?;
    if !acceptable_email(&config.admin_email) {
        return Err("Type the email address you will use to sign in.".into());
    }
    if !acceptable_email(&effective_from_email(&config.from_email)) {
        return Err("Type the address people should see when the app emails them.".into());
    }
    Ok(())
}

pub(crate) fn require_target_ip(value: &str) -> Result<IpAddr, String> {
    let address = require_ip(value)?;
    if address.is_unspecified() || address.is_multicast() {
        return Err(format!("{value} is not a usable IP address."));
    }
    Ok(address)
}

pub(crate) fn valid_ssh_user(value: &str) -> bool {
    let mut chars = value.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    value.len() <= 32
        && value.chars().all(|character| {
            character.is_ascii_alphanumeric() || character == '_' || character == '-'
        })
}

pub(crate) fn load_private_key(path: &Path) -> Result<String, String> {
    if !path.is_file() {
        return Err("Choose the private key file.".into());
    }
    let meta = fs::metadata(path).map_err(|_| "Choose the private key file.".to_string())?;
    if meta.len() == 0 || meta.len() > 64 * 1024 {
        return Err("Choose a private key file.".into());
    }
    let text = fs::read_to_string(path).map_err(|_| "Choose a private key file.".to_string())?;
    let trimmed = text.trim();
    if trimmed.contains('\0') || !trimmed.contains("PRIVATE KEY") {
        return Err(
            "Choose the private key, not the public key. The file should say PRIVATE KEY.".into(),
        );
    }
    if trimmed.contains("ENCRYPTED") {
        return Err("This key asks for a password. Choose a key that does not.".into());
    }
    Ok(format!("{trimmed}\n"))
}

pub(crate) fn public_from_private(data_dir: &Path, private_key: &str) -> Result<String, String> {
    let path = write_private_key(data_dir, private_key)?;
    let output = Command::new("ssh-keygen")
        .arg("-y")
        .arg("-P")
        .arg("")
        .arg("-f")
        .arg(&path)
        .output()
        .map_err(|err| format!("ssh-keygen failed: {err}"))?;
    if !output.status.success() {
        return Err(
            "We could not use that private key. Choose a private key that does not ask for a password."
                .into(),
        );
    }
    let public_key = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if !public_key.starts_with("ssh-") {
        return Err(
            "We could not use that private key. Choose a private key that does not ask for a password."
                .into(),
        );
    }
    Ok(public_key)
}

fn remote_command(user: &str, command: &str) -> String {
    if user == "root" {
        command.to_string()
    } else {
        format!("sudo -n bash -c {}", shell_quote(command))
    }
}

fn safe_remote_path(path: &str) -> bool {
    (path.starts_with("/opt/fourss/")
        || path.starts_with("/opt/ticket-runner/")
        || path.starts_with("/tmp/buho-"))
        && !path.contains("..")
        && !path.chars().any(|character| {
            character.is_whitespace() || matches!(character, '\'' | '"' | ';' | '&' | '|')
        })
}

pub(crate) fn place_file(
    key: &Path,
    known_hosts: &Path,
    user: &str,
    ip: &str,
    local: &Path,
    remote_path: &str,
    mode: &str,
) -> Result<(), String> {
    let allowed_root =
        remote_path.starts_with("/opt/fourss/") || remote_path.starts_with("/opt/ticket-runner/");
    if !safe_remote_path(remote_path) || !allowed_root {
        return Err("Could not choose a place for the file.".into());
    }
    if !matches!(mode, "600" | "644" | "755") {
        return Err("Could not set the file permissions.".into());
    }
    let Some((parent, _)) = remote_path.rsplit_once('/') else {
        return Err("Could not choose a place for the file.".into());
    };
    if parent.is_empty() {
        return Err("Could not choose a place for the file.".into());
    }
    if user == "root" {
        ssh_run(
            key,
            known_hosts,
            user,
            ip,
            &format!("mkdir -p {}", shell_quote(parent)),
        )?;
        scp_to(key, known_hosts, user, ip, local, remote_path)?;
        return ssh_run(
            key,
            known_hosts,
            user,
            ip,
            &format!("chmod {mode} {}", shell_quote(remote_path)),
        );
    }
    let stage = format!("/tmp/buho-stage-{}", backup_token());
    if !safe_remote_path(&stage) {
        return Err("Could not choose a place for the file.".into());
    }
    ssh_exec(
        key,
        known_hosts,
        user,
        ip,
        &format!(
            "mkdir -p {} && chmod 700 {}",
            shell_quote(&stage),
            shell_quote(&stage)
        ),
        false,
    )?;
    let staged = format!("{stage}/payload");
    scp_to(key, known_hosts, user, ip, local, &staged)?;
    ssh_run(
        key,
        known_hosts,
        user,
        ip,
        &format!(
            "mkdir -p {} && cp {} {} && chmod {mode} {} && rm -rf {}",
            shell_quote(parent),
            shell_quote(&staged),
            shell_quote(remote_path),
            shell_quote(remote_path),
            shell_quote(&stage),
        ),
    )
}

fn scp_to(
    key: &Path,
    known_hosts: &Path,
    user: &str,
    ip: &str,
    local: &Path,
    remote_path: &str,
) -> Result<(), String> {
    if !safe_remote_path(remote_path) {
        return Err("Could not choose a place for the file.".into());
    }
    let destination = format!("{}:{remote_path}", ssh_destination(user, ip)?);
    let status = scp_command(key, known_hosts)
        .arg(local)
        .arg(&destination)
        .status()
        .map_err(|err| format!("scp failed to start: {err}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("Could not upload the deployment files.".into())
    }
}

fn ssh_destination(user: &str, ip: &str) -> Result<String, String> {
    if !valid_ssh_user(user) {
        return Err("Type the user name you use to sign in to that computer, such as root.".into());
    }
    match require_ip(ip)? {
        IpAddr::V4(address) => Ok(format!("{user}@{address}")),
        IpAddr::V6(address) => Ok(format!("{user}@[{address}]")),
    }
}

pub(crate) fn write_private_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .map_err(|err| err.to_string())?;
        file.write_all(bytes).map_err(|err| err.to_string())?;
    }
    #[cfg(not(unix))]
    {
        fs::write(path, bytes).map_err(|err| err.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    #[test]
    fn domains_can_be_pasted_as_addresses() {
        for typed in [
            "example.com",
            " Example.COM. ",
            "https://example.com/",
            "http://example.com:8000/path?x=1",
            "example.com/",
        ] {
            assert_eq!(super::normalize_domain(typed).unwrap(), "example.com", "{typed}");
        }
        let bad = super::normalize_domain("not a domain").unwrap_err();
        assert!(bad.contains("\"not a domain\""), "{bad}");
        assert!(super::normalize_domain("").is_err());
        assert!(super::normalize_domain("https://203.0.113.5/").is_err());
    }

    #[test]
    fn remote_paths_allow_both_apps_and_nothing_else() {
        assert!(super::safe_remote_path("/opt/fourss/desktop-shell/deploy/.env"));
        assert!(super::safe_remote_path("/opt/ticket-runner/.env"));
        assert!(super::safe_remote_path("/opt/ticket-runner/docker-compose.yml"));
        assert!(super::safe_remote_path("/tmp/buho-stage-abc/payload"));
        assert!(!super::safe_remote_path("/opt/ticket-runner/../etc/passwd"));
        assert!(!super::safe_remote_path("/etc/ticket-runner/.env"));
        assert!(!super::safe_remote_path("/opt/ticket-runner/a b"));
    }

    use super::*;

    #[test]
    fn first_read_writes_an_empty_configuration() {
        let dir = std::env::temp_dir().join(format!("shell-deploy-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let config = ensure_config(&dir).unwrap();
        assert!(config.digital_ocean_token.is_empty());
        assert!(config.resend_api_key.is_empty());
        assert!(config.public_ip.is_empty());
        assert_eq!(config.region, "nyc3");
        assert!(config_path(&dir).is_file());
        let again = ensure_config(&dir).unwrap();
        assert_eq!(again, config);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_window_does_not_receive_saved_secrets() {
        let mut config = DeploymentConfig::default();
        config.digital_ocean_token = "dop_v1_secret".into();
        config.resend_api_key = "re_secret".into();
        config.ssh_private_key = "private-key".into();
        config.db_password = "db-secret".into();
        config.encryption_key = "enc-secret".into();
        config.secret_key = "jwt-secret".into();
        config.admin_password = "admin-secret".into();
        config.public_ip = "203.0.113.10".into();
        let view = view(config, "", false);
        let json = serde_json::to_string(&view).unwrap();
        assert!(view.has_digital_ocean_token);
        assert!(view.has_resend_api_key);
        assert_eq!(view.admin_password, "admin-secret");
        assert!(!json.contains("dop_v1_secret"));
        assert!(!json.contains("re_secret"));
        assert!(!json.contains("private-key"));
        assert!(!json.contains("db-secret"));
        assert!(!json.contains("enc-secret"));
        assert!(!json.contains("jwt-secret"));
        assert!(view.has_ssh_key);
        assert!(!view.installed);
        assert_eq!(view.host, "digitalocean");
    }

    #[test]
    fn an_empty_token_does_not_erase_the_saved_one() {
        let dir = std::env::temp_dir().join(format!("shell-deploy-keep-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        save_input(
            &dir,
            DeploymentInput {
                digital_ocean_token: "dop_v1_secret".into(),
                resend_api_key: String::new(),
                from_email: String::new(),
                admin_email: String::new(),
                region: "nyc3".into(),
                size: "ignored".into(),
            },
        )
        .unwrap();
        let kept = save_input(
            &dir,
            DeploymentInput {
                digital_ocean_token: String::new(),
                resend_api_key: "re_secret".into(),
                from_email: String::new(),
                admin_email: String::new(),
                region: "sfo3".into(),
                size: String::new(),
            },
        )
        .unwrap();
        assert_eq!(kept.digital_ocean_token, "dop_v1_secret");
        assert_eq!(kept.resend_api_key, "re_secret");
        assert_eq!(kept.region, "sfo3");
        assert_eq!(kept.size, DROPLET_SIZE);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_sign_in_email_is_saved_and_a_blank_one_does_not_erase_it() {
        let dir = std::env::temp_dir().join(format!("shell-deploy-email-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let saved = save_input(
            &dir,
            DeploymentInput {
                digital_ocean_token: String::new(),
                resend_api_key: String::new(),
                from_email: String::new(),
                admin_email: "Owner@Example.com".into(),
                region: String::new(),
                size: String::new(),
            },
        )
        .unwrap();
        assert_eq!(saved.admin_email, "owner@example.com");
        assert_eq!(
            view(saved.clone(), "", false).admin_email,
            "owner@example.com"
        );
        let kept = save_input(
            &dir,
            DeploymentInput {
                digital_ocean_token: String::new(),
                resend_api_key: String::new(),
                from_email: String::new(),
                admin_email: String::new(),
                region: String::new(),
                size: String::new(),
            },
        )
        .unwrap();
        assert_eq!(kept.admin_email, "owner@example.com");
        let rejected = save_input(
            &dir,
            DeploymentInput {
                digital_ocean_token: String::new(),
                resend_api_key: String::new(),
                from_email: String::new(),
                admin_email: "admin@localhost".into(),
                region: String::new(),
                size: String::new(),
            },
        );
        assert!(rejected.is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_sending_address_is_saved_and_the_placeholder_is_refused() {
        let dir = std::env::temp_dir().join(format!("shell-deploy-from-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let saved = save_input(
            &dir,
            DeploymentInput {
                digital_ocean_token: String::new(),
                resend_api_key: String::new(),
                from_email: "Notes@Example.com".into(),
                admin_email: String::new(),
                region: String::new(),
                size: String::new(),
            },
        )
        .unwrap();
        assert_eq!(saved.from_email, "notes@example.com");
        assert_eq!(view(saved, "", false).from_email, "notes@example.com");
        assert_eq!(
            view(DeploymentConfig::default(), "", false).from_email,
            DEFAULT_FROM_EMAIL
        );
        let replaced = save_input(
            &dir,
            DeploymentInput {
                digital_ocean_token: String::new(),
                resend_api_key: String::new(),
                from_email: "onboarding@resend.dev".into(),
                admin_email: String::new(),
                region: String::new(),
                size: String::new(),
            },
        )
        .unwrap();
        assert_eq!(replaced.from_email, DEFAULT_FROM_EMAIL);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn each_new_app_gets_its_own_encryption_key() {
        let first = encryption_key_for_app("", true);
        let second = encryption_key_for_app("", true);
        assert_ne!(first, second);
        assert_eq!(
            encryption_key_for_app("kept-key-for-this-app", false),
            "kept-key-for-this-app"
        );
        assert_ne!(
            encryption_key_for_app("kept-key-for-this-app", true),
            "kept-key-for-this-app"
        );
    }

    #[test]
    fn an_unavailable_place_is_explained_in_plain_language() {
        let message =
            plain_failure("DigitalOcean returned 422: Size is not available in this region.");
        assert!(message.contains("Choose another place"));
        assert!(!message.contains("422"));
        assert!(!region_is_offered(&json!({
            "slug": "nyc1",
            "available": true,
            "sizes": ["s-1vcpu-1gb"]
        })));
        assert!(region_is_offered(&json!({
            "slug": "nyc3",
            "available": true,
            "sizes": ["s-2vcpu-4gb"]
        })));
    }

    #[test]
    fn file_links_use_the_public_api_address() {
        let mut config = DeploymentConfig::default();
        config.public_ip = "203.0.113.10".into();
        let env = droplet_env(&config);
        assert!(env.contains("API_PUBLIC_URL=http://203.0.113.10:3012\n"));
        assert!(env.contains("FRONTEND_URL=http://203.0.113.10\n"));
        assert!(!env.contains("localhost"));
    }

    #[test]
    fn the_highest_numbered_tag_is_chosen() {
        let tags = vec![
            "latest".into(),
            "7.9.0".into(),
            "7.10.0".into(),
            "7.3.0".into(),
            "main".into(),
        ];
        assert_eq!(highest_version(&tags).as_deref(), Some("7.10.0"));
        let compose = pinned_compose("7.3.0", "1.0.0");
        assert!(compose.contains("techfa22/fourss-api:7.3.0"));
        assert!(compose.contains("techfa22/fourss-ui:1.0.0"));
        assert!(!compose.contains("techfa22/fourss-api:latest"));
        assert!(!compose.contains("techfa22/fourss-ui:latest"));
    }

    #[test]
    fn a_domain_is_saved_until_the_records_are_secured() {
        let dir = std::env::temp_dir().join(format!("shell-deploy-domain-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut config = ensure_config(&dir).unwrap();
        config.public_ip = "203.0.113.10".into();
        config.https_ready = true;
        write_config(&config_path(&dir), &config).unwrap();
        assert!(save_domain(&dir, "example").is_err());
        assert!(save_domain(&dir, "4ss-app.example.com").is_err());
        let saved = save_domain(&dir, "Example.COM.").unwrap();
        assert_eq!(saved.domain, "example.com");
        assert!(!saved.https_ready);
        assert_eq!(app_host(&saved.domain), "4ss-app.example.com");
        assert_eq!(api_host(&saved.domain), "4ss-app-api.example.com");
        assert_eq!(view(saved, "", false).app_url, "http://203.0.113.10");
        let mut ready = ensure_config(&dir).unwrap();
        ready.https_ready = true;
        write_config(&config_path(&dir), &ready).unwrap();
        let kept = save_domain(&dir, "example.com").unwrap();
        assert!(kept.https_ready);
        assert_eq!(view(kept, "", false).app_url, "https://4ss-app.example.com");
        let changed = save_domain(&dir, "other.example").unwrap();
        assert!(!changed.https_ready);
        let removed = delete_droplet(&dir).unwrap();
        assert!(removed.public_ip.is_empty());
        assert!(!removed.https_ready);
        assert_eq!(removed.domain, "other.example");
        let message = plain_failure("https-setup: Remote command failed: certbot failed");
        assert!(message.contains("could not secure the domain"));
        assert!(!message.contains("certbot"));
        let waiting = plain_failure(
            "4ss-app.example.com and 4ss-app-api.example.com do not both point at 203.0.113.10 yet.",
        );
        assert!(waiting.contains("point at"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_older_setup_file_still_opens() {
        let dir = std::env::temp_dir().join(format!("shell-deploy-old-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(config_path(&dir), "{\"region\":\"sfo3\"}").unwrap();
        let config = ensure_config(&dir).unwrap();
        assert_eq!(config.region, "sfo3");
        assert!(config.domain.is_empty());
        assert!(!config.https_ready);
        assert!(config.host.is_empty());
        assert!(!config.installed);
        assert_eq!(view(config, "", false).host, "digitalocean");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_finished_setup_can_be_copied_somewhere_else() {
        let dir = std::env::temp_dir().join(format!("shell-deploy-export-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut config = ensure_config(&dir).unwrap();
        config.public_ip = "203.0.113.10".into();
        config.droplet_id = 42;
        config.ssh_private_key = "private-key".into();
        config.admin_password = "sign-in-secret".into();
        write_config(&config_path(&dir), &config).unwrap();
        let destination = dir.join("copy.json");
        export_configuration(&dir, &destination).unwrap();
        let copy = fs::read_to_string(&destination).unwrap();
        assert!(copy.contains("sign-in-secret"));
        assert!(export_configuration(&dir, &config_path(&dir)).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_backup_waits_until_the_app_exists() {
        let dir = std::env::temp_dir().join(format!("shell-deploy-backup-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let destination = dir.join("backup.zip");
        assert_eq!(
            download_backup(&dir, Path::new("")).unwrap_err(),
            "Choose where to save the download."
        );
        ensure_config(&dir).unwrap();
        assert_eq!(
            download_backup(&dir, &config_path(&dir)).unwrap_err(),
            "Choose a different file for the download."
        );
        assert_eq!(
            download_backup(&dir, &destination).unwrap_err(),
            "Finish making your app before you download your database and files."
        );
        assert!(!destination.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_backup_command_keeps_the_database_password_on_the_server() {
        let script = backup_remote_script("/tmp/buho-backup-abcDEF12.tar").unwrap();
        assert!(script.contains("sh -c 'exec mysqldump -uroot -p\"$MYSQL_ROOT_PASSWORD\""));
        assert!(script.contains("--single-transaction"));
        assert!(script.contains("/app/storage/."));
        assert!(script.contains("'/tmp/buho-backup-abcDEF12.tar'"));
        assert!(!script.contains("DB_PASSWORD"));
        let command = backup_command("/tmp/buho-backup-abcDEF12.tar").unwrap();
        assert!(command.starts_with("bash -c '"));
        assert!(command.contains("p\"$MYSQL_ROOT_PASSWORD\""));
        assert!(!command.contains("DB_PASSWORD"));
        assert!(backup_command("/tmp/buho-backup-abc.tar;rm").is_err());
        assert!(backup_command("/etc/passwd").is_err());
        assert_eq!(
            shown_backup_error("Remote command failed: The app is not running.".into()),
            "The app is not running on that computer yet. Wait until it is ready, then try again."
        );
        assert_eq!(
            shown_backup_error("Remote command failed: mysqldump denied".into()),
            "We could not download your database and files. Wait a moment, then try again."
        );
        assert_eq!(
            shown_backup_error(
                "Finish making your app before you download your database and files.".into(),
            ),
            "Finish making your app before you download your database and files."
        );
    }

    #[test]
    fn a_backup_zip_holds_the_database_and_storage_files() {
        let dir = std::env::temp_dir().join(format!("shell-deploy-zip-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let bundle = dir.join("bundle.tar");
        let destination = dir.join("backup.zip");
        write_sample_tar(
            &bundle,
            &[
                ("database.sql", b"CREATE TABLE documents;\n"),
                ("storage/notes.txt", b"hello"),
                ("storage/nested/page.txt", b"page"),
            ],
        );
        pack_backup(&bundle, &destination).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&destination).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let file = File::open(&destination).unwrap();
        let mut zip = zip::ZipArchive::new(file).unwrap();
        let mut names: Vec<String> = zip.file_names().map(str::to_string).collect();
        names.sort();
        assert_eq!(
            names,
            vec![
                "database.sql".to_string(),
                "storage/".to_string(),
                "storage/nested/page.txt".to_string(),
                "storage/notes.txt".to_string(),
            ]
        );
        let mut dump = String::new();
        zip.by_name("database.sql")
            .unwrap()
            .read_to_string(&mut dump)
            .unwrap();
        assert_eq!(dump, "CREATE TABLE documents;\n");
        let stored = zip.by_name("database.sql").unwrap().unix_mode().unwrap();
        assert_eq!(stored & 0o777, 0o600);
        assert_eq!(
            backup_zip_name(Path::new("../secret.txt")).unwrap_err(),
            "The backup contained a file name we will not save."
        );
        assert!(backup_zip_name(Path::new("storage/../../secret.txt")).is_err());
        assert!(backup_zip_name(Path::new("/etc/passwd")).is_err());
        assert_eq!(backup_zip_name(Path::new("other.txt")).unwrap(), None);

        write_sample_tar(&bundle, &[("database.sql", b"")]);
        assert!(pack_backup(&bundle, &destination).is_err());
        assert!(!destination.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_replaced_private_key_does_not_keep_the_old_public_key() {
        let dir = std::env::temp_dir().join(format!("shell-deploy-key-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let ssh = dir.join("ssh");
        fs::create_dir_all(&ssh).unwrap();
        fs::write(
            ssh.join("id_ed25519.pub"),
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOldKey documents-shell\n",
        )
        .unwrap();
        fs::write(ssh.join("id_ed25519-cert.pub"), "cert\n").unwrap();
        let written =
            write_private_key(&dir, "-----BEGIN OPENSSH PRIVATE KEY-----\nnew\n").unwrap();
        assert_eq!(
            fs::read_to_string(&written).unwrap(),
            "-----BEGIN OPENSSH PRIVATE KEY-----\nnew\n"
        );
        assert!(!ssh.join("id_ed25519.pub").exists());
        assert!(!ssh.join("id_ed25519-cert.pub").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_imported_computer_is_reached_with_its_own_user_and_key() {
        let dir = std::env::temp_dir().join(format!("shell-deploy-server-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let key = dir.join("id_ed25519");
        fs::create_dir_all(&dir).unwrap();
        let created = Command::new("ssh-keygen")
            .args([
                "-t",
                "ed25519",
                "-f",
                &key.to_string_lossy(),
                "-N",
                "",
                "-C",
                "buho-test",
            ])
            .status()
            .unwrap();
        assert!(created.success());
        let saved = save_own_server(&dir, " 203.0.113.10 ", " ubuntu ", &key).unwrap();
        assert_eq!(saved.host, "server");
        assert_eq!(saved.public_ip, "203.0.113.10");
        assert_eq!(saved.ssh_user, "ubuntu");
        assert!(saved.ssh_private_key.contains("PRIVATE KEY"));
        assert!(saved.ssh_public_key.starts_with("ssh-ed25519"));
        assert!(!saved.installed);
        let seen = view(saved.clone(), "", false);
        let json = serde_json::to_string(&seen).unwrap();
        assert_eq!(seen.host, "server");
        assert_eq!(seen.ssh_user, "ubuntu");
        assert!(seen.has_ssh_key);
        assert!(!seen.installed);
        assert!(!json.contains("PRIVATE KEY"));
        let kept = save_own_server(&dir, "203.0.113.10", "deploy", Path::new("")).unwrap();
        assert_eq!(kept.ssh_user, "deploy");
        assert_eq!(kept.ssh_private_key, saved.ssh_private_key);
        assert!(save_own_server(&dir, "example.com", "root", &key).is_err());
        assert!(save_own_server(&dir, "203.0.113.10", "root;id", Path::new("")).is_err());
        assert!(save_own_server(&dir, "203.0.113.11", "root", &key.with_extension("pub")).is_err());
        let encrypted = dir.join("encrypted");
        fs::copy(&key, &encrypted).unwrap();
        let locked = Command::new("ssh-keygen")
            .args([
                "-p",
                "-f",
                &encrypted.to_string_lossy(),
                "-P",
                "",
                "-N",
                "secret",
            ])
            .status()
            .unwrap();
        assert!(locked.success());
        assert!(save_own_server(&dir, "203.0.113.11", "root", &encrypted).is_err());

        let mut config = ensure_config(&dir).unwrap();
        config.resend_api_key = "re_test".into();
        config.admin_email = "owner@example.com".into();
        config.from_email = "notes@example.com".into();
        assert!(deploy_blockers(&config).is_ok());
        config.digital_ocean_token.clear();
        assert!(deploy_blockers(&config).is_ok());
        let mut digitalocean = DeploymentConfig::default();
        digitalocean.resend_api_key = "re_test".into();
        digitalocean.admin_email = "owner@example.com".into();
        digitalocean.from_email = "notes@example.com".into();
        digitalocean.region = "nyc3".into();
        assert!(deploy_blockers(&digitalocean).is_err());

        assert_eq!(
            ssh_destination("ubuntu", "203.0.113.10").unwrap(),
            "ubuntu@203.0.113.10"
        );
        assert_eq!(ssh_destination("root", "::1").unwrap(), "root@[::1]");
        assert!(ssh_destination("root;id", "203.0.113.10").is_err());
        assert_eq!(remote_command("root", "echo 'hi'"), "echo 'hi'");
        assert_eq!(
            remote_command("ubuntu", "echo 'hi'"),
            "sudo -n bash -c 'echo '\\''hi'\\'''"
        );
        let sudo = plain_failure("Remote command failed: sudo: a password is required");
        assert!(sudo.contains("without a password"));
        assert!(!sudo.contains("sudo:"));

        config.droplet_id = 9;
        write_config(&config_path(&dir), &config).unwrap();
        assert!(save_host(&dir, "digitalocean").is_err());
        config.droplet_id = 0;
        config.installed = true;
        config.encryption_key = "kept-key".into();
        write_config(&config_path(&dir), &config).unwrap();
        assert!(save_host(&dir, "digitalocean").is_err());
        let forgotten = delete_droplet(&dir).unwrap();
        assert!(forgotten.public_ip.is_empty());
        assert!(forgotten.ssh_private_key.is_empty());
        assert!(!forgotten.installed);
        assert_eq!(forgotten.encryption_key, "kept-key");
        assert_eq!(forgotten.host, "server");
        let switched = save_host(&dir, "digitalocean").unwrap();
        assert_eq!(switched.host, "digitalocean");
        let _ = fs::remove_dir_all(&dir);
    }

    fn write_sample_tar(path: &Path, files: &[(&str, &[u8])]) {
        let mut builder = tar::Builder::new(Vec::new());
        for (name, bytes) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder.append_data(&mut header, *name, *bytes).unwrap();
        }
        fs::write(path, builder.into_inner().unwrap()).unwrap();
    }
}
