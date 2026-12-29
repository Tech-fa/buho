//! Apps added from a project's `buho/` folder. Each has a folder in `<app data>/apps/<id>/`: a copy of the checked
//! files (`app/`), what was answered (`state.json`) and the encrypted secrets (`secrets`, see vault.rs).
//! Scripts and runs are in app_runs.rs. The page is never sent a secret, only whether one is saved.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

use crate::app_file::{self, AppFile, Bundle, FormStep, InputType, Step};
use crate::app_runs::{self, Approval, CheckResult, Run, RunState, ScriptView};
use crate::app_settings::{Variable, VariableView, variables};
use crate::server_link::{self, Address, Found};
use crate::vault::Vault;

const APP_DIR: &str = "app";
const STATE_FILE: &str = "state.json";
/// The SSH key among the app's secrets. An input cannot have a dot in its name.
pub(crate) const SERVER_KEY: &str = "server.key";

pub struct Apps {
    pub(crate) dir: PathBuf,
    pub(crate) vault: Vault,
    /// Tells the window that an app changed.
    on_change: Box<dyn Fn(&str) + Send + Sync>,
    /// Tells it that an agent asks for something.
    pub(crate) on_request: Box<dyn Fn(&str) + Send + Sync>,
    /// One change at a time: every change reads, edits and writes whole files.
    lock: Mutex<()>,
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Saved {
    /// Answers that are not secret.
    #[serde(default)]
    pub(crate) values: BTreeMap<String, String>,
    /// Form steps that were saved, with what their `redoWhen` values were then (none: not known yet).
    #[serde(default)]
    pub(crate) done: BTreeMap<String, BTreeMap<String, Option<String>>>,
    #[serde(default)]
    pub(crate) server: Option<Server>,
    /// Added by the person to what the project's file sets.
    #[serde(default)]
    pub(crate) variables: BTreeMap<String, Variable>,
    /// Image versions the app was installed with.
    #[serde(default)]
    pub(crate) versions: BTreeMap<String, String>,
    /// The last run of each step.
    #[serde(default)]
    pub(crate) runs: BTreeMap<String, Run>,
    #[serde(default)]
    pub(crate) approved: BTreeMap<String, Approval>,
    /// Run steps that worked on this server.
    #[serde(default)]
    pub(crate) finished: BTreeSet<String>,
    /// Results of the checks of form steps.
    #[serde(default)]
    pub(crate) checked: BTreeMap<String, Vec<CheckResult>>,
    /// Steps whose `confirm` question was answered with yes.
    #[serde(default)]
    pub(crate) confirmed: BTreeSet<String>,
    /// Addresses that are on HTTPS, with the host name their certificate is for.
    #[serde(default)]
    pub(crate) https: BTreeMap<String, String>,
    /// Answers changed after they were last sent to the server.
    #[serde(default)]
    pub(crate) settings_changed: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Server {
    pub(crate) address: Address,
    /// The server's known_hosts line. Every later connection must show the same identity.
    pub(crate) host_line: String,
    pub(crate) found: Found,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub digest: String,
    pub files: Vec<String>,
    pub steps: Vec<String>,
    pub secrets: Vec<String>,
    pub memory_mb: u32,
    pub ports: Vec<u16>,
}

#[derive(Debug, Serialize)]
pub struct Card {
    pub id: String,
    pub name: String,
    pub summary: String,
    /// Why the saved app cannot be opened; empty when it can.
    pub problem: String,
    /// An agent or a check waits for the person.
    pub waiting: bool,
    pub running: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppView {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub memory_mb: u32,
    pub disk_gb: Option<u32>,
    pub ports: Vec<u16>,
    pub server: Option<ServerView>,
    /// The installed app does not have the newest answers.
    pub settings_changed: bool,
    pub variables: Vec<VariableView>,
    /// Passwords Buho made that the person needs: name and what it is for.
    pub passwords: Vec<(String, String)>,
    pub steps: Vec<StepView>,
}

#[derive(Debug, Serialize)]
pub struct ServerView {
    #[serde(flatten)]
    pub address: Address,
    pub fingerprint: String,
    #[serde(flatten)]
    pub found: Found,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum StepState {
    /// Needs an answer.
    Open,
    /// Answered, and something can only be finished or checked once there is a server.
    Waiting,
    Done,
    /// Answered, but a value it depends on changed since.
    Redo,
}

#[derive(Debug, Serialize)]
pub struct RunView {
    #[serde(flatten)]
    pub run: Run,
    /// The end of the output.
    pub log: String,
}

#[derive(Debug, Serialize)]
pub struct StepView {
    pub id: String,
    pub title: String,
    pub kind: &'static str,
    pub optional: bool,
    pub after: Vec<String>,
    pub text: String,
    pub links: Vec<String>,
    pub copy: Vec<CopyView>,
    pub inputs: Vec<InputView>,
    pub state: StepState,
    /// Why a run step cannot start; empty when it can.
    pub blocked: String,
    pub script: Option<ScriptView>,
    pub run: Option<RunView>,
    pub checks: Vec<String>,
    pub check_results: Vec<CheckResult>,
}

#[derive(Debug, Serialize)]
pub struct CopyView {
    pub label: String,
    /// None until everything in it is known.
    pub value: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InputView {
    pub name: String,
    pub label: String,
    #[serde(rename = "type")]
    pub kind: InputType,
    pub help: String,
    pub placeholder: String,
    pub choices: Vec<String>,
    pub required: bool,
    /// Empty for a secret.
    pub value: String,
    pub has_value: bool,
}

/// Writes a private file in one go: a crash leaves the old file or the new one, never half of one.
pub fn write_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let failed = |err: std::io::Error| format!("Could not save {}: {err}", path.display());
    let folder = path.parent().ok_or("That file has no folder.")?;
    fs::create_dir_all(folder).map_err(failed)?;
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".new");
    let draft = path.with_file_name(name);
    let _ = fs::remove_file(&draft);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&draft).map_err(failed)?;
    file.write_all(bytes).and_then(|()| file.sync_all()).map_err(failed)?;
    drop(file);
    fs::rename(&draft, path).map_err(failed)
}

impl Apps {
    pub fn new(
        data_dir: &Path,
        vault: Vault,
        on_change: Box<dyn Fn(&str) + Send + Sync>,
        on_request: Box<dyn Fn(&str) + Send + Sync>,
    ) -> Self {
        Self { dir: data_dir.join("apps"), vault, on_change, on_request, lock: Mutex::new(()) }
    }

    pub(crate) fn changed(&self, id: &str) {
        (self.on_change)(id);
    }

    pub(crate) fn hold(&self) -> MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The id comes from the page and becomes a path.
    pub(crate) fn folder(&self, id: &str) -> Result<PathBuf, String> {
        let folder = self.dir.join(id);
        if app_file::is_id(id) && folder.is_dir() {
            Ok(folder)
        } else {
            Err("That app is not in Buho.".into())
        }
    }

    pub(crate) fn open(&self, id: &str) -> Result<(PathBuf, AppFile, Saved), String> {
        let folder = self.folder(id)?;
        let app = app_file::read_folder(&folder.join(APP_DIR))?.app;
        let saved = match fs::read(folder.join(STATE_FILE)) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|err| format!("The saved answers of this app cannot be read: {err}"))?,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Saved::default(),
            Err(err) => return Err(err.to_string()),
        };
        Ok((folder, app, saved))
    }

