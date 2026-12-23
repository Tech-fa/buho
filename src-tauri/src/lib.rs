mod agent_context;
mod app_file;
mod app_mcp;
mod app_runs;
mod app_update;
mod apps;
mod browser;
mod catalog;
mod chats;
mod control;
mod deploy;
mod engine;
mod harness;
mod host;
mod http_gate;
mod journal;
mod llm_key;
mod permissions;
mod remote_run;
mod sandbox;
mod server;
mod server_link;
mod settings;
mod tabs;
mod terminal;
mod ticket_runner;
mod vault;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use control::{BridgeTarget, public_app_url, remembered_app_url, serve_control};
use host::HostExecutor;
use serde::Serialize;
use serde_json::Value;
use server::{ServerHandle, Session, serve_local};
use settings::{
    APP_NAME, AppView, LoadedUi, empty_view, load_ui, prepare_ui_dir, remember_ui_path,
    remembered_ui_path, save_values, view,
};
use tauri::menu::{Menu, PredefinedMenuItem, Submenu};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};
use terminal::{TerminalHost, TerminalInfo, agent_env};

use deploy::{DeploymentInput, DeploymentView};

struct Shell {
    shared: Arc<Mutex<Session>>,
    server: ServerHandle,
    data_dir: PathBuf,
    app_url: Mutex<String>,
    mcp_url: Mutex<String>,
    mcp_token: Mutex<String>,
    deploy_status: Arc<Mutex<String>>,
    deploy_running: Arc<AtomicBool>,
    backup_running: AtomicBool,
    ticket_runner_status: Arc<Mutex<String>>,
    ticket_runner_running: Arc<AtomicBool>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ShellState {
    #[serde(flatten)]
    view: AppView,
    server_url: String,
    data_dir: String,
    app_url: String,
    mcp_url: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SaveOutcome {
    state: ShellState,
    field_errors: std::collections::BTreeMap<String, String>,
    message: String,
}

fn requested_ui() -> Option<(PathBuf, String)> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--ui" {
            return args
                .next()
                .map(|path| (PathBuf::from(path), "argument".into()));
        }
        if let Some(path) = arg.strip_prefix("--ui=") {
            return Some((PathBuf::from(path), "argument".into()));
        }
    }
    std::env::var_os("APP_SHELL_UI").map(|path| (PathBuf::from(path), "environment".into()))
}

impl Shell {
    fn start(data_dir: PathBuf, requested: Option<(PathBuf, String)>) -> Result<Shell, String> {
        std::fs::create_dir_all(&data_dir)
            .map_err(|err| format!("Could not create the app data folder: {err}"))?;
        deploy::ensure_config(&data_dir)?;
        let (ui_dir, ui_source, loaded, status) = select_ui(&data_dir, requested)?;
        let shared = Arc::new(Mutex::new(Session {
            ui_dir,
            ui_source,
            loaded,
            status,
        }));
        let server = serve_local(Arc::clone(&shared))?;
        Ok(Shell {
            shared,
            server,
            app_url: Mutex::new(remembered_app_url(&data_dir).unwrap_or_default()),
            data_dir,
            mcp_url: Mutex::new(String::new()),
            mcp_token: Mutex::new(String::new()),
            deploy_status: Arc::new(Mutex::new(String::new())),
            deploy_running: Arc::new(AtomicBool::new(false)),
            backup_running: AtomicBool::new(false),
            ticket_runner_status: Arc::new(Mutex::new(String::new())),
            ticket_runner_running: Arc::new(AtomicBool::new(false)),
        })
    }

    fn deployment_view(&self) -> Result<DeploymentView, String> {
        let config = deploy::ensure_config(&self.data_dir)?;
        let status = self
            .deploy_status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        Ok(deploy::view(
            config,
            &status,
            self.deploy_running.load(Ordering::SeqCst),
        ))
    }

    pub(crate) fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub(crate) fn catalog(&self) -> Result<catalog::CatalogView, String> {
        let status = self
            .deploy_status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        catalog::catalog_view(
            &self.data_dir,
            &status,
            self.deploy_running.load(Ordering::SeqCst),
            &self.ticket_runner_view()?,
        )
    }

    fn ticket_runner_view(&self) -> Result<ticket_runner::TicketRunnerView, String> {
        let config = ticket_runner::ensure_config(&self.data_dir)?;
        let status = self
            .ticket_runner_status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        Ok(ticket_runner::view(
            &config,
            ticket_runner::has_digital_ocean_token(&self.data_dir),
            &status,
            self.ticket_runner_running.load(Ordering::SeqCst),
        ))
    }

    fn session_state(&self, session: &Session) -> ShellState {
        let mut state = state_from(session, &self.server.url, &self.data_dir);
        state.app_url = self
            .app_url
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        state.mcp_url = self
            .mcp_url
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        state
    }

    fn set_mcp_url(&self, url: String) {
        *self
            .mcp_url
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = url;
    }

    fn set_mcp_token(&self, token: String) {
        *self
            .mcp_token
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = token;
    }

