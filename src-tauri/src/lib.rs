mod app_file;
mod app_mcp;
mod app_runs;
mod app_settings;
mod app_update;
mod apps;
mod catalog;
mod deploy;
mod journal;
mod remote_run;
mod server_link;
mod ticket_runner;
mod vault;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tauri::menu::{Menu, PredefinedMenuItem, Submenu};
use tauri::{AppHandle, Emitter, Manager};

use deploy::{DeploymentInput, DeploymentView};

const APP_NAME: &str = "Buho";

struct Shell {
    data_dir: PathBuf,
    deploy_status: Arc<Mutex<String>>,
    deploy_running: Arc<AtomicBool>,
    backup_running: AtomicBool,
    ticket_runner_status: Arc<Mutex<String>>,
    ticket_runner_running: Arc<AtomicBool>,
}

impl Shell {
    fn start(data_dir: PathBuf) -> Result<Shell, String> {
        std::fs::create_dir_all(&data_dir)
            .map_err(|err| format!("Could not create the app data folder: {err}"))?;
        deploy::ensure_config(&data_dir)?;
        Ok(Shell {
            data_dir,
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

#[tauri::command(async)]
fn ticket_runner_logs(
    shell: tauri::State<Shell>,
    source: String,
    before: String,
    seen: usize,
) -> Result<ticket_runner::ServerLogs, String> {
    if shell.ticket_runner_running.load(Ordering::SeqCst) {
        return Err("Buho is working on the server. Try again when it is done.".into());
    }
    journal::logged(
        "ticket runner logs",
        ticket_runner::server_logs(&shell.data_dir, &source, &before, seen),
    )
    .map_err(|err| format!("Buho could not read the logs. {err}"))
}

/// Async: it waits for Resend's answer.
#[tauri::command(async)]
fn send_ticket_runner_test_email(shell: tauri::State<Shell>, to: String) -> Result<(), String> {
    journal::logged_plain("ticket runner test email", ticket_runner::send_test_email(&shell.data_dir, &to))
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

fn external_page_allowed(url: &str) -> bool {
    url == deploy::TOKEN_URL
        || url == deploy::RESEND_URL
        || url == deploy::BILLING_URL
        || url == app_update::DOWNLOAD_MAC_URL
        || url == app_update::DOWNLOAD_WINDOWS_URL
        || url == app_update::SITE_URL
        || url == ticket_runner::GITHUB_OAUTH_NEW_URL
        || url == ticket_runner::GITHUB_APP_NEW_URL
        || url == ticket_runner::RESEND_DOMAINS_URL
}

/// Opens a page of the deployed app in the person's own browser.
#[tauri::command]
fn open_page(url: String) -> Result<(), String> {
    journal::logged("open page", web_address(&url).and_then(|url| open_in_browser(&url)))
}

fn web_address(value: &str) -> Result<String, String> {
    let url = url::Url::parse(value.trim()).map_err(|_| "Enter a full address, like https://app.example.com.".to_string())?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err("The address must start with http:// or https://.".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("Remove the user name and password from the address.".into());
    }
    Ok(url.to_string())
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

#[tauri::command(async)]
fn set_app_variable(
    apps: tauri::State<Arc<apps::Apps>>,
    id: String,
    name: String,
    value: String,
    secret: bool,
) -> Result<apps::AppView, String> {
    journal::logged("save app variable", apps.set_variable(&id, &name, &value, secret))
}

#[tauri::command(async)]
fn remove_app_variable(
    apps: tauri::State<Arc<apps::Apps>>,
    id: String,
    name: String,
) -> Result<apps::AppView, String> {
    journal::logged("remove app variable", apps.remove_variable(&id, &name))
}

#[tauri::command(async)]
fn preview_app_update(
    apps: tauri::State<Arc<apps::Apps>>,
    id: String,
    path: String,
) -> Result<app_settings::Update, String> {
    journal::logged("read app update", apps.preview_update(&id, Path::new(&path)))
}

#[tauri::command(async)]
fn update_app_files(
    apps: tauri::State<Arc<apps::Apps>>,
    id: String,
    path: String,
    digest: String,
) -> Result<apps::AppView, String> {
    journal::logged("update app files", apps.update_files(&id, Path::new(&path), &digest))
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

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let window = app
                .get_webview_window("main")
                .ok_or_else(|| std::io::Error::other("The main window is missing."))?;
            let data_dir = app.path().app_data_dir().map_err(std::io::Error::other)?;
            journal::install(&data_dir);
            let shell = Shell::start(data_dir.clone()).map_err(|err| {
                journal::write("start", &err);
                std::io::Error::new(std::io::ErrorKind::Other, err)
            })?;
            let _ = window.set_title(APP_NAME);
            install_menu(app.handle()).map_err(|err| {
                journal::write("start", &err.to_string());
                std::io::Error::other(err.to_string())
            })?;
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
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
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
            open_page,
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
            set_app_variable,
            remove_app_variable,
            preview_app_update,
            update_app_files,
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
            send_ticket_runner_test_email,
            ticket_runner_updates,
            ticket_runner_logs,
            set_ticket_runner_auto_update,
            delete_ticket_runner_server,
            start_ticket_runner_deploy,
            start_ticket_runner_https,
            open_ticket_runner,
            save_ticket_runner_host,
            save_ticket_runner_server,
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
    fn only_web_addresses_are_opened() {
        assert_eq!(super::web_address(" https://example.com/a ").unwrap(), "https://example.com/a");
        for bad in ["", "example.com", "file:///etc/passwd", "javascript:alert(1)", "https://me:pw@example.com"] {
            assert!(super::web_address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_the_main_window_may_call_buho() {
        let text = include_str!("../capabilities/default.json");
        let value: serde_json::Value = serde_json::from_str(text).unwrap();
        assert_eq!(value["windows"], serde_json::json!(["main"]));
        assert!(value.get("webviews").is_none());
    }
}