    fn free(&self, bundle: &Bundle) -> Result<(), String> {
        if self.dir.join(&bundle.app.id).exists() {
            return Err(format!("Buho already has an app with the id {}.", bundle.app.id));
        }
        Ok(())
    }

    pub fn preview(&self, chosen: &Path) -> Result<Preview, String> {
        let bundle = app_file::read_folder(chosen)?;
        self.free(&bundle)?;
        let app = &bundle.app;
        Ok(Preview {
            id: app.id.clone(),
            name: app.name.clone(),
            summary: app.summary.clone(),
            digest: bundle.digest.clone(),
            files: app.files.clone(),
            steps: app.steps.iter().map(|step| step.title().to_string()).collect(),
            secrets: app.inputs.values().filter(|input| input.kind.is_secret()).map(|input| input.label.clone()).collect(),
            memory_mb: app.server.memory_mb,
            ports: app.server.ports.clone(),
        })
    }

    pub fn add(&self, chosen: &Path, digest: &str) -> Result<(), String> {
        let _held = self.hold();
        let bundle = app_file::read_folder(chosen)?;
        if bundle.digest != digest {
            return Err("The folder changed since you looked at it. Choose it again.".into());
        }
        self.free(&bundle)?;
        // Built aside and moved in place, so a half copied app never shows up. The name is not an app id.
        let draft = self.dir.join(format!(".new-{}", bundle.app.id));
        let _ = fs::remove_dir_all(&draft);
        for (name, bytes) in &bundle.contents {
            write_file(&draft.join(APP_DIR).join(name), bytes)?;
        }
        fs::rename(&draft, self.dir.join(&bundle.app.id)).map_err(|err| format!("Could not add the app: {err}"))
    }