    fn app_url(&self) -> String {
        self.app_url
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn remember_opened_url(&self, url: &str) -> Result<(), String> {
        control::remember_app_url(&self.data_dir, url)?;
        *self
            .app_url
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = url.to_string();
        Ok(())
    }

    fn snapshot(&self) -> ShellState {
        let session = self
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.session_state(&session)
    }

    fn set_ui_path(&self, path: PathBuf) -> Result<ShellState, String> {
        let (ui_dir, loaded) = try_load(&self.data_dir, &path)?;
        remember_ui_path(&self.data_dir, &ui_dir)?;
        let mut session = self
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        session.ui_dir = Some(ui_dir);
        session.ui_source = "saved".into();
        session.loaded = Some(loaded);
        session.status.clear();
        Ok(self.session_state(&session))
    }

    fn save(&self, values: Value) -> SaveOutcome {
        let mut session = self
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let saved = match session.loaded.as_mut() {
            Some(loaded) => save_values(&self.data_dir, loaded, &values),
            None => Err(std::collections::BTreeMap::from([(
                String::new(),
                "Choose a web app bundle first.".into(),
            )])),
        };
        match saved {
            Ok(()) => SaveOutcome {
                state: self.session_state(&session),
                field_errors: std::collections::BTreeMap::new(),
                message: String::new(),
            },
            Err(errors) => {
                let message = errors.get("").cloned().unwrap_or_default();
                let field_errors = errors
                    .into_iter()
                    .filter(|(key, _)| !key.is_empty())
                    .collect();
                SaveOutcome {
                    state: self.session_state(&session),
                    field_errors,
                    message,
                }
            }
        }
    }
}

fn state_from(session: &Session, server_url: &str, data_dir: &Path) -> ShellState {
    let view = match (session.ui_dir.as_ref(), session.loaded.as_ref()) {
        (Some(ui_dir), Some(loaded)) => view(ui_dir, &session.ui_source, loaded, &session.status),
        _ => empty_view(&session.status),
    };
    ShellState {
        view,
        server_url: server_url.into(),
        data_dir: data_dir.display().to_string(),
        app_url: String::new(),
        mcp_url: String::new(),
    }
}

fn select_ui(
    data_dir: &Path,
    requested: Option<(PathBuf, String)>,
) -> Result<(Option<PathBuf>, String, Option<LoadedUi>, String), String> {
    let mut errors = Vec::new();
    if let Some((path, source)) = requested {
        match try_load(data_dir, &path) {
            Ok((ui_dir, loaded)) => {
                let _ = remember_ui_path(data_dir, &ui_dir);
                return Ok((Some(ui_dir), source, Some(loaded), String::new()));
            }
            Err(err) => errors.push(err),
        }
    }
    if let Some(path) = remembered_ui_path(data_dir) {
        match try_load(data_dir, &path) {
            Ok((ui_dir, loaded)) => {
                return Ok((Some(ui_dir), "saved".into(), Some(loaded), String::new()));
            }
            Err(err) => errors.push(format!("Saved web app bundle: {err}")),
        }
    }
    Ok((None, "none".into(), None, errors.join(" ")))
}

fn try_load(data_dir: &Path, path: &Path) -> Result<(PathBuf, LoadedUi), String> {
    let ui_dir = prepare_ui_dir(path)?;
    let loaded = load_ui(data_dir, &ui_dir)?;
    Ok((ui_dir, loaded))
}

pub(crate) fn fourss_endpoints(app: &AppHandle) -> Option<(String, Option<String>)> {
    let shell = app.try_state::<Shell>()?;
    let config = deploy::load_config(shell.data_dir())?;
    let view = deploy::view(config, "", false);
    let instance = catalog::from_deployment(&view)
        .instances
        .into_iter()
        .next()?;
    let app_url = instance
        .app_url
        .filter(|value| !value.trim().is_empty())?;
    let api_url = instance.api_url.filter(|value| !value.trim().is_empty());
    Some((app_url, api_url))
}

fn agent_environment(shell: &Shell) -> Vec<(String, String)> {
    let mut env = {
        let session = shell
            .shared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        session
            .loaded
            .as_ref()
            .map(|loaded| agent_env(&loaded.stored))
            .unwrap_or_else(|| agent_env(&serde_json::Map::new()))
    };
    let app_url = shell.app_url();
    let mcp_url = shell
        .mcp_url
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    if !app_url.is_empty() {
        env.push(("APP_URL".into(), app_url));
    }
    let mcp_token = shell
        .mcp_token
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    if !mcp_url.is_empty() {
        let authed = if mcp_token.is_empty() {
            mcp_url
        } else {
            format!("{mcp_url}?token={mcp_token}")
        };
        let tools = authed.replacen("/mcp?", "/tools.json?", 1);
        env.push(("APP_MCP_URL".into(), authed));
        env.push(("APP_TOOLS_URL".into(), tools));
    }
    env
}

fn install_menu(app: &AppHandle) -> tauri::Result<()> {
    let edit_menu = Submenu::with_items(
        app,
        "Edit",
        true,
        &[
            &PredefinedMenuItem::undo(app, None)?,
            &PredefinedMenuItem::redo(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::cut(app, None)?,
            &PredefinedMenuItem::copy(app, None)?,
            &PredefinedMenuItem::paste(app, None)?,
            &PredefinedMenuItem::select_all(app, None)?,
        ],
    )?;
    app.set_menu(Menu::with_items(app, &[&edit_menu])?)?;
    Ok(())
}

#[tauri::command]
fn shell_state(shell: tauri::State<Shell>) -> ShellState {
    shell.snapshot()
}

#[tauri::command]
fn catalog_view(shell: tauri::State<Shell>) -> Result<catalog::CatalogView, String> {
    journal::logged("apps", shell.catalog())
}

/// Instance id -> whether that app answered its last health check.
#[tauri::command]
fn app_health(shell: tauri::State<Shell>) -> std::collections::HashMap<String, bool> {
    match shell.catalog() {
        Ok(view) => catalog::instance_health(&view),
        Err(_) => std::collections::HashMap::new(),
    }
}

#[tauri::command]
fn ticket_runner_state(shell: tauri::State<Shell>) -> Result<ticket_runner::TicketRunnerView, String> {
    journal::logged("read ticket runner", shell.ticket_runner_view())
}

#[tauri::command]
fn save_ticket_runner(
    shell: tauri::State<Shell>,
    input: ticket_runner::TicketRunnerInput,
) -> Result<ticket_runner::TicketRunnerView, String> {
    journal::logged_plain(
        "save ticket runner",
        ticket_runner::save_input(&shell.data_dir, input),
    )?;
    journal::logged("read ticket runner", shell.ticket_runner_view())
}

#[tauri::command]
fn save_ticket_runner_domain(
    shell: tauri::State<Shell>,
    domain: String,
) -> Result<ticket_runner::TicketRunnerView, String> {
    journal::logged_plain(
        "ticket runner domain",
        ticket_runner::save_domain(&shell.data_dir, &domain),
    )?;
    journal::logged("read ticket runner", shell.ticket_runner_view())
}

#[tauri::command]
fn save_ticket_runner_host(
    shell: tauri::State<Shell>,
    host: String,
) -> Result<ticket_runner::TicketRunnerView, String> {
    if shell.ticket_runner_running.load(Ordering::SeqCst) {
        return journal::logged("ticket runner host", Err("Wait for ticket runner to finish first.".into()));
    }
    journal::logged_plain("ticket runner host", ticket_runner::save_host(&shell.data_dir, &host))?;
    journal::logged("read ticket runner", shell.ticket_runner_view())
}

/// Saves your own computer for ticket runner. The private key is read from `key_path` here, in Rust.
#[tauri::command]
fn save_ticket_runner_server(
    shell: tauri::State<Shell>,
    ip: String,
    user: String,
    key_path: String,
) -> Result<ticket_runner::TicketRunnerView, String> {
    if shell.ticket_runner_running.load(Ordering::SeqCst) {
        return journal::logged("ticket runner computer", Err("Wait for ticket runner to finish first.".into()));
    }
    journal::logged_plain(
        "ticket runner computer",
        ticket_runner::save_own_server(&shell.data_dir, &ip, &user, Path::new(key_path.trim())),
    )?;
    journal::logged("read ticket runner", shell.ticket_runner_view())
}

#[tauri::command]
fn delete_ticket_runner_server(
    shell: tauri::State<Shell>,
) -> Result<ticket_runner::TicketRunnerView, String> {
    if shell.ticket_runner_running.load(Ordering::SeqCst) {
        return journal::logged(
            "remove ticket runner",
            Err("Wait until we finish working on ticket runner.".into()),
        );
    }
    journal::logged_plain(
        "remove ticket runner",
        ticket_runner::delete_server(&shell.data_dir),
    )?;
    journal::logged("read ticket runner", shell.ticket_runner_view())
}

/// Runs a ticket-runner job (deploy or HTTPS) on its own thread, with its own status and running flag, so it
/// never blocks or is blocked by a Fourss deploy.
fn start_ticket_runner_job(
    app: AppHandle,
    shell: &Shell,
    label: &'static str,
    job: fn(&Path, &mut dyn FnMut(String)) -> Result<ticket_runner::TicketRunnerConfig, String>,
) -> Result<ticket_runner::TicketRunnerView, String> {
    if shell
        .ticket_runner_running
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return journal::logged(label, Err("We are already working on ticket runner.".into()));
    }
    let data_dir = shell.data_dir.clone();
    let status = Arc::clone(&shell.ticket_runner_status);
    let running = Arc::clone(&shell.ticket_runner_running);
    status
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
    std::thread::spawn(move || {
        let mut report = |message: String| {
            let mut slot = status.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            *slot = message;
            let _ = app.emit("ticket-runner-status", slot.clone());
            let _ = app.emit("catalog-updated", ());
        };
        let outcome = job(&data_dir, &mut report);
        let message = match outcome {
            Ok(_) => ticket_runner::READY.to_string(),
            Err(err) => {
                journal::write(label, &err);
                ticket_runner::plain_failure(&err)
            }
        };
        *status.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = message.clone();
        running.store(false, Ordering::SeqCst);
        let _ = app.emit("ticket-runner-status", message);
        let _ = app.emit("catalog-updated", ());
    });
    journal::logged("read ticket runner", shell.ticket_runner_view())
}

#[tauri::command]
fn start_ticket_runner_deploy(
    app: AppHandle,
    shell: tauri::State<Shell>,
) -> Result<ticket_runner::TicketRunnerView, String> {
    start_ticket_runner_job(app, &shell, "deploy ticket runner", ticket_runner::provision)
}

/// Async: these sign in to the server over SSH, which can take a few seconds.
#[tauri::command(async)]
fn ticket_runner_updates(shell: tauri::State<Shell>) -> Result<ticket_runner::ServerUpdates, String> {
    if shell.ticket_runner_running.load(Ordering::SeqCst) {
        return Ok(ticket_runner::ServerUpdates::default());
    }
    journal::logged_plain("ticket runner updates", ticket_runner::server_updates(&shell.data_dir))
}

#[tauri::command(async)]
fn set_ticket_runner_auto_update(
    shell: tauri::State<Shell>,
    enabled: bool,
) -> Result<ticket_runner::ServerUpdates, String> {
    if shell.ticket_runner_running.load(Ordering::SeqCst) {
        return journal::logged("ticket runner auto-update", Err("Wait for ticket runner to finish first.".into()));
    }
    journal::logged_plain(
        "ticket runner auto-update",
        ticket_runner::set_auto_update(&shell.data_dir, enabled),
    )
}

/// Async so the port checks (up to ten seconds when a firewall drops them) never block the window.
#[tauri::command(async)]
fn check_ticket_runner_domain(
    shell: tauri::State<Shell>,
) -> Result<ticket_runner::DomainChecks, String> {
    journal::logged("check ticket runner domain", ticket_runner::domain_checks(&shell.data_dir))
}

#[tauri::command]
fn start_ticket_runner_https(
    app: AppHandle,
    shell: tauri::State<Shell>,
) -> Result<ticket_runner::TicketRunnerView, String> {
    start_ticket_runner_job(app, &shell, "secure ticket runner", ticket_runner::install_https)
}

#[tauri::command]
fn available_versions() -> Result<deploy::ReleaseVersions, String> {
    journal::logged("newest versions", deploy::available_versions())
}

#[tauri::command]
fn deployment_state(shell: tauri::State<Shell>) -> Result<DeploymentView, String> {
    journal::logged("read setup", shell.deployment_view())
}

#[tauri::command]
fn save_deployment(
    shell: tauri::State<Shell>,
    input: DeploymentInput,
) -> Result<DeploymentView, String> {
    journal::logged_plain("save setup", deploy::save_input(&shell.data_dir, input))?;
    journal::logged("read setup", shell.deployment_view())
}

#[tauri::command]
fn save_host(shell: tauri::State<Shell>, host: String) -> Result<DeploymentView, String> {
    journal::logged_plain(
        "where the app runs",
        deploy::save_host(&shell.data_dir, &host),
    )?;
    journal::logged("read setup", shell.deployment_view())
}

#[tauri::command]
fn save_own_server(
    shell: tauri::State<Shell>,
    ip: String,
    user: String,
    key_path: String,
) -> Result<DeploymentView, String> {
    journal::logged_plain(
        "your computer",
        deploy::save_own_server(&shell.data_dir, &ip, &user, Path::new(&key_path)),
    )?;
    journal::logged("read setup", shell.deployment_view())
}

#[tauri::command]
fn clear_own_server(shell: tauri::State<Shell>) -> Result<DeploymentView, String> {
    journal::logged_plain("your computer", deploy::clear_own_server(&shell.data_dir))?;
    journal::logged("read setup", shell.deployment_view())
}

#[tauri::command]
fn save_domain(shell: tauri::State<Shell>, domain: String) -> Result<DeploymentView, String> {
    journal::logged_plain("save domain", deploy::save_domain(&shell.data_dir, &domain))?;
    journal::logged("read setup", shell.deployment_view())
}

#[tauri::command]
fn check_token(token: String) -> Result<(), String> {
    journal::logged_plain("DigitalOcean key", deploy::verify_token(&token))
}

#[tauri::command]
fn droplet_regions(shell: tauri::State<Shell>) -> Result<Vec<deploy::RegionChoice>, String> {
    let config = journal::logged("read setup", deploy::ensure_config(&shell.data_dir))?;
    journal::logged_plain("places", deploy::list_regions(&config.digital_ocean_token))
}

#[tauri::command]
fn open_in_app(shell: State<'_, Shell>, url: String) -> Result<(), String> {
    let url = journal::logged("open page", public_app_url(&url))?;
    journal::logged("open page", shell.remember_opened_url(&url))?;
    journal::logged("open page", open_in_browser(&url))
}

#[tauri::command]
fn set_preview_terminal(
    app: AppHandle,
    height: f64,
    dragging: bool,
    snap: bool,
) -> Result<browser::DockView, String> {
    journal::logged(
        "terminal",
        browser::set_height(&app, height, dragging, snap),
    )
}

#[tauri::command]
fn toggle_preview_terminal(app: AppHandle) -> Result<browser::DockView, String> {
    journal::logged("terminal", browser::toggle(&app))
}

fn external_page_allowed(url: &str) -> bool {
    url == deploy::TOKEN_URL
        || url == deploy::RESEND_URL
        || url == deploy::BILLING_URL
        || url == app_update::DOWNLOAD_MAC_URL
        || url == app_update::DOWNLOAD_WINDOWS_URL
        || url == app_update::SITE_URL
        || url == ticket_runner::GITHUB_OAUTH_NEW_URL
        || url == ticket_runner::GITHUB_APP_NEW_URL
}

/// Opens the deployed ticket runner in the system browser. The address comes from the saved settings, not the
/// page, so this cannot be used to open anything else.
#[tauri::command]
fn open_ticket_runner(shell: tauri::State<Shell>) -> Result<(), String> {
    let view = journal::logged("read ticket runner", shell.ticket_runner_view())?;
    if view.app_url.is_empty() {
        return journal::logged("open ticket runner", Err("Create ticket runner first.".into()));
    }
    journal::logged("open ticket runner", open_in_browser(&view.app_url))
}

fn browser_command(url: &str) -> Command {
    if cfg!(windows) {
        let mut command = Command::new("rundll32");
        command.args(["url.dll,FileProtocolHandler", url]);
        command
    } else if cfg!(target_os = "macos") {
        let mut command = Command::new("open");
        command.arg(url);
        command
    } else {
        let mut command = Command::new("xdg-open");
        command.arg(url);
        command
    }
}

fn open_in_browser(url: &str) -> Result<(), String> {
    let status = browser_command(url)
        .status()
        .map_err(|err| format!("Could not open the page: {err}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("Could not open the page.".into())
    }
}

#[tauri::command]
fn open_external(url: String) -> Result<(), String> {
    if !external_page_allowed(&url) {
        return journal::logged(
            "open page",
            Err("That page cannot be opened from the shell.".into()),
        );
    }
    journal::logged("open page", open_in_browser(&url))
}

#[tauri::command]
fn app_update(app: AppHandle) -> app_update::AppUpdate {
    let current = app.package_info().version.to_string();
    match app_update::check(&current) {
        Ok(notice) => notice,
        Err(err) => {
            journal::write("buho update", &err);
            app_update::notice_for(&current, std::env::consts::OS, "")
        }
    }
}

#[tauri::command]
fn install_app_update(app: AppHandle) -> Result<(), String> {
    static UPDATING: AtomicBool = AtomicBool::new(false);
    if UPDATING
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err("Buho is already updating.".into());
    }
    let current = app.package_info().version.to_string();
    if let Err(err) = journal::logged("buho update", app_update::install(&current)) {
        UPDATING.store(false, Ordering::SeqCst);
        return Err(err);
    }
    app.exit(0);
    Ok(())
}

#[tauri::command]
fn start_deploy(app: AppHandle, shell: tauri::State<Shell>) -> Result<DeploymentView, String> {
    if shell.backup_running.load(Ordering::SeqCst) {
        return journal::logged(
            "make the app",
            Err("Wait until the download finishes.".into()),
        );
    }
    if shell
        .deploy_running
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return journal::logged(
            "make the app",
            Err("We are already working on your app.".into()),
        );
    }
    let data_dir = shell.data_dir.clone();
    let status = Arc::clone(&shell.deploy_status);
    let running = Arc::clone(&shell.deploy_running);
    {
        let mut slot = status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        slot.clear();
    }
    let handle = app.clone();
    std::thread::spawn(move || {
        let mut report = |message: String| {
            let mut slot = status
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *slot = message;
            let _ = handle.emit("deploy-status", slot.clone());
            let _ = handle.emit("catalog-updated", ());
        };
        let outcome = deploy::provision(&data_dir, &mut report);
        let mut slot = status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *slot = match outcome {
            Ok(_) => "Your app is ready.".into(),
            Err(err) => {
                journal::write("make the app", &err);
                deploy::plain_failure(&err)
            }
        };
        running.store(false, Ordering::SeqCst);
        let _ = handle.emit("catalog-updated", ());
    });
    journal::logged("read setup", shell.deployment_view())
}

