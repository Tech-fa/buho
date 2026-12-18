use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use serde::Serialize;

use crate::deploy::{self, DeploymentView};
use crate::ticket_runner::{self, TicketRunnerView};

pub const FOURSS_PRODUCT_ID: &str = "fourss";
pub const FOURSS_INSTANCE_ID: &str = "fourss-default";
pub const TICKET_RUNNER_PRODUCT_ID: &str = "ticket-runner";
pub const TICKET_RUNNER_INSTANCE_ID: &str = "ticket-runner-default";

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InstanceStatus {
    NotInstalled,
    Deploying,
    Running,
    Error,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Product {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub provider: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AppInstance {
    pub id: String,
    pub product_id: String,
    pub name: String,
    pub status: InstanceStatus,
    pub app_url: Option<String>,
    pub api_url: Option<String>,
    pub message: String,
    /// The address the home screen polls to show "Running". Not sent to the page.
    #[serde(skip)]
    pub health_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct CatalogView {
    pub products: Vec<Product>,
    pub instances: Vec<AppInstance>,
}

pub fn fourss_product() -> Product {
    Product {
        id: FOURSS_PRODUCT_ID.into(),
        name: "Fourss".into(),
        summary: "Quality and audit workspace.".into(),
        provider: "fourss-deploy".into(),
    }
}

pub fn ticket_runner_product() -> Product {
    Product {
        id: TICKET_RUNNER_PRODUCT_ID.into(),
        name: "Ticket runner".into(),
        summary: "A ticket board that hands work to your team's coding agents.".into(),
        provider: "ticket-runner-deploy".into(),
    }
}

/// Adds ticket-runner's product and instance after the ones already in `catalog`.
pub fn with_ticket_runner(mut catalog: CatalogView, view: &TicketRunnerView) -> CatalogView {
    catalog.products.push(ticket_runner_product());
    catalog.instances.push(ticket_runner_instance(view));
    catalog
}

fn ticket_runner_instance(view: &TicketRunnerView) -> AppInstance {
    let status = if view.running {
        InstanceStatus::Deploying
    } else if !view.status.is_empty() && view.status != ticket_runner::READY {
        InstanceStatus::Error
    } else {
        InstanceStatus::NotInstalled
    };
    let app_url = nonempty(&view.app_url);
    AppInstance {
        id: TICKET_RUNNER_INSTANCE_ID.into(),
        product_id: TICKET_RUNNER_PRODUCT_ID.into(),
        name: "Ticket runner".into(),
        status,
        health_url: app_url.as_deref().map(|url| format!("{url}/api/health")),
        app_url,
        api_url: None,
        message: view.status.clone(),
    }
}

pub fn from_deployment(view: &DeploymentView) -> CatalogView {
    CatalogView {
        products: vec![fourss_product()],
        instances: vec![instance_from(view)],
    }
}

fn instance_from(view: &DeploymentView) -> AppInstance {
    let status = if view.running {
        InstanceStatus::Deploying
    } else if !view.status.is_empty() && view.status != "Your app is ready." {
        InstanceStatus::Error
    } else {
        InstanceStatus::NotInstalled
    };
    let api_url = if view.https_ready && !view.api_host.is_empty() {
        Some(format!("https://{}", view.api_host))
    } else if !view.public_ip.is_empty() {
        Some(format!("http://{}:3012", view.public_ip))
    } else {
        None
    };
    AppInstance {
        id: FOURSS_INSTANCE_ID.into(),
        product_id: FOURSS_PRODUCT_ID.into(),
        name: "Fourss".into(),
        status,
        app_url: nonempty(&view.app_url),
        health_url: api_url.as_deref().and_then(health_url),
        api_url,
        message: view.status.clone(),
    }
}

pub fn health_url(api_url: &str) -> Option<String> {
    let base = api_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return None;
    }
    Some(format!("{base}/health"))
}

/// The last answer per address, and the addresses being checked right now.
static HEALTH: LazyLock<Mutex<(HashMap<String, bool>, HashSet<String>)>> =
    LazyLock::new(|| Mutex::new((HashMap::new(), HashSet::new())));

pub fn responds(url: &str) -> bool {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(2))
        .timeout_read(Duration::from_secs(2))
        .redirects(0)
        .build();
    agent.get(url).call().is_ok()
}

/// Returns the last health result for `url` without waiting. A new check runs on its own thread.
pub fn note_health(url: Option<String>) -> bool {
    let Some(url) = url else {
        return false;
    };
    let mut state = HEALTH.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let last = state.0.get(&url).copied().unwrap_or(false);
    if state.1.insert(url.clone()) {
        std::thread::spawn(move || {
            let ok = responds(&url);
            let mut state = HEALTH.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            state.0.insert(url.clone(), ok);
            state.1.remove(&url);
        });
    }
    last
}

/// Instance id -> whether its app answered the last check.
pub fn instance_health(view: &CatalogView) -> HashMap<String, bool> {
    view.instances
        .iter()
        .map(|instance| (instance.id.clone(), note_health(instance.health_url.clone())))
        .collect()
}

fn nonempty(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

pub fn catalog_view(
    data_dir: &std::path::Path,
    status: &str,
    running: bool,
    ticket_runner_view: &TicketRunnerView,
) -> Result<CatalogView, String> {
    let config = deploy::ensure_config(data_dir)?;
    let fourss = from_deployment(&deploy::view(config, status, running));
    Ok(with_ticket_runner(fourss, ticket_runner_view))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deploy::DeploymentView;

    fn blank_view() -> DeploymentView {
        DeploymentView {
            has_digital_ocean_token: false,
            has_resend_api_key: false,
            region: "nyc3".into(),
            size: "s-2vcpu-4gb".into(),
            droplet_id: 0,
            droplet_name: String::new(),
            public_ip: String::new(),
            from_email: String::new(),
            admin_email: String::new(),
            admin_password: String::new(),
            status: String::new(),
            running: false,
            app_url: String::new(),
            api_version: String::new(),
            ui_version: String::new(),
            domain: String::new(),
            app_host: String::new(),
            api_host: String::new(),
            https_ready: false,
            host: "digitalocean".into(),
            ssh_user: String::new(),
            has_ssh_key: false,
            installed: false,
        }
    }

    #[test]
    fn empty_config_is_not_installed() {
        let view = from_deployment(&blank_view());
        assert_eq!(view.products.len(), 1);
        assert_eq!(view.products[0].id, "fourss");
        assert_eq!(view.instances.len(), 1);
        assert_eq!(view.instances[0].id, "fourss-default");
        assert_eq!(view.instances[0].status, InstanceStatus::NotInstalled);
    }

    #[test]
    fn an_address_does_not_mean_the_app_is_running() {
        let mut view = blank_view();
        view.app_url = "http://203.0.113.10".into();
        view.public_ip = "203.0.113.10".into();
        let catalog = from_deployment(&view);
        assert_eq!(catalog.instances[0].status, InstanceStatus::NotInstalled);
        assert_eq!(
            catalog.instances[0].app_url.as_deref(),
            Some("http://203.0.113.10")
        );
        assert_eq!(
            catalog.instances[0].api_url.as_deref(),
            Some("http://203.0.113.10:3012")
        );
    }

    #[test]
    fn a_running_deploy_is_deploying() {
        let mut view = blank_view();
        view.running = true;
        view.app_url = "http://203.0.113.10".into();
        assert_eq!(
            from_deployment(&view).instances[0].status,
            InstanceStatus::Deploying
        );
    }

    #[test]
    fn a_status_without_a_url_is_an_error() {
        let mut view = blank_view();
        view.status = "We could not finish making your app.".into();
        assert_eq!(
            from_deployment(&view).instances[0].status,
            InstanceStatus::Error
        );
        assert_eq!(
            from_deployment(&view).instances[0].message,
            "We could not finish making your app."
        );
    }

    #[test]
    fn a_health_check_returns_before_the_server_answers() {
        let started = std::time::Instant::now();
        assert!(!note_health(Some("http://203.0.113.10:3012/health".into())));
        assert!(started.elapsed() < Duration::from_millis(200));
        assert!(!note_health(None));
    }

    fn installed_ticket_runner() -> crate::ticket_runner::TicketRunnerConfig {
        crate::ticket_runner::TicketRunnerConfig {
            public_ip: "203.0.113.20".into(),
            installed: true,
            ..Default::default()
        }
    }

    #[test]
    fn ticket_runner_is_listed_after_fourss() {
        let tr = ticket_runner::view(&installed_ticket_runner(), true, "", false);
        let catalog = with_ticket_runner(from_deployment(&blank_view()), &tr);
        assert_eq!(catalog.products.len(), 2);
        assert_eq!(catalog.products[1].id, TICKET_RUNNER_PRODUCT_ID);
        let instance = &catalog.instances[1];
        assert_eq!(instance.status, InstanceStatus::NotInstalled);
        assert_eq!(instance.app_url.as_deref(), Some("http://203.0.113.20:8000"));
        assert_eq!(instance.health_url.as_deref(), Some("http://203.0.113.20:8000/api/health"));
    }

    #[test]
    fn ticket_runner_deploying_and_failed() {
        let running = ticket_runner::view(&installed_ticket_runner(), true, "Installing", true);
        let failed = ticket_runner::view(&installed_ticket_runner(), true, "It broke.", false);
        let ready = ticket_runner::view(&installed_ticket_runner(), true, ticket_runner::READY, false);
        let base = from_deployment(&blank_view());
        assert_eq!(with_ticket_runner(base.clone(), &running).instances[1].status, InstanceStatus::Deploying);
        assert_eq!(with_ticket_runner(base.clone(), &failed).instances[1].status, InstanceStatus::Error);
        assert_eq!(with_ticket_runner(base, &ready).instances[1].status, InstanceStatus::NotInstalled);
    }

    #[test]
    fn health_is_not_sent_to_the_page() {
        let tr = ticket_runner::view(&installed_ticket_runner(), true, "", false);
        let json = serde_json::to_string(&with_ticket_runner(from_deployment(&blank_view()), &tr)).unwrap();
        assert!(!json.contains("healthUrl"));
    }

    #[test]
    fn health_url_uses_the_api_address() {
        assert_eq!(
            health_url("http://203.0.113.10:3012").as_deref(),
            Some("http://203.0.113.10:3012/health")
        );
        assert_eq!(
            health_url("https://4ss-app-api.example.com/").as_deref(),
            Some("https://4ss-app-api.example.com/health")
        );
        assert_eq!(health_url("  "), None);
    }

    #[test]
    fn catalog_view_reads_an_empty_data_dir() {
        let dir = std::env::temp_dir().join(format!(
            "buho-catalog-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let tr = ticket_runner::view(&Default::default(), false, "", false);
        let view = catalog_view(&dir, "", false, &tr).unwrap();
        assert_eq!(view.instances[0].status, InstanceStatus::NotInstalled);
        assert_eq!(view.instances[1].id, TICKET_RUNNER_INSTANCE_ID);
        assert_eq!(view.instances[1].status, InstanceStatus::NotInstalled);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