    pub fn list(&self) -> Vec<Card> {
        let mut ids: Vec<String> = fs::read_dir(&self.dir)
            .map(|entries| entries.flatten().filter_map(|entry| entry.file_name().into_string().ok()).collect())
            .unwrap_or_default();
        ids.retain(|id| self.folder(id).is_ok());
        ids.sort();
        ids.into_iter()
            .map(|id| match self.open(&id) {
                Ok((_, app, saved)) => {
                    let any = |test: fn(RunState) -> bool| saved.runs.values().any(|run| test(run.state));
                    Card {
                        id,
                        name: app.name,
                        summary: app.summary,
                        problem: String::new(),
                        waiting: any(|state| matches!(state, RunState::WaitingForApproval | RunState::WaitingForConfirmation)),
                        running: any(RunState::is_active),
                    }
                }
                Err(problem) => {
                    Card { name: id.clone(), id, summary: String::new(), problem, waiting: false, running: false }
                }
            })
            .collect()
    }

    pub fn view(&self, id: &str) -> Result<AppView, String> {
        let _held = self.hold();
        self.view_held(id)
    }

    pub(crate) fn view_held(&self, id: &str) -> Result<AppView, String> {
        let (_, app, saved) = self.open(id)?;
        // The secrets are not opened for this: `values` has the name of each saved one.
        let steps = app.steps.iter().map(|step| self.step_view(id, &app, &saved, step)).collect();
        Ok(AppView {
            id: app.id.clone(),
            name: app.name.clone(),
            summary: app.summary.clone(),
            memory_mb: app.server.memory_mb,
            disk_gb: app.server.disk_gb,
            ports: app.server.ports.clone(),
            server: saved.server.as_ref().map(|server| ServerView {
                fingerprint: server_link::fingerprint(&server.host_line),
                address: server.address.clone(),
                found: server.found.clone(),
            }),
            settings_changed: saved.settings_changed && !saved.finished.is_empty(),
            variables: variables(&app, &saved),
            passwords: app
                .generated
                .iter()
                .filter(|_| !saved.approved.is_empty()) // made when the first script ran
                .filter_map(|(name, made)| Some((name.clone(), made.show.clone()?)))
                .collect(),
            steps,
        })
    }

    /// Connects to a server the person already has, and saves it when that worked. The key is read from its file
    /// here; an empty path uses the saved one, for a changed address or user name.
    pub fn connect(&self, id: &str, address: Address, key_path: &str) -> Result<AppView, String> {
        // Not held while connecting, which can take a while: the page can still be used.
        let (_, app, saved) = self.open(id)?;
        let key = if !key_path.is_empty() {
            server_link::read_key(Path::new(key_path))?
        } else if saved.server.is_some() {
            self.server_key(id)?
        } else {
            return Err("Choose the private key file.".into());
        };
        // The same machine must still be the same one; another address is another machine.
        let known = saved.server.as_ref().filter(|old| old.address.ip == address.ip && old.address.port == address.port);
        let line = known.map_or("", |old| old.host_line.as_str());
        let (found, host_line) = server_link::look(&address, &key, line, id, &app.server)?;

        let _held = self.hold();
        let (folder, _, mut saved) = self.open(id)?;
        let same = saved.server.as_ref().is_some_and(|old| old.address.ip == address.ip && old.address.port == address.port);
        if !same {
            if saved.runs.values().any(|run| run.state.is_active()) {
                return Err("A script is running on the other server. Stop it first.".into());
            }
            saved.forget_server();
        }
        let mut secrets = self.vault.load(&self.dir, id)?;
        secrets.insert(SERVER_KEY.into(), key);
        self.vault.save(&self.dir, id, &secrets)?;
        saved.server = Some(Server { address, host_line, found });
        write_state(&folder, &saved)?;
        self.view_held(id)
    }

