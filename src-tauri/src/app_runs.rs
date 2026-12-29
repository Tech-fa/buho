//! The scripts of an added app: saved by an agent, approved by the person, run on the server, checked by Buho.
//!
//! An approval belongs to one exact script (`script_hash`). Only `start_step`, which the window calls, starts one;
//! what an agent can do is `request_run`, which waits for the person.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::app_file::{self, AppFile, Check, EnvValue, RunStep, Step};
use crate::app_settings::{secret_key, variables};
use crate::apps::{AppView, Apps, SERVER_KEY, Saved, value_of, write_file, write_state};
use crate::remote_run::{self, Progress, Redactor, Target, Work};
use crate::vault::Secrets;
use crate::{deploy, journal};

const MAX_SCRIPT: usize = 64 * 1024;
const MAX_LOG: u64 = 5 * 1024 * 1024;
const DEFAULT_MINUTES: u32 = 30;

/// What an agent has to know to write a script. Sent with every app.
pub const SCRIPT_RULES: &str = "\
Write one bash script per step, with save_script, then ask for it with run_step. The person approves it in Buho's window; \
you cannot. Follow it with get_run, and when it fails, fix the script and ask again.
- It runs as root on the server, in the app's folder, where Buho has put the app's files and .env.
- The variables of .env are in its environment, with BUHO_APP, BUHO_SERVER_IP and BUHO_HOST_<ADDRESS>.
- You never get the value of a secret. Never print variables or .env, and do not use set -x: Buho hides secrets in the output, \
but do not rely on it. Never write a secret into a script.
- Start with set -euo pipefail. Ask nothing. It must be safe to run again, also after it stopped half way.
- Touch only this app's folder, containers and volumes, and what the step names. Never delete data.
- When something fails, print what helps to find out why and exit with an error.
- Buho runs the step's checks itself afterwards; they decide whether the step is done.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    WaitingForApproval,
    Running,
    Checking,
    /// Everything passed but a question only the person can answer.
    WaitingForConfirmation,
    Succeeded,
    Failed,
    Stopped,
    Declined,
}