#[tauri::command]
fn start_https(app: AppHandle, shell: tauri::State<Shell>) -> Result<DeploymentView, String> {
    if shell.backup_running.load(Ordering::SeqCst) {
        return journal::logged(
            "secure the domain",
            Err("Wait until the download finishes.".into()),
        );
    }
    if shell
        .deploy_running
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return journal::logged(
            "secure the domain",
            Err("We are already working on your app.".into()),
        );
    }
    let data_dir = shell.data_dir.clone();
    let status = Arc::clone(&shell.deploy_status);
    let running = Arc::clone(&shell.deploy_running);
    {
        let mut slot = status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        slot.clear();
    }
    let handle = app.clone();
    std::thread::spawn(move || {
        let mut report = |message: String| {
            let mut slot = status
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *slot = message;
            let _ = handle.emit("deploy-status", slot.clone());
            let _ = handle.emit("catalog-updated", ());
        };
        let outcome = deploy::install_https(&data_dir, &mut report);
        let mut slot = status
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *slot = match outcome {
            Ok(_) => "Your app is ready.".into(),
            Err(err) => {
                journal::write("secure the domain", &err);
                deploy::plain_failure(&err)
            }
        };
        running.store(false, Ordering::SeqCst);
        let _ = handle.emit("catalog-updated", ());
    });
    journal::logged("read setup", shell.deployment_view())
}