    /// Looks at the saved server again.
    pub fn check_server(&self, id: &str) -> Result<AppView, String> {
        let (_, _, saved) = self.open(id)?;
        let server = saved.server.ok_or("Connect a server first.")?;
        self.connect(id, server.address, "")
    }

    /// Forgets the server and its key. Nothing on the server changes.
    pub fn disconnect(&self, id: &str) -> Result<AppView, String> {
        let _held = self.hold();
        let (folder, _, mut saved) = self.open(id)?;
        let mut secrets = self.vault.load(&self.dir, id)?;
        secrets.remove(SERVER_KEY);
        self.vault.save(&self.dir, id, &secrets)?;
        saved.forget_server(); // also ends following a run there
        write_state(&folder, &saved)?;
        self.view_held(id)
    }

    pub(crate) fn server_key(&self, id: &str) -> Result<String, String> {
        self.vault.load(&self.dir, id)?.remove(SERVER_KEY).ok_or_else(|| "Choose the private key file.".into())
    }

    /// Saves one form. A secret that is not in `answers` keeps its saved value; for a secret file the answer is
    /// the path of the file, read here so its text never passes through the page.
    pub fn save_step(&self, id: &str, step: &str, mut answers: BTreeMap<String, String>) -> Result<AppView, String> {
        let _held = self.hold();
        let (folder, app, mut saved) = self.open(id)?;
        let form = form(&app, step)?;
        let before = saved.values.clone();
        let new_secret = form.inputs.iter().any(|name| app.inputs[name].kind.is_secret() && answers.contains_key(name));
        let mut secrets = None;
        if form.inputs.iter().any(|name| app.inputs[name].kind.is_secret()) {
            secrets = Some(self.vault.load(&self.dir, id)?);
        }
        for name in &form.inputs {
            let input = &app.inputs[name];
            let required = form.required.contains(name);
            let answer = answers.remove(name).filter(|text| !text.trim().is_empty());
            if let (true, Some(secrets)) = (input.kind.is_secret(), secrets.as_mut()) {
                if let Some(answer) = answer {
                    let text = if input.kind == InputType::SecretFile { read_secret_file(&answer)? } else { answer };
                    secrets.insert(name.clone(), app_file::clean(input, &text)?);
                    saved.values.insert(name.clone(), String::new()); // marks "has a value"
                } else if !secrets.contains_key(name) {
                    saved.values.remove(name);
                    if required {
                        return Err(format!("{} is needed.", input.label));
                    }
                }
                continue;
            }
            match answer {
                Some(answer) => {
                    saved.values.insert(name.clone(), app_file::clean(input, &answer)?);
                }
                None if required => return Err(format!("{} is needed.", input.label)),
                // Kept as an empty answer, so a cleared field does not go back to its default.
                None => {
                    saved.values.insert(name.clone(), String::new());
                }
            }
        }
        if let Some(name) = answers.keys().next() {
            return Err(format!("This step does not ask for {name}."));
        }
        let seen = form.redo_when.iter().map(|name| (name.clone(), value_of(&app, &saved, name))).collect();
        saved.done.insert(form.id.clone(), seen);
        saved.checked.remove(step);
        saved.confirmed.remove(step);
        saved.settings_changed |= new_secret || saved.values != before;
        saved.settle_https(&app);
        if let Some(secrets) = &secrets {
            self.vault.save(&self.dir, id, secrets)?;
        }
        write_state(&folder, &saved)?;
        self.view_held(id)
    }

    /// Forgets the answers of one form, its secrets included.
    pub fn clear_step(&self, id: &str, step: &str) -> Result<AppView, String> {
        let _held = self.hold();
        let (folder, app, mut saved) = self.open(id)?;
        let form = form(&app, step)?;
        if form.inputs.iter().any(|name| app.inputs[name].kind.is_secret() && saved.values.contains_key(name)) {
            let mut secrets = self.vault.load(&self.dir, id)?;
            secrets.retain(|name, _| !form.inputs.contains(name));
            self.vault.save(&self.dir, id, &secrets)?;
        }
        saved.values.retain(|name, _| !form.inputs.contains(name));
        saved.done.remove(step);
        saved.checked.remove(step);
        saved.confirmed.remove(step);
        saved.settings_changed = true;
        saved.settle_https(&app);
        write_state(&folder, &saved)?;
        self.view_held(id)
    }