impl RunState {
    /// Buho is working on it.
    pub fn is_active(self) -> bool {
        matches!(self, Self::Running | Self::Checking)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    pub step: String,
    pub version: u32,
    pub hash: String,
    pub state: RunState,
    #[serde(default)]
    pub exit: Option<i32>,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub checks: Vec<CheckResult>,
    #[serde(default)]
    pub stopping: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckResult {
    pub check: String,
    /// None: only the person can tell.
    pub passed: Option<bool>,
    #[serde(default)]
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Approval {
    pub hash: String,
    pub version: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ScriptNote {
    summary: String,
    saved: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScriptView {
    pub version: u32,
    pub hash: String,
    pub summary: String,
    pub saved: u64,
    pub text: String,
    pub approved: bool,
    /// The last approved one, when this one differs from it.
    pub previous: Option<String>,
    /// Secret variables this script names. Any script can read all of them.
    pub secrets: Vec<String>,
}

pub fn new_id() -> Result<String, String> {
    let mut bytes = [0u8; 12];
    getrandom::fill(&mut bytes).map_err(|err| err.to_string())?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn password(length: usize) -> Result<String, String> {
    const LETTERS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
    let mut out = String::new();
    while out.len() < length {
        let mut bytes = [0u8; 64];
        getrandom::fill(&mut bytes).map_err(|err| err.to_string())?;
        // Bytes past the last whole round would make some letters more likely.
        let fair = bytes.iter().filter(|byte| usize::from(**byte) < 256 / LETTERS.len() * LETTERS.len());
        out.extend(fair.map(|byte| LETTERS[usize::from(*byte) % LETTERS.len()] as char));
    }
    out.truncate(length);
    Ok(out)
}

fn script_hash(step: &str, script: &str, files: &str) -> String {
    let mut hasher = Sha256::new();
    for part in [step, files, script] {
        hasher.update((part.len() as u64).to_be_bytes());
        hasher.update(part);
    }
    hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
}

fn run_step<'a>(app: &'a AppFile, id: &str) -> Result<&'a RunStep, String> {
    app.steps
        .iter()
        .find_map(|step| match step {
            Step::Run(run) if run.id == id => Some(run),
            _ => None,
        })
        .ok_or_else(|| format!("There is no step {id} that runs a script."))
}

/// The step that turns on HTTPS needs its own handling of .env, which comes with the actions.
pub fn is_secure_step(app: &AppFile, id: &str) -> bool {
    app.addresses.values().any(|address| address.secure_step.as_deref() == Some(id))
}

/// Why a step cannot run now; empty when it can.
pub fn blocked(app: &AppFile, saved: &Saved, step: &RunStep) -> String {
    if is_secure_step(app, &step.id) {
        return "This version of Buho cannot turn on HTTPS yet.".into();
    }
    match &saved.server {
        None => return "Connect a server first.".into(),
        Some(server) if !server.found.problems.is_empty() => {
            return format!("The server is not ready: {}", server.found.problems.join(" "));
        }
        Some(_) => {}
    }
    for other in &app.steps {
        let ready = match other {
            Step::Run(run) => saved.finished.contains(&run.id),
            Step::Form(form) => saved.done.contains_key(&form.id),
        };
        let needed = step.after.iter().any(|id| id == other.id()) || matches!(other, Step::Form(form) if !form.optional);
        if needed && !ready && other.id() != step.id {
            return format!("Finish \"{}\" first.", other.title());
        }
    }
    String::new()
}

/// `.env` variables that hold a secret.
pub fn secret_names(app: &AppFile, saved: &Saved) -> Vec<String> {
    app.env
        .iter()
        .filter(|(_, value)| {
            let text = match value {
                EnvValue::Same(value) => value,
                EnvValue::Secured(both) => &both.value,
            };
            app_file::placeholders(text).unwrap_or_default().iter().any(|name| app.is_secret(name))
        })
        .map(|(name, _)| name.clone())
        .chain(variables(app, saved).into_iter().filter(|own| own.variable.secret && !own.replaced).map(|own| own.name))
        .collect()
}

/// The values of `.env`. An answer that was not given is empty.
pub fn env(app: &AppFile, saved: &Saved, secrets: &Secrets) -> Vec<(String, String)> {
    let value = |name: &str| match name.split_once('.') {
        Some(("generated", _)) => secrets.get(name).cloned(),
        Some(("input", key)) if app.is_secret(name) => secrets.get(key).map(|text| text.replace('\n', "\\n")),
        _ => value_of(app, saved, name),
    };
    app.env
        .iter()
        .map(|(name, text)| {
            let text = match text {
                EnvValue::Same(text) => text,
                EnvValue::Secured(both) => &both.value,
            };
            // Once through the text, so that a value with {{ }} in it stays as it is.
            let mut out = String::new();
            let mut rest = text.as_str();
            while let Some((before, (inside, after))) =
                rest.split_once("{{").and_then(|(before, rest)| Some((before, rest.split_once("}}")?)))
            {
                out += before;
                out += &value(inside).unwrap_or_default();
                rest = after;
            }
            (name.clone(), out + rest)
        })
        .chain(variables(app, saved).into_iter().filter(|own| !own.replaced).map(|own| {
            let value = if own.variable.secret {
                secrets.get(&secret_key(&own.name)).cloned().unwrap_or_default()
            } else {
                own.variable.value
            };
            (own.name, value)
        }))
        .collect()
}

/// Hidden or reordering characters would let a script look different from what it does.
fn check_script(script: &str) -> Result<String, String> {
    let script = script.replace("\r\n", "\n");
    if script.trim().is_empty() || script.len() > MAX_SCRIPT {
        return Err("The script must have 1 byte to 64 KB.".into());
    }
    let hidden = |c: char| {
        (c.is_control() && c != '\n' && c != '\t')
            || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{e0000}'..='\u{e007f}')
    };
    if let Some(line) = script.lines().position(|line| line.contains(hidden)) {
        return Err(format!("Line {} has a hidden character. Remove it.", line + 1));
    }
    Ok(script)
}

fn describe(check: &Check) -> String {
    match check {
        Check::Http { address } => format!("The address {address} answers"),
        Check::Dns { address } => format!("The name of the address {address} points at the server"),
        Check::Port { port } => format!("Port {port} can be reached"),
        Check::Confirm { question } => question.clone(),
    }
}

pub fn checks_text(step: &Step) -> Vec<String> {
    match step {
        Step::Run(step) => step.checks.iter().map(describe).collect(),
        Step::Form(step) => step.checks.iter().map(describe).collect(),
    }
}

fn run_checks(app: &AppFile, saved: &Saved, checks: &[Check], confirmed: bool, patient: bool) -> Vec<CheckResult> {
    checks
        .iter()
        .map(|check| {
            let result = match check {
                Check::Confirm { .. } => return CheckResult {
                    check: describe(check),
                    passed: confirmed.then_some(true),
                    detail: String::new(),
                },
                Check::Http { address } => {
                    let health = &app.addresses[address].health;
                    match value_of(app, saved, &format!("url.{address}")) {
                        Some(url) => answers(&format!("{url}{health}"), patient),
                        None => Err("Connect a server first.".into()),
                    }
                }
                Check::Dns { address } => points_here(app, saved, address),
                Check::Port { port } => reachable(saved, *port),
            };
            CheckResult {
                check: describe(check),
                passed: Some(result.is_ok()),
                detail: result.err().unwrap_or_default(),
            }
        })
        .collect()
}

fn answers(url: &str, patient: bool) -> Result<(), String> {
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(10)).redirects(0).build();
    let mut last = String::new();
    // Just after an install, a program may need a moment.
    for attempt in 0..if patient { 6 } else { 1 } {
        if attempt > 0 {
            thread::sleep(Duration::from_secs(5));
        }
        last = match agent.get(url).call() {
            Ok(response) if response.status() == 200 => return Ok(()),
            Ok(response) => format!("{url} answered {} instead of 200.", response.status()),
            Err(ureq::Error::Status(status, _)) => format!("{url} answered {status} instead of 200."),
            Err(_) => format!("Nothing answered at {url}. A firewall may block it."),
        };
    }
    Err(last)
}

fn points_here(app: &AppFile, saved: &Saved, address: &str) -> Result<(), String> {
    let server = saved.server.as_ref().ok_or("Connect a server first.")?;
    let host = crate::apps::host_of(app, saved, address).ok_or("Fill in the domain first.")?;
    let found: Vec<String> = (host.as_str(), 443)
        .to_socket_addrs()
        .map(|all| all.map(|at| at.ip().to_string()).collect())
        .unwrap_or_default();
    if found.contains(&server.address.ip) {
        Ok(())
    } else if found.is_empty() {
        Err(format!("{host} does not exist yet. Add the record; it can take a while to show up."))
    } else {
        Err(format!("{host} points at {}, not at {}.", found.join(", "), server.address.ip))
    }
}

fn reachable(saved: &Saved, port: u16) -> Result<(), String> {
    let server = saved.server.as_ref().ok_or("Connect a server first.")?;
    let at = SocketAddr::new(server.address.ip.parse().map_err(|_| "The server has no usable address.")?, port);
    let open = (0..2).any(|_| match TcpStream::connect_timeout(&at, Duration::from_secs(5)) {
        Ok(_) => true,
        // An answer: no firewall is in the way, only nothing listening yet.
        Err(err) => err.kind() == std::io::ErrorKind::ConnectionRefused,
    });
    if open { Ok(()) } else { Err(format!("A firewall blocks port {port}. Open it at your server's provider.")) }
}

/// What the background work of one run needs, as it was when the run started.
struct Job {
    app: AppFile,
    files: Vec<(String, Vec<u8>)>,
    script: String,
    minutes: u32,
}

impl Apps {
    fn script_folder(&self, id: &str, step: &str) -> std::path::PathBuf {
        // `step` is the id of a step of the checked file.
        self.dir.join(id).join("scripts").join(step)
    }

    fn log_path(&self, id: &str, run: &str) -> std::path::PathBuf {
        self.dir.join(id).join("runs").join(format!("{run}.log"))
    }

    fn latest_version(&self, id: &str, step: &str) -> u32 {
        fs::read_dir(self.script_folder(id, step))
            .map(|entries| {
                entries
                    .flatten()
                    .filter_map(|entry| entry.file_name().to_str()?.strip_suffix(".sh")?.parse().ok())
                    .max()
                    .unwrap_or(0)
            })
            .unwrap_or(0)
    }

    fn script_text(&self, id: &str, step: &str, version: u32) -> Option<String> {
        fs::read_to_string(self.script_folder(id, step).join(format!("{version}.sh"))).ok()
    }

    pub fn script(&self, id: &str, app: &AppFile, saved: &Saved, step: &str) -> Option<ScriptView> {
        let version = self.latest_version(id, step);
        let text = self.script_text(id, step, version)?;
        let note = fs::read(self.script_folder(id, step).join(format!("{version}.json")))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<ScriptNote>(&bytes).ok())
            .unwrap_or(ScriptNote { summary: String::new(), saved: 0 });
        let hash = script_hash(step, &text, &app.digest);
        let approval = saved.approved.get(step);
        let approved = approval.is_some_and(|approval| approval.hash == hash);
        let previous = approval
            .filter(|_| !approved)
            .and_then(|approval| self.script_text(id, step, approval.version))
            .filter(|previous| *previous != text);
        let names = |name: &String| {
            text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').any(|word| word == name)
        };
        let secrets = secret_names(app, saved).into_iter().filter(names).collect();
        Some(ScriptView { version, hash, summary: note.summary, saved: note.saved, text, approved, previous, secrets })
    }

    /// For the agent. Returns the new version.
    pub fn save_script(&self, id: &str, step: &str, script: &str, summary: &str) -> Result<u32, String> {
        let _held = self.hold();
        let (folder, app, mut saved) = self.open(id)?;
        run_step(&app, step)?;
        let script = check_script(script)?;
        let summary: String = check_script(summary).map_err(|_| "Say in the summary what the script does.")?;
        let summary: String = summary.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(300).collect();
        if saved.runs.get(step).is_some_and(|run| run.state.is_active()) {
            return Err("This step is running. Wait for it, or stop it with stop_run.".into());
        }
        let latest = self.latest_version(id, step);
        if self.script_text(id, step, latest).as_deref() == Some(script.as_str()) {
            return Ok(latest);
        }
        let version = latest + 1;
        let saved_at = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs());
        let note = serde_json::to_vec(&ScriptNote { summary, saved: saved_at }).map_err(|err| err.to_string())?;
        write_file(&self.script_folder(id, step).join(format!("{version}.json")), &note)?;
        write_file(&self.script_folder(id, step).join(format!("{version}.sh")), script.as_bytes())?;
        // A run that waits is about the newest script; the window shows the new one.
        if let Some(run) = saved.runs.get_mut(step).filter(|run| run.state == RunState::WaitingForApproval) {
            run.version = version;
            run.hash = script_hash(step, &script, &app.digest);
            write_state(&folder, &saved)?;
        }
        self.changed(id);
        Ok(version)
    }

    fn ready_script(&self, id: &str, app: &AppFile, saved: &Saved, step: &str) -> Result<ScriptView, String> {
        let why = blocked(app, saved, run_step(app, step)?);
        if !why.is_empty() {
            return Err(why);
        }
        if let Some(other) = saved.runs.values().find(|run| run.state.is_active()) {
            return Err(format!("The step {} is still running.", other.step));
        }
        self.script(id, app, saved, step).ok_or_else(|| "This step has no script yet.".into())
    }

    fn new_run(&self, id: &str, saved: &mut Saved, step: &str, script: &ScriptView, state: RunState) -> Result<Run, String> {
        let run = Run {
            id: new_id()?,
            step: step.into(),
            version: script.version,
            hash: script.hash.clone(),
            state,
            exit: None,
            message: String::new(),
            checks: Vec::new(),
            stopping: false,
        };
        if let Some(old) = saved.runs.insert(step.into(), run.clone()) {
            let _ = fs::remove_file(self.log_path(id, &old.id));
        }
        Ok(run)
    }

    /// For the agent: asks the person to run the newest script of a step.
    pub fn request_run(&self, id: &str, step: &str) -> Result<Run, String> {
        let _held = self.hold();
        let (folder, app, mut saved) = self.open(id)?;
        let script = self.ready_script(id, &app, &saved, step)?;
        if let Some(run) = saved.runs.get(step).filter(|run| run.state == RunState::WaitingForApproval) {
            return Ok(run.clone());
        }
        let run = self.new_run(id, &mut saved, step, &script, RunState::WaitingForApproval)?;
        write_state(&folder, &saved)?;
        self.changed(id);
        (self.on_request)(id);
        Ok(run)
    }

    /// For the window: the person looked at the script with this hash and wants it to run.
    pub fn start_step(self: &Arc<Self>, id: &str, step: &str, hash: &str) -> Result<AppView, String> {
        let _held = self.hold();
        let (folder, app, mut saved) = self.open(id)?;
        let script = self.ready_script(id, &app, &saved, step)?;
        if script.hash != hash {
            return Err("The script changed since you looked at it. Read it again.".into());
        }
        saved.approved.insert(step.into(), Approval { hash: script.hash.clone(), version: script.version });
        // The agent keeps the id it was given.
        let run = match saved.runs.get_mut(step).filter(|run| run.state == RunState::WaitingForApproval) {
            Some(run) => {
                run.state = RunState::Running;
                run.clone()
            }
            None => self.new_run(id, &mut saved, step, &script, RunState::Running)?,
        };
        saved.confirmed.remove(step);
        write_state(&folder, &saved)?;
        self.work(id, run, false);
        self.changed(id);
        self.view_held(id)
    }

    pub fn decline(&self, id: &str, step: &str, reason: &str) -> Result<AppView, String> {
        let _held = self.hold();
        let (folder, _, mut saved) = self.open(id)?;
        if let Some(run) = saved.runs.get_mut(step).filter(|run| run.state == RunState::WaitingForApproval) {
            run.state = RunState::Declined;
            run.message = reason.trim().chars().take(1000).collect();
            write_state(&folder, &saved)?;
            self.changed(id);
        }
        self.view_held(id)
    }

    /// The person's answer to a step's `confirm` checks.
    pub fn confirm(&self, id: &str, step: &str, yes: bool) -> Result<AppView, String> {
        let _held = self.hold();
        let (folder, app, mut saved) = self.open(id)?;
        if !app.steps.iter().any(|known| known.id() == step) {
            return Err("There is no such step.".into());
        }
        let answer = |results: &mut Vec<CheckResult>| {
            for result in results.iter_mut().filter(|result| result.passed.is_none()) {
                result.passed = Some(yes);
                if !yes {
                    result.detail = "The person said no.".into();
                }
            }
        };
        if yes {
            saved.confirmed.insert(step.into());
        } else {
            saved.confirmed.remove(step);
        }
        if let Some(results) = saved.checked.get_mut(step) {
            answer(results);
        }
        if let Some(run) = saved.runs.get_mut(step).filter(|run| run.state == RunState::WaitingForConfirmation) {
            answer(&mut run.checks);
            run.state = if yes { RunState::Succeeded } else { RunState::Failed };
            if yes {
                saved.finished.insert(step.into());
            }
        }
        write_state(&folder, &saved)?;
        self.changed(id);
        self.view_held(id)
    }

    /// Runs the checks of a step now. For a form, passing them finishes it.
    pub fn check_step(&self, id: &str, step: &str) -> Result<Vec<CheckResult>, String> {
        let (_, app, saved) = self.open(id)?;
        let found = app.steps.iter().find(|known| known.id() == step).ok_or("There is no such step.")?;
        let checks = match found {
            Step::Run(run) => &run.checks,
            Step::Form(form) => &form.checks,
        };
        let results = run_checks(&app, &saved, checks, saved.confirmed.contains(step), false);
        if let Step::Form(form) = found {
            let _held = self.hold();
            let (folder, _, mut now) = self.open(id)?;
            // Only for the answers and the server that were checked.
            let same = form.inputs.iter().all(|name| now.values.get(name) == saved.values.get(name))
                && now.server.as_ref().map(|server| &server.address) == saved.server.as_ref().map(|server| &server.address);
            if same && now.done.contains_key(step) {
                now.checked.insert(step.into(), results.clone());
                write_state(&folder, &now)?;
                self.changed(id);
            }
        }
        Ok(results)
    }

    pub fn find_run(&self, id: &str, run: &str) -> Result<Run, String> {
        let (_, _, saved) = self.open(id)?;
        saved.runs.into_values().find(|known| known.id == run).ok_or_else(|| "That run is gone: a newer one took its place.".into())
    }

    /// The output from byte `after` on, at most `limit` bytes, and where the next part starts.
    pub fn log(&self, id: &str, run: &str, after: u64, limit: usize) -> (String, u64) {
        let bytes = fs::read(self.log_path(id, run)).unwrap_or_default();
        let text = String::from_utf8_lossy(&bytes);
        let mut from = usize::try_from(after).unwrap_or(usize::MAX).min(text.len());
        while !text.is_char_boundary(from) {
            from -= 1;
        }
        let mut to = from.saturating_add(limit).min(text.len());
        while !text.is_char_boundary(to) {
            to -= 1;
        }
        (text[from..to].to_string(), to as u64)
    }

    pub fn log_end(&self, id: &str, run: &str, limit: u64) -> String {
        let size = fs::metadata(self.log_path(id, run)).map_or(0, |meta| meta.len());
        self.log(id, run, size.saturating_sub(limit), usize::MAX).0
    }

    /// Changes a run that is still there and still at work; false when it is not.
    fn update(&self, id: &str, run: &str, change: impl FnOnce(&mut Run)) -> Result<bool, String> {
        let _held = self.hold();
        let (folder, _, mut saved) = self.open(id)?;
        let Some(found) = saved.runs.values_mut().find(|known| known.id == run && known.state.is_active()) else {
            return Ok(false);
        };
        change(found);
        let (step, state) = (found.step.clone(), found.state);
        if state == RunState::Succeeded {
            saved.finished.insert(step);
        } else if !state.is_active() && state != RunState::WaitingForConfirmation {
            // Its settings may not have reached the app.
            saved.settings_changed = true;
        }
        write_state(&folder, &saved)?;
        self.changed(id);
        Ok(true)
    }

    pub fn stop(&self, id: &str, run: &str) -> Result<Run, String> {
        let known = self.find_run(id, run)?;
        match known.state {
            RunState::WaitingForApproval => {
                self.decline(id, &known.step, "It was taken back.")?;
            }
            RunState::Checking => {
                self.update(id, run, |run| run.state = RunState::Stopped)?;
            }
            RunState::Running => {
                self.update(id, run, |run| run.stopping = true)?;
                let (_, _, saved) = self.open(id)?;
                let server = saved.server.ok_or("The server is no longer connected.")?;
                let key = self.server_key(id)?;
                let target = Target { address: &server.address, key: &key, host_line: &server.host_line, app: id };
                remote_run::stop(&target, run)?;
            }
            _ => return Err("That run already ended.".into()),
        }
        self.find_run(id, run)
    }

    /// Follows the runs that were going on when Buho was closed.
    pub fn resume(self: &Arc<Self>) {
        for card in self.list() {
            let Ok((_, _, saved)) = self.open(&card.id) else { continue };
            for run in saved.runs.into_values().filter(|run| run.state.is_active()) {
                self.work(&card.id, run, true);
            }
        }
    }

    fn work(self: &Arc<Self>, id: &str, run: Run, resumed: bool) {
        let (apps, id) = (Arc::clone(self), id.to_string());
        thread::spawn(move || {
            if let Err(message) = apps.drive(&id, &run, resumed) {
                journal::write("app run", &message);
                let _ = apps.update(&id, &run.id, |run| {
                    run.state = if run.stopping { RunState::Stopped } else { RunState::Failed };
                    run.message = message;
                });
            }
        });
    }

    /// Generated passwords and image versions that do not exist yet are made here, once.
    fn prepare(&self, id: &str, app: &AppFile) -> Result<(), String> {
        let (_, _, saved) = self.open(id)?;
        let mut versions = BTreeMap::new();
        for (name, version) in app.versions.iter().filter(|(name, _)| !saved.versions.contains_key(*name)) {
            let image = if version.image.contains('/') { version.image.clone() } else { format!("library/{}", version.image) };
            if image.split('/').next().is_some_and(|first| first.contains('.')) {
                return Err(format!("Buho can look up versions on Docker Hub only, not of {image}."));
            }
            let found = deploy::highest_published(&image)
                .map_err(|_| format!("Buho could not find a version of {image} on Docker Hub."))?;
            versions.insert(name.clone(), found);
        }
        let _held = self.hold();
        let (folder, _, mut saved) = self.open(id)?;
        let mut secrets = self.vault.load(&self.dir, id)?;
        let before = secrets.len();
        for (name, made) in &app.generated {
            let name = format!("generated.{name}");
            if !secrets.contains_key(&name) {
                secrets.insert(name, password(made.length)?);
            }
        }
        if secrets.len() != before {
            self.vault.save(&self.dir, id, &secrets)?;
        }
        saved.versions.extend(versions);
        write_state(&folder, &saved)
    }

    fn job(&self, id: &str, run: &Run) -> Result<Job, String> {
        let bundle = app_file::read_folder(&self.dir.join(id).join("app"))?;
        let script = self.script_text(id, &run.step, run.version).ok_or("The script is gone.")?;
        // What runs is what was approved, also when a file on this computer changed in between.
        if script_hash(&run.step, &script, &bundle.digest) != run.hash {
            return Err("The script on this computer is not the one you approved.".into());
        }
        let minutes = run_step(&bundle.app, &run.step)?.timeout_minutes.unwrap_or(DEFAULT_MINUTES);
        let files = bundle.contents.into_iter().filter(|(name, _)| name != app_file::APP_FILE).collect();
        Ok(Job { app: bundle.app, files, script, minutes })
    }

    fn drive(&self, id: &str, run: &Run, resumed: bool) -> Result<(), String> {
        let job = self.job(id, run)?;
        if !resumed {
            self.prepare(id, &job.app)?;
        }
        let (saved, secrets) = {
            let _held = self.hold();
            let (folder, _, mut saved) = self.open(id)?;
            if !resumed {
                saved.settings_changed = false; // these are the settings that go to the server
                write_state(&folder, &saved)?;
            }
            (saved, self.vault.load(&self.dir, id)?)
        };
        let server = saved.server.clone().ok_or("Connect a server first.")?;
        let key = secrets.get(SERVER_KEY).ok_or("The server's key is missing. Connect it again.")?;
        let target = Target { address: &server.address, key, host_line: &server.host_line, app: id };
        let mut redactor = Redactor::new(secrets.values().map(String::as_str));

        if !resumed {
            let mut extra = vec![
                ("BUHO_APP".to_string(), id.to_string()),
                ("BUHO_SERVER_IP".to_string(), server.address.ip.clone()),
            ];
            for name in job.app.addresses.keys() {
                let host = crate::apps::host_of(&job.app, &saved, name).unwrap_or_default();
                extra.push((format!("BUHO_HOST_{}", name.to_uppercase()), host));
            }
            let env = env(&job.app, &saved, &secrets);
            let work = Work {
                run: &run.id,
                files: &job.files,
                env: &env,
                extra: &extra,
                script: &job.script,
                minutes: job.minutes,
            };
            if let Err(message) = remote_run::start(&target, &work) {
                // The connection may have ended just after the script started.
                let there = remote_run::follow(&target, &run.id, 0);
                if !matches!(there, Ok((_, progress)) if progress != Progress::Missing) {
                    return Err(redactor.text(&message));
                }
            }
        }

        let code = self.follow(id, run, &target, &mut redactor)?;
        let Some(code) = code else { return Ok(()) }; // replaced, or the app is gone
        if code != 0 {
            self.update(id, &run.id, |run| {
                run.exit = Some(code);
                run.state = if run.stopping { RunState::Stopped } else { RunState::Failed };
                run.message = if code == 124 && !run.stopping {
                    format!("It took longer than {} minutes and was stopped.", job.minutes)
                } else {
                    format!("The script ended with the error code {code}.")
                };
            })?;
            return Ok(());
        }
        if !self.update(id, &run.id, |run| {
            run.exit = Some(0);
            run.state = RunState::Checking;
        })? {
            return Ok(());
        }
        let checks = run_checks(&job.app, &saved, &run_step(&job.app, &run.step)?.checks, false, true);
        self.update(id, &run.id, |run| {
            run.state = if checks.iter().any(|check| check.passed == Some(false)) {
                run.message = "The script worked, but a check did not pass.".into();
                RunState::Failed
            } else if checks.iter().any(|check| check.passed.is_none()) {
                RunState::WaitingForConfirmation
            } else {
                RunState::Succeeded
            };
            run.checks = checks;
        })?;
        Ok(())
    }

    /// Copies the output here until the script ends. None when nobody waits for this run any more.
    fn follow(&self, id: &str, run: &Run, target: &Target, redactor: &mut Redactor) -> Result<Option<i32>, String> {
        let path = self.log_path(id, &run.id);
        write_file(&path, b"")?;
        let mut kept = 0u64;
        let mut append = |text: &str| -> Result<(), String> {
            if text.is_empty() || kept > MAX_LOG {
                return Ok(());
            }
            kept += text.len() as u64;
            let mut file = fs::OpenOptions::new().append(true).open(&path).map_err(|err| err.to_string())?;
            file.write_all(text.as_bytes()).map_err(|err| err.to_string())?;
            if kept > MAX_LOG {
                let _ = file.write_all(b"\n[Buho keeps the first 5 MB of the output.]\n");
            }
            Ok(())
        };
        let mut offset = 0u64;
        let mut failures = 0u32;
        loop {
            // Also ends this when the server was disconnected or the app removed.
            if !self.find_run(id, &run.id).is_ok_and(|run| run.state.is_active()) {
                return Ok(None);
            }
            let (data, progress) = match remote_run::follow(target, &run.id, offset) {
                Ok(found) => found,
                Err(message) => {
                    // The script goes on without us.
                    failures += 1;
                    if failures == 2 {
                        self.update(id, &run.id, |run| {
                            run.message = format!("Buho lost the server and keeps trying. The script goes on there. {message}");
                        })?;
                    }
                    thread::sleep(Duration::from_secs(u64::from(failures.min(6)) * 5));
                    continue;
                }
            };
            if failures >= 2 {
                self.update(id, &run.id, |run| run.message.clear())?;
            }
            failures = 0;
            offset += data.len() as u64;
            if !data.is_empty() {
                append(&redactor.push(&data))?;
                self.changed(id);
            }
            match progress {
                Progress::Running => {
                    // Many small pieces of output need not be many connections.
                    if data.len() < 1000 {
                        thread::sleep(Duration::from_secs(1));
                    }
                }
                Progress::Ended(code) => {
                    append(&redactor.finish())?;
                    return Ok(Some(code));
                }
                Progress::Interrupted => {
                    append(&redactor.finish())?;
                    return Err("The script was cut off: the server restarted, or something ended it.".into());
                }
                Progress::Missing => return Err("The server no longer knows this run.".into()),
            }
        }
    }

    /// A generated password the project wants the person to see, such as the first admin password.
    pub fn shown_password(&self, id: &str, name: &str) -> Result<String, String> {
        let _held = self.hold();
        let (_, app, _) = self.open(id)?;
        if !app.generated.get(name).is_some_and(|made| made.show.is_some()) {
            return Err("That password is not shown.".into());
        }
        let found = self.vault.load(&self.dir, id)?.remove(&format!("generated.{name}"));
        found.ok_or_else(|| "It is made when the first step runs.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_file::tests::SAMPLE;
    use crate::apps::tests::{SIGN_IN, answers, with_sample, with_server};
    use std::path::Path;

    #[test]
    fn env_is_filled_in_and_a_value_is_never_read_as_a_placeholder() {
        let bundle = app_file::read_folder(Path::new(SAMPLE)).unwrap();
        let mut saved = Saved::default();
        saved.values.insert("adminLogins".into(), "{{generated.dbPassword}}".into());
        saved.versions.insert("app".into(), "0.1.9".into());
        let secrets = Secrets::from([
            ("generated.dbPassword".to_string(), "db-pass-word".to_string()),
            ("githubAppKey".to_string(), "line1\nline2".to_string()),
        ]);
        let env: BTreeMap<_, _> = env(&bundle.app, &saved, &secrets).into_iter().collect();
        assert_eq!(env["POSTGRES_PASSWORD"], "db-pass-word");
        assert_eq!(env["ADMIN_GITHUB_LOGINS"], "{{generated.dbPassword}}");
        assert_eq!(env["GITHUB_APP_PRIVATE_KEY"], "line1\\nline2");
        assert_eq!(env["TICKET_RUNNER_VERSION"], "0.1.9");
        assert_eq!((env["GITHUB_CLIENT_ID"].as_str(), env["TICKET_RUNNER_BIND"].as_str()), ("", "8000"));
        let secret = secret_names(&bundle.app, &saved);
        assert!(secret.contains(&"POSTGRES_PASSWORD".to_string()) && !secret.contains(&"PUBLIC_URL".to_string()));
    }

    #[test]
    fn a_script_needs_the_persons_yes_and_a_changed_one_needs_it_again() {
        let (dir, apps) = with_sample("approve");
        let apps = Arc::new(apps);
        assert!(apps.request_run("tickets", "install").unwrap_err().contains("Connect a server"));
        with_server(&apps, vec![]);
        assert!(apps.request_run("tickets", "install").unwrap_err().contains("no script"));
        assert_eq!(apps.save_script("tickets", "install", "echo $SECRET_KEY\n", "First").unwrap(), 1);
        assert_eq!(apps.save_script("tickets", "install", "echo $SECRET_KEY\n", "Same").unwrap(), 1);
        let run = apps.request_run("tickets", "install").unwrap();
        assert_eq!(run.state, RunState::WaitingForApproval);
        assert_eq!(apps.request_run("tickets", "install").unwrap().id, run.id);

        let script = |apps: &Apps| {
            let (_, app, saved) = apps.open("tickets").unwrap();
            apps.script("tickets", &app, &saved, "install").unwrap()
        };
        let first = script(&apps);
        assert_eq!((first.approved, first.secrets.as_slice()), (false, &["SECRET_KEY".to_string()][..]));
        // The agent changes it while the person reads: their yes was for the old one.
        apps.save_script("tickets", "install", "echo two\n", "Second").unwrap();
        assert!(apps.start_step("tickets", "install", &first.hash).unwrap_err().contains("changed"));
        assert_eq!(apps.find_run("tickets", &run.id).unwrap().version, 2);

        // Approved once, as start_step leaves it.
        let (folder, _, mut saved) = apps.open("tickets").unwrap();
        saved.approved.insert("install".into(), Approval { hash: script(&apps).hash, version: 2 });
        write_state(&folder, &saved).unwrap();
        assert!(script(&apps).approved);
        apps.save_script("tickets", "install", "echo three\n", "Third").unwrap();
        let third = script(&apps);
        assert_eq!((third.approved, third.previous.as_deref()), (false, Some("echo two\n")));

        apps.decline("tickets", "install", "Use compose").unwrap();
        let declined = apps.find_run("tickets", &run.id).unwrap();
        assert_eq!((declined.state, declined.message.as_str()), (RunState::Declined, "Use compose"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_step_waits_for_what_it_needs() {
        let (dir, apps) = with_sample("blocked");
        with_server(&apps, vec!["It has 1 MB of memory.".into()]);
        apps.save_script("tickets", "install", "true", "x").unwrap();
        assert!(apps.request_run("tickets", "install").unwrap_err().contains("1 MB"));
        apps.save_script("tickets", "https", "true", "x").unwrap();
        assert!(apps.request_run("tickets", "https").unwrap_err().contains("HTTPS"));
        for step in ["domain", "nope", "../install"] {
            assert!(apps.save_script("tickets", step, "true", "x").is_err());
        }
        assert!(apps.shown_password("tickets", "dbPassword").unwrap_err().contains("not shown"));
        assert!(apps.shown_password("tickets", "adminPassword").unwrap_err().contains("first step"));
        apps.save_step("tickets", "github-sign-in", answers(&SIGN_IN)).unwrap();
        assert!(apps.open("tickets").unwrap().2.settings_changed);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_script_cannot_hide_what_it_does() {
        for bad in ["", " \n", "echo a\u{202e}b", "echo \u{200b}", "a\rb", "a\u{1b}[1A", "a\0"] {
            assert!(check_script(bad).is_err(), "{bad:?}");
        }
        assert!(check_script(&"x".repeat(MAX_SCRIPT + 1)).is_err());
        assert_eq!(check_script("echo é\r\n\ttab\n").unwrap(), "echo é\n\ttab\n");
        let made = password(48).unwrap();
        assert!(made.len() == 48 && made != password(48).unwrap());
    }

    /// Against a real sshd that is also reachable on port 47580; see server_link's test of the same name.
    #[test]
    #[ignore = "needs an SSH server"]
    fn a_real_server() {
        use crate::apps::Apps;
        use crate::server_link::Address;
        use crate::vault::{Vault, tests::MemoryStore};
        use std::time::Instant;

        let given = std::env::var("BUHO_TEST_SSH").unwrap();
        let parts: Vec<&str> = given.splitn(3, ' ').collect();
        let dir = crate::apps::tests::temp_dir("runs");
        let project = dir.join("project");
        let file = serde_json::json!({
            "buho": 1, "id": "demo", "name": "Demo", "summary": "", "server": { "memoryMb": 512, "ports": [47580] },
            "files": ["site/index.html"],
            "addresses": { "web": { "port": 47580, "health": "/site/index.html" } },
            "generated": { "password": { "length": 20, "keep": "forever", "show": "Password" } },
            "env": { "PASSWORD": "{{generated.password}}", "ODD": "it's $HOME" },
            "steps": [{
                "id": "install", "title": "Install", "kind": "run", "instructions": "x", "timeoutMinutes": 2,
                "checks": [{ "type": "http", "address": "web" }]
            }]
        });
        write_file(&project.join("buho.json"), file.to_string().as_bytes()).unwrap();
        write_file(&project.join("site/index.html"), b"hello").unwrap();
        let store = MemoryStore::default();
        let open = |dir: &Path| Arc::new(Apps::new(dir, Vault::new(Box::new(store.clone())), Box::new(|_| ()), Box::new(|_| ())));
        let apps = open(&dir);
        apps.add(&project, &apps.preview(&project).unwrap().digest).unwrap();
        // A user with sudo: everything goes through `sudo -n bash -s`.
        let address = Address::new(parts[0], parts[1], "deploy").unwrap();
        let key = Path::new(parts[2]).join("key").display().to_string();
        let view = apps.connect("demo", address, &key).unwrap();
        assert!(view.server.unwrap().found.problems.is_empty());

        let start = |apps: &Arc<Apps>, script: &str| -> String {
            apps.save_script("demo", "install", script, "test").unwrap();
            let asked = apps.request_run("demo", "install").unwrap();
            let (_, app, saved) = apps.open("demo").unwrap();
            let hash = apps.script("demo", &app, &saved, "install").unwrap().hash;
            apps.start_step("demo", "install", &hash).unwrap();
            asked.id
        };
        let until = |apps: &Apps, run: &str, done: &dyn Fn(&Run, &str) -> bool| -> (Run, String) {
            let begun = Instant::now();
            loop {
                let (now, log) = (apps.find_run("demo", run).unwrap(), apps.log("demo", run, 0, usize::MAX).0);
                if done(&now, &log) {
                    return (now, log);
                }
                assert!(begun.elapsed() < Duration::from_secs(60), "{now:?}\n{log}");
                thread::sleep(Duration::from_millis(200));
            }
        };
        let ended = |run: &Run, _: &str| !run.state.is_active();

        // It fails and prints what it should not.
        let run = start(&apps, "set -e\npwd; id -u; echo \"$ODD $BUHO_APP\"\necho \"pw=$PASSWORD\"; cat .env; stat -c %a .env site/index.html\nls .buho/run-*/env || true\nexit 3\n");
        let (failed, log) = until(&apps, &run, &ended);
        println!("{failed:?}\n{log}");
        assert_eq!((failed.state, failed.exit), (RunState::Failed, Some(3)));
        let password = apps.shown_password("demo", "password").unwrap();
        assert!(password.len() == 20 && !log.contains(&password) && log.contains("pw=[secret]"));
        assert!(log.starts_with("/opt/buho/demo\n0\nit's $HOME demo\n") && log.contains("600\n644"));
        assert!(log.contains("No such file"), "the exported secrets stay on the server");

        // A mistake in the script itself runs none of it.
        let (broken, log) = until(&apps, &start(&apps, "echo started\nif true; then\n"), &ended);
        assert!(broken.state == RunState::Failed && !log.contains("started") && log.contains("syntax error"), "{log}");

        // It is stopped, with what it started.
        let run = start(&apps, "echo up; sleep 1234 & sleep 1234\n");
        until(&apps, &run, &|_, log| log.contains("up"));
        assert!(apps.request_run("demo", "install").unwrap_err().contains("still running"));
        apps.stop("demo", &run).unwrap();
        assert_eq!(until(&apps, &run, &ended).0.state, RunState::Stopped);

        // The connection breaks and Buho is opened again while it runs. What it leaves running does not hold the lock.
        let run = start(
            &apps,
            "pgrep -f 'sleep 123[4]' && exit 9\necho one\nsleep 3\npkill -f 'sshd: deploy' || pkill sshd-session || true\nsleep 3\necho two\nsetsid python3 -m http.server 47580 >/dev/null 2>&1 &\nsleep 1\necho three\n",
        );
        until(&apps, &run, &|_, log| log.contains("one"));
        // The Buho that was closed cannot be ended inside a test, so the new one gets its own copy of the files.
        let copy = crate::apps::tests::temp_dir("runs-again");
        assert!(std::process::Command::new("cp").arg("-R").arg(dir.join("apps")).arg(&copy).status().unwrap().success());
        let second = open(&copy);
        second.resume();
        let (worked, log) = until(&second, &run, &ended);
        println!("{worked:?}\n{log}");
        assert_eq!(worked.state, RunState::Succeeded);
        assert!(log.contains("one\ntwo\nthree"));
        assert!(second.view("demo").unwrap().steps[0].state == crate::apps::StepState::Done);

        // It ends well, and the app does not answer.
        let (failed, _) = until(&second, &start(&second, "pkill -f http.server\n"), &ended);
        assert!(failed.state == RunState::Failed && failed.checks[0].detail.contains("Nothing answered"), "{failed:?}");
        let _ = fs::remove_dir_all(copy);
        let _ = fs::remove_dir_all(dir);
    }
}