#[tauri::command]
fn set_ui_path(
    shell: tauri::State<Shell>,
    window: WebviewWindow,
    path: String,
) -> Result<ShellState, String> {
    let state = journal::logged("web app folder", shell.set_ui_path(PathBuf::from(path)))?;
    let _ = window.set_title(APP_NAME);
    Ok(state)
}

#[tauri::command]
fn save_config(shell: tauri::State<Shell>, values: Value) -> SaveOutcome {
    let outcome = shell.save(values);
    if !outcome.message.is_empty() {
        journal::write("save settings", &outcome.message);
    }
    for (field, err) in &outcome.field_errors {
        journal::write("save settings", &format!("{field}: {err}"));
    }
    outcome
}

#[tauri::command]
fn export_configuration(shell: tauri::State<Shell>, destination: String) -> Result<(), String> {
    journal::logged(
        "save a copy",
        deploy::export_configuration(&shell.data_dir, Path::new(&destination)),
    )
}

#[tauri::command]
fn download_backup(shell: tauri::State<Shell>, destination: String) -> Result<(), String> {
    if shell.deploy_running.load(Ordering::SeqCst) {
        return journal::logged(
            "download data",
            Err("Wait until we finish making your app.".into()),
        );
    }
    if shell
        .backup_running
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return journal::logged(
            "download data",
            Err("We are already downloading your database and files.".into()),
        );
    }
    let _reset = ResetFlag(&shell.backup_running);
    let outcome = deploy::download_backup(&shell.data_dir, Path::new(&destination));
    match outcome {
        Ok(()) => Ok(()),
        Err(err) => {
            journal::write("download data", &err);
            Err(deploy::shown_backup_error(err))
        }
    }
}