    pub fn remove(&self, id: &str) -> Result<(), String> {
        let _held = self.hold();
        let folder = self.folder(id)?;
        // Moved first: when deleting stops half way, the app is still gone from the list.
        let old = self.dir.join(format!(".old-{id}"));
        let _ = fs::remove_dir_all(&old);
        fs::rename(&folder, &old).map_err(|err| format!("Could not remove the app: {err}"))?;
        fs::remove_dir_all(&old).map_err(|err| format!("The app is removed, but its files could not be deleted: {err}"))
    }

    /// The page names a link by its place; the address comes from the checked file.
    pub fn link(&self, id: &str, step: &str, index: usize) -> Result<String, String> {
        let (_, app, _) = self.open(id)?;
        form(&app, step)?.links.get(index).map(|link| link.url.clone()).ok_or_else(|| "That link does not exist.".into())
    }
}

pub(crate) fn write_state(folder: &Path, saved: &Saved) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(saved).map_err(|err| err.to_string())?;
    write_file(&folder.join(STATE_FILE), &bytes)
}

fn form<'a>(app: &'a AppFile, id: &str) -> Result<&'a FormStep, String> {
    app.steps
        .iter()
        .find_map(|step| match step {
            Step::Form(form) if form.id == id => Some(form),
            _ => None,
        })
        .ok_or_else(|| "That step has no form.".into())
}

fn read_secret_file(path: &str) -> Result<String, String> {
    const MAX: u64 = 64 * 1024;
    let failed = |err: std::io::Error| format!("Could not read the file: {err}");
    if fs::metadata(path).map_err(failed)?.len() > MAX {
        return Err("That file is larger than 64 KB. Choose the key file.".into());
    }
    String::from_utf8(fs::read(path).map_err(failed)?).map_err(|_| "That file is not text. Choose the key file.".into())
}

impl Saved {
    /// What was done on a server says nothing about another one.
    fn forget_server(&mut self) {
        self.server = None;
        self.runs.clear();
        self.finished.clear();
        self.checked.clear();
        self.confirmed.clear();
        self.https.clear();
        self.settings_changed = false;
    }

    /// Another host name needs another certificate: the step that turns on HTTPS is open again.
    pub(crate) fn settle_https(&mut self, app: &AppFile) {
        for (key, address) in &app.addresses {
            let Some(step) = &address.secure_step else { continue };
            if self.https.get(key).is_some_and(|host| host_of(app, self, key).as_ref() != Some(host)) {
                self.finished.remove(step);
            }
        }
    }
}

/// The host name of an address, once its domain is known.
pub(crate) fn host_of(app: &AppFile, saved: &Saved, address: &str) -> Option<String> {
    fill(app, saved, app.addresses.get(address)?.host.as_deref()?)
}

/// What a placeholder means now. None: not known yet, or a secret.
pub(crate) fn value_of(app: &AppFile, saved: &Saved, name: &str) -> Option<String> {
    let server = saved.server.as_ref().map(|server| &server.address);
    if name == "server.ip" {
        return server.map(|address| address.ip.clone());
    }
    if let Some(address) = name.strip_prefix("url.").and_then(|key| app.addresses.get(key)) {
        let key = name.strip_prefix("url.").unwrap_or_default();
        if let Some(host) = saved.https.get(key).filter(|_| server.is_some() && address.secure_step.is_some()) {
            return Some(format!("https://{host}"));
        }
        return server.map(|server| format!("http://{}:{}", server.url_host(), address.port));
    }
    if let Some(name) = name.strip_prefix("version.") {
        return saved.versions.get(name).cloned();
    }
    let key = name.strip_prefix("input.")?;
    let input = app.inputs.get(key).filter(|input| !input.kind.is_secret())?;
    let value = saved.values.get(key).cloned().unwrap_or_else(|| input.default_text());
    (!value.is_empty()).then_some(value)
}

fn fill(app: &AppFile, saved: &Saved, text: &str) -> Option<String> {
    let mut out = text.to_string();
    for name in app_file::placeholders(text).ok()? {
        out = out.replace(&format!("{{{{{name}}}}}"), &value_of(app, saved, name)?);
    }
    Some(out)
}

impl Apps {
fn step_view(&self, id: &str, app: &AppFile, saved: &Saved, step: &Step) -> StepView {
    let after = step
        .after()
        .iter()
        .filter_map(|id| app.steps.iter().find(|other| other.id() == id))
        .map(|other| other.title().to_string())
        .collect();
    let mut view = StepView {
        id: step.id().to_string(),
        title: step.title().to_string(),
        kind: "run",
        optional: step.optional(),
        after,
        text: String::new(),
        links: Vec::new(),
        copy: Vec::new(),
        inputs: Vec::new(),
        state: StepState::Open,
        blocked: String::new(),
        script: None,
        run: None,
        checks: app_runs::checks_text(step),
        check_results: saved.checked.get(step.id()).cloned().unwrap_or_default(),
    };
    let form = match step {
        Step::Run(run) => {
            view.text = run.instructions.clone();
            view.blocked = app_runs::blocked(app, saved, run);
            view.script = self.script(id, app, saved, &run.id);
            view.run = saved.runs.get(&run.id).map(|run| RunView { run: run.clone(), log: self.log_end(id, &run.id, 20_000) });
            if saved.finished.contains(&run.id) {
                view.state = StepState::Done;
            }
            return view;
        }
        Step::Form(form) => form,
    };
    view.kind = "form";
    view.text = form.help.clone();
    view.links = form.links.iter().map(|link| link.label.clone()).collect();
    view.copy =
        form.copy.iter().map(|copy| CopyView { label: copy.label.clone(), value: fill(app, saved, &copy.value) }).collect();
    view.inputs = form
        .inputs
        .iter()
        .map(|name| {
            let input = &app.inputs[name];
            let value = saved.values.get(name).cloned();
            InputView {
                name: name.clone(),
                label: input.label.clone(),
                kind: input.kind,
                help: input.help.clone(),
                placeholder: input.placeholder.clone(),
                choices: input.choices.clone(),
                required: form.required.contains(name),
                has_value: value.is_some(),
                value: if input.kind.is_secret() { String::new() } else { value.unwrap_or_else(|| input.default_text()) },
            }
        })
        .collect();
    let checks_passed = form.checks.is_empty()
        || (!view.check_results.is_empty() && view.check_results.iter().all(|result| result.passed == Some(true)));
    view.state = match saved.done.get(&form.id) {
        None => StepState::Open,
        Some(seen) if seen.iter().any(|(name, then)| &value_of(app, saved, name) != then) => StepState::Redo,
        Some(_) if !checks_passed || view.copy.iter().any(|copy| copy.value.is_none()) => StepState::Waiting,
        Some(_) => StepState::Done,
    };
    view
}
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::app_file::tests::SAMPLE;
    use crate::vault::tests::MemoryStore;

    pub fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("buho-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    pub fn with_sample(name: &str) -> (PathBuf, Apps) {
        let dir = temp_dir(name);
        let vault = Vault::new(Box::new(MemoryStore::default()));
        let apps = Apps::new(&dir, vault, Box::new(|_| ()), Box::new(|_| ()));
        let digest = apps.preview(Path::new(SAMPLE)).unwrap().digest;
        apps.add(Path::new(SAMPLE), &digest).unwrap();
        (dir, apps)
    }

    /// As connect() leaves it.
    pub fn with_server(apps: &Apps, problems: Vec<String>) {
        let (folder, _, mut saved) = apps.open("tickets").unwrap();
        let address = Address::new("203.0.113.5", "", "").unwrap();
        let (system, processor) = ("Ubuntu".into(), "x86_64".into());
        let found = Found { system, processor, memory_mb: 2000, disk_gb: 50, free_gb: 40, problems };
        saved.server = Some(Server { address, host_line: String::new(), found });
        write_state(&folder, &saved).unwrap();
        let mut secrets = apps.vault.load(&apps.dir, "tickets").unwrap();
        secrets.insert(SERVER_KEY.into(), "the-ssh-key".into());
        apps.vault.save(&apps.dir, "tickets", &secrets).unwrap();
    }