#[tauri::command]
fn save_llm_key(app: AppHandle, shell: tauri::State<Shell>, key: String) -> Result<(), String> {
    llm_key::save(shell.data_dir(), &key)?;
    apply_llm_key(&app);
    Ok(())
}

#[tauri::command]
fn clear_llm_key(app: AppHandle, shell: tauri::State<Shell>) -> Result<(), String> {
    llm_key::clear(shell.data_dir())?;
    apply_llm_key(&app);
    Ok(())
}

fn apply_llm_key(app: &AppHandle) {
    if let Some(harness) = app.try_state::<Arc<harness::Harness>>() {
        harness.set_key(&llm_key::key());
    }
    tabs::publish_state(app);
}

#[tauri::command]
fn forget_resource(shell: tauri::State<Shell>, kind: String) -> Result<DeploymentView, String> {
    journal::logged(
        "remove a saved item",
        deploy::forget_resource(&shell.data_dir, &kind),
    )?;
    journal::logged("read setup", shell.deployment_view())
}

#[tauri::command]
fn delete_droplet(shell: tauri::State<Shell>) -> Result<DeploymentView, String> {
    if shell.backup_running.load(Ordering::SeqCst) {
        return journal::logged(
            "remove the computer",
            Err("Wait until the download finishes.".into()),
        );
    }
    if shell.deploy_running.load(Ordering::SeqCst) {
        return journal::logged(
            "remove the computer",
            Err("Wait until we finish making your app.".into()),
        );
    }
    journal::logged_plain(
        "remove the computer",
        deploy::delete_droplet(&shell.data_dir),
    )?;
    journal::logged("read setup", shell.deployment_view())
}