    pub fn answers(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(name, value)| (name.to_string(), value.to_string())).collect()
    }

    fn state(view: &AppView, id: &str) -> StepState {
        view.steps.iter().find(|step| step.id == id).unwrap().state
    }

    pub const SIGN_IN: [(&str, &str); 3] =
        [("githubClientId", "Iv1.abc"), ("githubClientSecret", "top-secret-value"), ("adminLogins", "octocat")];

    #[test]
    fn an_app_is_added_once_and_removed() {
        let (dir, apps) = with_sample("add");
        let cards = apps.list();
        assert_eq!((cards.len(), cards[0].id.as_str(), cards[0].problem.as_str()), (1, "tickets", ""));
        assert!(apps.preview(Path::new(SAMPLE)).unwrap_err().contains("already has"));
        for id in ["", ".", "..", "../apps", "nope", ".new-tickets"] {
            assert!(apps.view(id).is_err() && apps.remove(id).is_err(), "{id}");
        }
        apps.remove("tickets").unwrap();
        assert!(apps.list().is_empty());
        assert_eq!(fs::read_dir(dir.join("apps")).unwrap().count(), 0);
        assert!(apps.add(Path::new(SAMPLE), "another folder").unwrap_err().contains("changed"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_form_is_saved_without_showing_or_writing_its_secret() {
        let (dir, apps) = with_sample("form");
        assert_eq!(state(&apps.view("tickets").unwrap(), "github-sign-in"), StepState::Open);
        assert_eq!(state(&apps.view("tickets").unwrap(), "install"), StepState::Open);
        let view = apps.save_step("tickets", "github-sign-in", answers(&SIGN_IN)).unwrap();
        // The callback address is not known without a server.
        assert_eq!(state(&view, "github-sign-in"), StepState::Waiting);
        assert!(!serde_json::to_string(&view).unwrap().contains("top-secret"));
        assert!(!fs::read_to_string(dir.join("apps/tickets/state.json")).unwrap().contains("top-secret"));

        // Saved again without the secret: it stays. Only this step's answers are accepted.
        let view = apps.save_step("tickets", "github-sign-in", answers(&[SIGN_IN[0], ("adminLogins", "hubot")])).unwrap();
        let step = view.steps.iter().find(|step| step.id == "github-sign-in").unwrap();
        assert!(step.inputs.iter().any(|input| input.name == "githubClientSecret" && input.has_value && input.value.is_empty()));
        assert!(step.inputs.iter().any(|input| input.name == "adminLogins" && input.value == "hubot"));
        let kept = apps.vault.load(&apps.dir, "tickets").unwrap();
        assert_eq!(kept["githubClientSecret"], "top-secret-value");
        assert!(apps.save_step("tickets", "domain", answers(&[("domain", "example.com"), ("adminLogins", "x")])).is_err());

        let view = apps.clear_step("tickets", "github-sign-in").unwrap();
        assert_eq!(state(&view, "github-sign-in"), StepState::Open);
        assert!(!dir.join("apps/tickets/secrets").exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn wrong_answers_change_nothing() {
        let (dir, apps) = with_sample("wrong");
        let refused = |step: &str, pairs: &[(&str, &str)]| apps.save_step("tickets", step, answers(pairs)).unwrap_err();
        assert!(refused("github-sign-in", &SIGN_IN[..1]).contains("Client secret is needed"));
        let short = refused("github-sign-in", &[SIGN_IN[0], ("githubClientSecret", "abc12"), SIGN_IN[2]]);
        assert!(short.contains("Client secret") && !short.contains("abc12"));
        assert!(refused("domain", &[("domain", "not a domain")]).contains("not a domain"));
        assert!(refused("install", &[]).contains("no form"));
        assert!(!dir.join("apps/tickets/state.json").exists() && !dir.join("apps/tickets/secrets").exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_key_file_is_read_and_kept_whole() {
        let (dir, apps) = with_sample("key");
        let key = dir.join("app.pem");
        fs::write(&key, "-----BEGIN KEY-----\nabc\n-----END KEY-----\n").unwrap();
        let mut given =
            answers(&[("githubAppId", "12x"), ("githubAppSlug", "tickets"), ("webhookSecret", "hook-secret")]);
        given.insert("githubAppKey".into(), key.display().to_string());
        assert!(apps.save_step("tickets", "github-app", given.clone()).unwrap_err().contains("App ID"));
        given.insert("githubAppId".into(), "12".into());
        apps.save_step("tickets", "github-app", given).unwrap();
        let kept = apps.vault.load(&apps.dir, "tickets").unwrap();
        assert_eq!(kept["githubAppKey"], "-----BEGIN KEY-----\nabc\n-----END KEY-----");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_server_fills_in_addresses_and_goes_away_with_its_key() {
        let (dir, apps) = with_sample("server");
        apps.save_step("tickets", "github-sign-in", answers(&SIGN_IN)).unwrap();
        let address = Address::new("203.0.113.5", "", "").unwrap();
        assert!(apps.connect("tickets", address, "").unwrap_err().contains("Choose the private key"));
        assert!(apps.check_server("tickets").is_err());

        with_server(&apps, vec![]);
        let view = apps.view("tickets").unwrap();
        assert!(!serde_json::to_string(&view).unwrap().contains("the-ssh-key"));
        let step = view.steps.iter().find(|step| step.id == "github-sign-in").unwrap();
        assert_eq!(step.copy[0].value.as_deref(), Some("http://203.0.113.5:8000/api/auth/github/callback"));
        // Saved before its callback address was known, so it has to be looked at again.
        assert_eq!(step.state, StepState::Redo);
        let view = apps.save_step("tickets", "github-sign-in", answers(&SIGN_IN)).unwrap();
        assert_eq!(state(&view, "github-sign-in"), StepState::Done);
        // Clearing a form leaves the server's key alone.
        apps.clear_step("tickets", "github-sign-in").unwrap();
        assert_eq!(apps.server_key("tickets").unwrap(), "the-ssh-key");
        assert!(apps.disconnect("tickets").unwrap().server.is_none());
        assert!(!dir.join("apps/tickets/secrets").exists());
        let _ = fs::remove_dir_all(dir);
    }

    /// See server_link's test of the same name.
    #[test]
    #[ignore = "needs an SSH server"]
    fn a_real_server() {
        let given = std::env::var("BUHO_TEST_SSH").unwrap();
        let parts: Vec<&str> = given.splitn(3, ' ').collect();
        let file = |name: &str| Path::new(parts[2]).join(name).display().to_string();
        let at = |user: &str| Address::new(parts[0], parts[1], user).unwrap();
        let (dir, apps) = with_sample("connect");
        assert!(apps.connect("tickets", at("root"), &file("other")).is_err());
        assert!(apps.view("tickets").unwrap().server.is_none() && !dir.join("apps/tickets/secrets").exists());
        let first = apps.connect("tickets", at("root"), &file("key")).unwrap().server.unwrap();
        // Another user with the saved key, on the machine Buho knows by now.
        let second = apps.connect("tickets", at("deploy"), "").unwrap().server.unwrap();
        assert_eq!((second.address.user.as_str(), &second.fingerprint), ("deploy", &first.fingerprint));
        // What does not work changes nothing.
        assert!(apps.connect("tickets", at("plain"), "").is_err());
        let view = apps.check_server("tickets").unwrap();
        assert_eq!(view.server.as_ref().unwrap().address.user, "deploy");
        assert!(!fs::read_to_string(dir.join("apps/tickets/state.json")).unwrap().contains("PRIVATE KEY"));
        if let Ok(out) = std::env::var("BUHO_TEST_VIEW") {
            fs::write(out, serde_json::to_string(&view).unwrap()).unwrap();
        }
        assert!(apps.disconnect("tickets").unwrap().server.is_none());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_changed_value_asks_for_the_step_again() {
        let (dir, apps) = with_sample("redo");
        let file = dir.join("apps/tickets/app/buho.json");
        let text = fs::read_to_string(&file).unwrap().replacen("\"url.web\"", "\"input.domain\"", 1);
        fs::write(&file, text).unwrap();
        apps.save_step("tickets", "domain", answers(&[("domain", "https://Example.com/")])).unwrap();
        apps.save_step("tickets", "github-sign-in", answers(&SIGN_IN)).unwrap();
        let view = apps.save_step("tickets", "domain", answers(&[("domain", "example.org")])).unwrap();
        assert_eq!(state(&view, "github-sign-in"), StepState::Redo);
        let _ = fs::remove_dir_all(dir);
    }
}