// Apps added from a project's buho folder. `async`: off the main thread, as the system may ask the person to
// unlock the key store, and reading files can be slow.

#[tauri::command(async)]
fn added_apps(apps: tauri::State<Arc<apps::Apps>>) -> Vec<apps::Card> {
    apps.list()
}

#[tauri::command(async)]
fn preview_app(apps: tauri::State<Arc<apps::Apps>>, path: String) -> Result<apps::Preview, String> {
    journal::logged("read app folder", apps.preview(Path::new(&path)))
}

#[tauri::command(async)]
fn add_app(apps: tauri::State<Arc<apps::Apps>>, path: String, digest: String) -> Result<(), String> {
    journal::logged("add app", apps.add(Path::new(&path), &digest))
}

#[tauri::command(async)]
fn added_app(apps: tauri::State<Arc<apps::Apps>>, id: String) -> Result<apps::AppView, String> {
    journal::logged("read app", apps.view(&id))
}

#[tauri::command(async)]
fn save_app_step(
    apps: tauri::State<Arc<apps::Apps>>,
    id: String,
    step: String,
    answers: std::collections::BTreeMap<String, String>,
) -> Result<apps::AppView, String> {
    journal::logged("save app step", apps.save_step(&id, &step, answers))
}

#[tauri::command(async)]
fn clear_app_step(apps: tauri::State<Arc<apps::Apps>>, id: String, step: String) -> Result<apps::AppView, String> {
    journal::logged("clear app step", apps.clear_step(&id, &step))
}

/// The private key is read from `key_path` in Rust; its text never passes through the page.
#[tauri::command(async)]
fn connect_app_server(
    apps: tauri::State<Arc<apps::Apps>>,
    id: String,
    ip: String,
    port: String,
    user: String,
    key_path: String,
) -> Result<apps::AppView, String> {
    let connected = server_link::Address::new(&ip, &port, &user).and_then(|at| apps.connect(&id, at, &key_path));
    journal::logged("connect app server", connected)
}

#[tauri::command(async)]
fn check_app_server(apps: tauri::State<Arc<apps::Apps>>, id: String) -> Result<apps::AppView, String> {
    journal::logged("check app server", apps.check_server(&id))
}

#[tauri::command(async)]
fn disconnect_app_server(apps: tauri::State<Arc<apps::Apps>>, id: String) -> Result<apps::AppView, String> {
    journal::logged("disconnect app server", apps.disconnect(&id))
}

/// The person's yes to the script with this hash. Only the window can call this: agents have app_mcp.rs.
#[tauri::command(async)]
fn start_app_step(
    apps: tauri::State<Arc<apps::Apps>>,
    id: String,
    step: String,
    hash: String,
) -> Result<apps::AppView, String> {
    journal::logged("start app step", apps.start_step(&id, &step, &hash))
}

#[tauri::command(async)]
fn decline_app_step(
    apps: tauri::State<Arc<apps::Apps>>,
    id: String,
    step: String,
    reason: String,
) -> Result<apps::AppView, String> {
    journal::logged("decline app step", apps.decline(&id, &step, &reason))
}

#[tauri::command(async)]
fn stop_app_step(apps: tauri::State<Arc<apps::Apps>>, id: String, run: String) -> Result<apps::AppView, String> {
    journal::logged("stop app step", apps.stop(&id, &run).and_then(|_| apps.view(&id)))
}

#[tauri::command(async)]
fn check_app_step(apps: tauri::State<Arc<apps::Apps>>, id: String, step: String) -> Result<apps::AppView, String> {
    journal::logged("check app step", apps.check_step(&id, &step).and_then(|_| apps.view(&id)))
}

#[tauri::command(async)]
fn confirm_app_step(
    apps: tauri::State<Arc<apps::Apps>>,
    id: String,
    step: String,
    yes: bool,
) -> Result<apps::AppView, String> {
    journal::logged("confirm app step", apps.confirm(&id, &step, yes))
}

/// Only for passwords the project marks to be shown, and only when the person asks.
#[tauri::command(async)]
fn app_password(apps: tauri::State<Arc<apps::Apps>>, id: String, name: String) -> Result<String, String> {
    journal::logged("show app password", apps.shown_password(&id, &name))
}

#[tauri::command(async)]
fn agent_connection(agents: tauri::State<app_mcp::AgentServer>) -> app_mcp::Connection {
    agents.connection()
}

#[tauri::command(async)]
fn replace_agent_token(agents: tauri::State<app_mcp::AgentServer>) -> Result<app_mcp::Connection, String> {
    journal::logged("replace agent token", agents.replace_token())
}

#[tauri::command(async)]
fn remove_app(apps: tauri::State<Arc<apps::Apps>>, id: String) -> Result<(), String> {
    journal::logged("remove app", apps.remove(&id))
}

#[tauri::command(async)]
fn open_app_link(apps: tauri::State<Arc<apps::Apps>>, id: String, step: String, index: usize) -> Result<(), String> {
    journal::logged("open page", apps.link(&id, &step, index).and_then(|url| open_in_browser(&url)))
}

#[tauri::command]
fn terminal_start(
    app: AppHandle,
    host: State<TerminalHost>,
    shell: State<Shell>,
    rows: u16,
    cols: u16,
) -> Result<TerminalInfo, String> {
    journal::logged(
        "terminal",
        host.start(app, rows, cols, agent_environment(&shell)),
    )
}

#[tauri::command]
fn terminal_write(host: State<TerminalHost>, data: String) -> Result<(), String> {
    journal::logged("terminal", host.write(&data))
}

#[tauri::command]
fn terminal_resize(host: State<TerminalHost>, rows: u16, cols: u16) -> Result<(), String> {
    journal::logged("terminal", host.resize(rows, cols))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let bridge = Arc::new(BridgeTarget {
        setup_url: Mutex::new(String::new()),
        script: Mutex::new(String::new()),
    });
    let bridge_for_setup = Arc::clone(&bridge);
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(control::bridge_plugin(bridge))
        .setup(move |app| {
            let window = app
                .get_webview_window("main")
                .ok_or_else(|| std::io::Error::other("The main window is missing."))?;
            let setup_url = window.url().map_err(std::io::Error::other)?.to_string();
            let data_dir = app.path().app_data_dir().map_err(std::io::Error::other)?;
            journal::install(&data_dir);
            llm_key::install(&data_dir);
            let shell = Shell::start(data_dir.clone(), requested_ui()).map_err(|err| {
                journal::write("start", &err);
                std::io::Error::new(std::io::ErrorKind::Other, err)
            })?;
            let control = serve_control(Arc::new(HostExecutor::new(app.handle().clone())))
                .map_err(|err| {
                    journal::write("start", &err);
                    std::io::Error::new(std::io::ErrorKind::Other, err)
                })?;
            shell.set_mcp_url(control.mcp_url.clone());
            shell.set_mcp_token(control.token.clone());
            *bridge_for_setup
                .setup_url
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = setup_url;
            *bridge_for_setup
                .script
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                control::bridge_script().to_string();
            let _ = window.set_title(APP_NAME);
            install_menu(app.handle()).map_err(|err| {
                journal::write("start", &err.to_string());
                std::io::Error::other(err.to_string())
            })?;
            let workspace = Arc::new(tabs::Workspace::new());
            let gate = permissions::PermissionGate::new();
            let harness = harness::Harness::spawn(app.handle().clone());
            app.manage(control);
            app.manage(shell);
            let (changed, asked) = (app.handle().clone(), app.handle().clone());
            let apps = Arc::new(apps::Apps::new(
                &data_dir,
                vault::Vault::new(Box::new(vault::SystemKeyStore)),
                Box::new(move |id| {
                    let _ = changed.emit("app-changed", id);
                }),
                Box::new(move |_| {
                    if let Some(window) = asked.get_webview_window("main") {
                        let _ = window.request_user_attention(Some(tauri::UserAttentionType::Informational));
                    }
                }),
            ));
            apps.resume();
            app.manage(app_mcp::AgentServer::start(&data_dir, Arc::clone(&apps)));
            app.manage(apps);
            app.manage(workspace);
            app.manage(gate);
            app.manage(harness);
            app.manage(TerminalHost::new(data_dir));
            app.manage(browser::PreviewDock::new());
            tabs::start_offer_poll(app.handle().clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            shell_state,
            set_ui_path,
            save_config,
            terminal_start,
            terminal_write,
            terminal_resize,
            set_preview_terminal,
            toggle_preview_terminal,
            deployment_state,
            available_versions,
            app_update,
            install_app_update,
            save_deployment,
            save_host,
            save_own_server,
            clear_own_server,
            save_domain,
            start_https,
            check_token,
            droplet_regions,
            open_external,
            open_in_app,
            start_deploy,
            delete_droplet,
            forget_resource,
            export_configuration,
            download_backup,
            catalog_view,
            app_health,
            added_apps,
            preview_app,
            add_app,
            added_app,
            save_app_step,
            clear_app_step,
            remove_app,
            open_app_link,
            connect_app_server,
            check_app_server,
            disconnect_app_server,
            start_app_step,
            decline_app_step,
            stop_app_step,
            check_app_step,
            confirm_app_step,
            app_password,
            agent_connection,
            replace_agent_token,
            ticket_runner_state,
            save_ticket_runner,
            save_ticket_runner_domain,
            check_ticket_runner_domain,
            ticket_runner_updates,
            set_ticket_runner_auto_update,
            delete_ticket_runner_server,
            start_ticket_runner_deploy,
            start_ticket_runner_https,
            open_ticket_runner,
            save_ticket_runner_host,
            save_ticket_runner_server,
            tabs::workspace_state,
            tabs::workspace_new_tab,
            tabs::workspace_open_tab,
            tabs::workspace_open_instance,
            tabs::workspace_show,
            tabs::workspace_focus_tab,
            tabs::workspace_close_tab,
            tabs::workspace_set_page_covered,
            tabs::workspace_set_bounds,
            tabs::workspace_navigate,
            tabs::workspace_history,
            tabs::workspace_new_agent,
            tabs::workspace_close_agent,
            tabs::workspace_open_chat,
            tabs::workspace_focus_agent,
            tabs::workspace_hide,
            chats::agent_history,
            chats::agent_transcript,
            harness::agent_send,
            harness::agent_stop,
            save_llm_key,
            clear_llm_key,
            permissions::gate_reply
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

struct ResetFlag<'a>(&'a AtomicBool);

impl Drop for ResetFlag<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::select_ui;

    fn labels_of<'a>(value: &'a serde_json::Value, key: &str) -> Vec<&'a str> {
        value[key]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|label| label.as_str())
            .collect()
    }

    #[test]
    fn first_launch_asks_for_a_bundle() {
        let dir = std::env::temp_dir().join(format!("app-shell-first-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (ui_dir, source, loaded, status) = select_ui(&dir, None).unwrap();
        assert!(ui_dir.is_none());
        assert!(loaded.is_none());
        assert_eq!(source, "none");
        assert!(status.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_download_page_can_be_opened_and_other_pages_cannot() {
        assert!(super::external_page_allowed(
            super::app_update::DOWNLOAD_MAC_URL
        ));
        assert!(super::external_page_allowed(
            super::app_update::DOWNLOAD_WINDOWS_URL
        ));
        assert!(super::external_page_allowed(super::app_update::SITE_URL));
        assert!(super::external_page_allowed(crate::deploy::TOKEN_URL));
        assert!(!super::external_page_allowed("https://example.com"));
        assert!(!super::external_page_allowed(
            "https://buho.tech-fa.ca/download/mac.evil"
        ));
    }

    #[test]
    fn the_opened_page_is_not_granted_shell_commands() {
        let text = include_str!("../capabilities/default.json");
        let value: serde_json::Value = serde_json::from_str(text).unwrap();
        let windows = labels_of(&value, "windows");
        assert!(windows.contains(&"main"));
        assert!(!windows.contains(&crate::control::PAGE_WEBVIEW));
        assert!(!windows.contains(&crate::browser::PREVIEW_WINDOW));
        assert!(!windows.contains(&crate::terminal::TERMINAL_WEBVIEW));
        assert!(!windows.contains(&"*"));
        let webviews = labels_of(&value, "webviews");
        assert!(webviews.contains(&crate::terminal::TERMINAL_WEBVIEW));
        assert!(!webviews.contains(&crate::control::PAGE_WEBVIEW));
        assert!(!webviews.contains(&"*"));
        assert!(!windows.iter().any(|label| label.starts_with("page-")));
        assert!(!webviews.iter().any(|label| label.starts_with("page-")));
    }
}
