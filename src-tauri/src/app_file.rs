//! `buho/buho.json`: how a project tells Buho what its setup needs. The format is docs/deploy-apps/README.md and
//! docs/deploy-apps/buho-app.schema.json. Reading a folder checks everything, so the rest of Buho can rely on it.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const APP_FILE: &str = "buho.json";
const MAX_FILE: u64 = 1024 * 1024;
const MAX_FILES: usize = 64;
/// Ids that Buho's own apps use.
const RESERVED: [&str; 2] = ["fourss", "ticket-runner"];

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[allow(dead_code)] // server, env, versions, generated and actions are checked now and used by the next stages
pub struct AppFile {
    #[serde(rename = "$schema", default)]
    schema: Option<String>,
    buho: u32,
    pub id: String,
    pub name: String,
    pub summary: String,
    pub server: Server,
    #[serde(default)]
    pub files: Vec<String>,
    pub addresses: BTreeMap<String, Address>,
    #[serde(default)]
    pub inputs: BTreeMap<String, Input>,
    #[serde(default)]
    pub generated: BTreeMap<String, Generated>,
    #[serde(default)]
    pub env: BTreeMap<String, EnvValue>,
    #[serde(default)]
    pub versions: BTreeMap<String, Version>,
    pub steps: Vec<Step>,
    #[serde(default)]
    pub actions: Vec<Action>,
    /// Names every byte of the folder that counts (Bundle.digest).
    #[serde(skip)]
    pub digest: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[allow(dead_code)]
pub struct Server {
    pub memory_mb: u32,
    pub disk_gb: Option<u32>,
    pub ports: Vec<u16>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[allow(dead_code)]
pub struct Address {
    pub port: u16,
    pub host: Option<String>,
    pub health: String,
    pub secure_step: Option<String>,
    #[serde(default)]
    pub open: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InputType {
    Text,
    Email,
    Url,
    Number,
    Boolean,
    Choice,
    Domain,
    Secret,
    SecretFile,
}

impl InputType {
    pub fn is_secret(self) -> bool {
        matches!(self, Self::Secret | Self::SecretFile)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Newlines {
    Refused,
    Escaped,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Input {
    pub label: String,
    #[serde(rename = "type")]
    pub kind: InputType,
    #[serde(default)]
    pub help: String,
    #[serde(default)]
    pub placeholder: String,
    pub default: Option<serde_json::Value>,
    pub pattern: Option<String>,
    #[serde(default)]
    pub choices: Vec<String>,
    pub newlines: Option<Newlines>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[allow(dead_code)]
pub struct Generated {
    pub length: usize,
    pub keep: Keep,
    pub why: Option<String>,
    pub show: Option<String>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Keep {
    Forever,
    Replaceable,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum EnvValue {
    Same(String),
    Secured(SecuredValue),
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecuredValue {
    pub value: String,
    pub secure: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Version {
    pub image: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum Check {
    Http { address: String },
    Dns { address: String },
    Port { port: u16 },
    Confirm { question: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Link {
    pub label: String,
    pub url: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CopyValue {
    pub label: String,
    pub value: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Step {
    Form(FormStep),
    Run(RunStep),
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FormStep {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub optional: bool,
    #[serde(default)]
    pub after: Vec<String>,
    #[serde(default)]
    pub help: String,
    #[serde(default)]
    pub links: Vec<Link>,
    #[serde(default)]
    pub copy: Vec<CopyValue>,
    #[serde(default)]
    pub inputs: Vec<String>,
    #[serde(default)]
    pub required: Vec<String>,
    #[serde(default)]
    pub redo_when: Vec<String>,
    pub apply: Option<String>,
    #[serde(default)]
    pub checks: Vec<Check>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunStep {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub optional: bool,
    #[serde(default)]
    pub after: Vec<String>,
    pub instructions: String,
    pub checks: Vec<Check>,
    pub script: Option<String>,
    pub timeout_minutes: Option<u32>,
    pub apply: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[allow(dead_code)]
pub struct Action {
    pub id: String,
    pub title: String,
    pub instructions: String,
    #[serde(default)]
    pub checks: Vec<Check>,
    pub script: Option<String>,
    pub timeout_minutes: Option<u32>,
    #[serde(default)]
    pub destructive: bool,
    #[serde(default)]
    pub backup_first: bool,
    pub undo: Option<String>,
    pub produces: Option<Archive>,
    pub takes: Option<String>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub enum Archive {
    #[serde(rename = "tar.gz")]
    TarGz,
    #[serde(rename = "zip")]
    Zip,
    #[serde(rename = "sql.gz")]
    SqlGz,
}

impl Step {
    pub fn id(&self) -> &str {
        match self {
            Self::Form(step) => &step.id,
            Self::Run(step) => &step.id,
        }
    }

    pub fn title(&self) -> &str {
        match self {
            Self::Form(step) => &step.title,
            Self::Run(step) => &step.title,
        }
    }

    pub fn optional(&self) -> bool {
        match self {
            Self::Form(step) => step.optional,
            Self::Run(step) => step.optional,
        }
    }

    pub fn after(&self) -> &[String] {
        match self {
            Self::Form(step) => &step.after,
            Self::Run(step) => &step.after,
        }
    }

    fn checks(&self) -> &[Check] {
        match self {
            Self::Form(step) => &step.checks,
            Self::Run(step) => &step.checks,
        }
    }

    fn apply(&self) -> Option<&String> {
        match self {
            Self::Form(step) => step.apply.as_ref(),
            Self::Run(step) => step.apply.as_ref(),
        }
    }
}

impl AppFile {
    /// Whether a placeholder's value must never be shown.
    pub fn is_secret(&self, name: &str) -> bool {
        match name.split_once('.') {
            Some(("generated", _)) => true,
            Some(("input", key)) => self.inputs.get(key).is_some_and(|input| input.kind.is_secret()),
            _ => false,
        }
    }
}

impl Input {
    pub fn default_text(&self) -> String {
        match &self.default {
            Some(serde_json::Value::String(text)) => text.clone(),
            Some(value) => value.to_string(),
            None => String::new(),
        }
    }
}

/// Shorter ones cannot be hidden from a script's output without hiding ordinary words too.
pub const SHORTEST_SECRET: usize = 8;

/// An answer in the form it is saved in, or why it is refused. The message never repeats a secret.
pub fn clean(input: &Input, answer: &str) -> Result<String, String> {
    let label = &input.label;
    let text = answer.trim().replace("\r\n", "\n");
    if text.len() > 64 * 1024 || text.contains('\0') {
        return Err(format!("{label} is too long, or is not text."));
    }
    if text.contains(['\n', '\r']) && input.newlines != Some(Newlines::Escaped) {
        return Err(format!("{label} must be one line."));
    }
    let text = match input.kind {
        InputType::Secret | InputType::SecretFile if text.chars().count() < SHORTEST_SECRET => {
            return Err(format!("{label} needs at least {SHORTEST_SECRET} characters."));
        }
        InputType::Domain => crate::deploy::normalize_domain(&text)?,
        InputType::Email if !crate::deploy::acceptable_email(&text) => {
            return Err(format!("{label} must be an email address."));
        }
        InputType::Url if !url::Url::parse(&text).is_ok_and(|url| matches!(url.scheme(), "http" | "https")) => {
            return Err(format!("{label} must be an address that starts with http:// or https://."));
        }
        InputType::Number if !text.parse::<f64>().is_ok_and(f64::is_finite) => {
            return Err(format!("{label} must be a number."));
        }
        InputType::Boolean if !matches!(text.as_str(), "true" | "false") => {
            return Err(format!("{label} must be on or off."));
        }
        InputType::Choice if !input.choices.contains(&text) => {
            return Err(format!("{label} must be one of the choices."));
        }
        _ => text,
    };
    if let Some(pattern) = &input.pattern {
        if !regex::Regex::new(pattern).is_ok_and(|pattern| pattern.is_match(&text)) {
            return Err(format!("{label} does not look right. Check it and try again."));
        }
    }
    Ok(text)
}

/// A checked `buho/` folder, with the bytes that were checked: what is saved is exactly what was looked at.
pub struct Bundle {
    pub app: AppFile,
    pub contents: Vec<(String, Vec<u8>)>,
    /// Names every byte of the folder that counts. The page sends it back when the person says yes.
    pub digest: String,
}

pub fn is_id(value: &str) -> bool {
    let mut chars = value.chars();
    value.len() <= 40
        && chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn is_name(value: &str) -> bool {
    let mut chars = value.chars();
    value.len() <= 40
        && chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_alphanumeric())
}

fn is_relative_path(value: &str) -> bool {
    !value.is_empty()
        && value.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'))
        && value.split('/').all(|part| !part.is_empty() && !matches!(part, "." | ".."))
}

/// Reads and checks a chosen folder: `buho/` itself, or the project folder that has it.
pub fn read_folder(chosen: &Path) -> Result<Bundle, String> {
    let inside = chosen.join("buho");
    let folder = if chosen.join(APP_FILE).is_file() {
        chosen.to_path_buf()
    } else if inside.join(APP_FILE).is_file() {
        inside
    } else {
        return Err("That folder has no buho.json. Choose the project's buho folder.".into());
    };
    let main = read_file(&folder, APP_FILE)?;
    let mut app = parse(&main)?;
    let mut contents = vec![(APP_FILE.to_string(), main)];
    for name in &app.files {
        contents.push((name.clone(), read_file(&folder, name)?));
    }
    let mut hasher = Sha256::new();
    for (name, bytes) in &contents {
        for part in [name.as_bytes(), bytes] {
            hasher.update((part.len() as u64).to_be_bytes());
            hasher.update(part);
        }
    }
    let digest: String = hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
    app.digest.clone_from(&digest);
    Ok(Bundle { app, contents, digest })
}

fn read_file(folder: &Path, name: &str) -> Result<Vec<u8>, String> {
    // A link could bring in a file from anywhere on this computer, and Buho would copy it to the server.
    let mut path = folder.to_path_buf();
    for part in name.split('/') {
        path.push(part);
        if fs::symlink_metadata(&path).is_ok_and(|meta| meta.file_type().is_symlink()) {
            return Err(format!("{name} is a link. Put the file itself in the buho folder."));
        }
    }
    let meta = fs::metadata(&path).map_err(|_| format!("The file {name} is missing from the buho folder."))?;
    if !meta.is_file() {
        return Err(format!("{name} is not a file."));
    }
    if meta.len() > MAX_FILE {
        return Err(format!("{name} is larger than 1 MB."));
    }
    fs::read(&path).map_err(|err| format!("Could not read {name}: {err}"))
}

pub fn parse(bytes: &[u8]) -> Result<AppFile, String> {
    let version = serde_json::from_slice::<serde_json::Value>(bytes)
        .map_err(|err| format!("buho.json is not valid JSON: {err}"))?
        .get("buho")
        .and_then(serde_json::Value::as_u64);
    match version {
        Some(1) => {}
        Some(other) => return Err(format!("buho.json uses format {other}, which this Buho does not know. Update Buho.")),
        None => return Err("buho.json needs \"buho\": 1.".into()),
    }
    let app: AppFile = serde_json::from_slice(bytes).map_err(|err| format!("buho.json: {err}"))?;
    let problems = problems(&app);
    if problems.is_empty() {
        Ok(app)
    } else {
        Err(format!("buho.json needs fixing:\n{}", problems.join("\n")))
    }
}

/// `{{a.b}}` parts of a text, or an error for one that does not end.
pub fn placeholders(text: &str) -> Result<Vec<&str>, String> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let end = after.find("}}").ok_or_else(|| format!("\"{text}\" has a {{{{ without a }}}}."))?;
        found.push(&after[..end]);
        rest = &after[end + 2..];
    }
    Ok(found)
}

/// Every rule serde cannot say. All problems at once: the reader is fixing the file.
fn problems(app: &AppFile) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut need = |ok: bool, message: String| {
        if !ok {
            out.push(format!("- {message}"));
        }
    };
    need(is_id(&app.id), format!("id \"{}\" may use a-z, 0-9 and -, up to 40 characters.", app.id));
    need(!RESERVED.contains(&app.id.as_str()), format!("the id {} belongs to an app Buho already has.", app.id));
    need((1..=60).contains(&app.name.trim().chars().count()), "name needs 1 to 60 characters.".into());
    need(app.summary.chars().count() <= 160, "summary may have 160 characters.".into());
    need(app.server.memory_mb >= 512, "server.memoryMb must be 512 or more.".into());
    need(app.server.disk_gb.is_none_or(|gb| gb >= 10), "server.diskGb must be 10 or more.".into());
    need(!app.server.ports.contains(&0), "server.ports: 0 is not a port.".into());
    need(!app.steps.is_empty(), "steps is empty.".into());

    need(app.files.len() <= MAX_FILES, format!("files may list {MAX_FILES} files."));
    let mut seen = BTreeSet::new();
    for name in &app.files {
        need(is_relative_path(name), format!("files: \"{name}\" must be a path inside the buho folder."));
        // .env is the file Buho writes there itself.
        need(name != APP_FILE && name != ".env", format!("files: {name} is written by Buho."));
        need(seen.insert(name.to_lowercase()), format!("files: {name} is listed twice."));
    }

    let names = [
        ("addresses", app.addresses.keys().collect::<Vec<_>>()),
        ("inputs", app.inputs.keys().collect()),
        ("generated", app.generated.keys().collect()),
        ("versions", app.versions.keys().collect()),
    ];
    for (field, keys) in names {
        for key in keys {
            need(is_name(key), format!("{field}: \"{key}\" must start with a-z and use letters and digits."));
        }
    }
    for (key, input) in &app.inputs {
        need(!input.label.trim().is_empty(), format!("inputs.{key} needs a label."));
        need((input.kind == InputType::Choice) != input.choices.is_empty(), format!("inputs.{key}: choices go with the type choice."));
        need(
            input.newlines.is_none() || input.kind == InputType::SecretFile,
            format!("inputs.{key}: newlines is for the type secretFile."),
        );
        need(input.default.is_none() || !input.kind.is_secret(), format!("inputs.{key}: a secret has no default."));
        if input.default.is_some() && !input.kind.is_secret() {
            if let Err(message) = clean(input, &input.default_text()) {
                need(false, format!("inputs.{key}: the default is refused. {message}"));
            }
        }
        if let Some(pattern) = &input.pattern {
            need(regex::Regex::new(pattern).is_ok(), format!("inputs.{key}: the pattern is not a regular expression Buho knows."));
        }
    }
    for (key, made) in &app.generated {
        need((16..=128).contains(&made.length), format!("generated.{key}: length must be 16 to 128."));
    }
    for (key, version) in &app.versions {
        let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '/' | '-' | '_' | '.');
        need(!version.image.is_empty() && version.image.chars().all(plain), format!("versions.{key}: image must be a name without a tag."));
    }

    let known = |name: &str| match name.split_once('.') {
        Some(("input", key)) => app.inputs.contains_key(key),
        Some(("generated", key)) => app.generated.contains_key(key),
        Some(("url", key)) => app.addresses.contains_key(key),
        Some(("version", key)) => app.versions.contains_key(key),
        _ => name == "server.ip",
    };
    let secret = |name: &str| app.is_secret(name);
    let mut text = |place: String, value: &str, secrets_allowed: bool| match placeholders(value) {
        Err(message) => need(false, format!("{place}: {message}")),
        Ok(found) => {
            for name in found {
                need(known(name), format!("{place}: {{{{{name}}}}} does not exist."));
                need(secrets_allowed || !secret(name), format!("{place}: {{{{{name}}}}} is a secret and would be shown."));
            }
        }
    };
    for (key, value) in &app.env {
        match value {
            EnvValue::Same(value) => text(format!("env.{key}"), value, true),
            EnvValue::Secured(both) => {
                text(format!("env.{key}"), &both.value, true);
                text(format!("env.{key}"), &both.secure, true);
            }
        }
    }
    for (key, address) in &app.addresses {
        text(format!("addresses.{key}.host"), address.host.as_deref().unwrap_or(""), false);
    }
    for step in &app.steps {
        if let Step::Form(form) = step {
            for copy in &form.copy {
                text(format!("{}: copy {}", form.id, copy.label), &copy.value, false);
            }
        }
    }

    for key in app.env.keys() {
        let ok = key.starts_with(|c: char| c.is_ascii_uppercase())
            && key.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
        need(ok && !key.starts_with("BUHO_"), format!("env: {key} must be A-Z, 0-9 and _, and not start with BUHO_."));
    }
    let action_ids: BTreeSet<&str> = app.actions.iter().map(|action| action.id.as_str()).collect();
    let run_ids: BTreeSet<&str> =
        app.steps.iter().filter(|step| matches!(step, Step::Run(_))).map(Step::id).collect();
    for (key, address) in &app.addresses {
        need(address.port != 0, format!("addresses.{key}: 0 is not a port."));
        need(address.health.starts_with('/'), format!("addresses.{key}: health must start with /."));
        if let Some(step) = &address.secure_step {
            need(run_ids.contains(step.as_str()), format!("addresses.{key}: secureStep {step} is not a run step."));
            need(address.host.is_some(), format!("addresses.{key}: secureStep needs a host."));
            // The `secure` values of env are used all at once, so HTTPS is turned on for all addresses at once.
            let first = app.addresses.values().find_map(|other| other.secure_step.as_ref());
            need(first == Some(step), format!("addresses.{key}: every address must name the same secureStep."));
            if let Some(Step::Run(run)) = app.steps.iter().find(|other| other.id() == step) {
                let asked = run.checks.iter().any(|check| matches!(check, Check::Http { address } if address == key));
                need(asked, format!("{step}: needs an http check of the address {key}, so Buho can tell that HTTPS works."));
                let confirm = run.checks.iter().any(|check| matches!(check, Check::Confirm { .. }));
                need(!confirm, format!("{step}: a step that turns on HTTPS cannot have a confirm check."));
            }
        }
    }

    let mut ids = BTreeSet::from(["server"]); // Buho's own step
    let mut input_owner: BTreeMap<&str, &str> = BTreeMap::new();
    let check_all = |place: &str, checks: &[Check], need: &mut dyn FnMut(bool, String)| {
        for check in checks {
            match check {
                Check::Http { address } | Check::Dns { address } => {
                    need(app.addresses.contains_key(address), format!("{place}: a check names the address {address}, which does not exist."));
                    if matches!(check, Check::Dns { .. }) {
                        need(
                            app.addresses.get(address).is_none_or(|found| found.host.is_some()),
                            format!("{place}: the dns check needs a host on the address {address}."),
                        );
                    }
                }
                Check::Port { port } => need(*port != 0, format!("{place}: 0 is not a port.")),
                Check::Confirm { question } => need(!question.trim().is_empty(), format!("{place}: a confirm check needs a question.")),
            }
        }
    };
    for step in &app.steps {
        let id = step.id();
        need(is_id(id), format!("step id \"{id}\" may use a-z, 0-9 and -."));
        need((1..=60).contains(&step.title().trim().chars().count()), format!("{id}: title needs 1 to 60 characters."));
        for other in step.after() {
            need(ids.contains(other.as_str()), format!("{id}: after names {other}, which is not an earlier step."));
        }
        need(ids.insert(id), format!("the step id {id} is used twice."));
        if let Some(action) = step.apply() {
            need(action_ids.contains(action.as_str()), format!("{id}: apply names {action}, which is not an action."));
        }
        check_all(id, step.checks(), &mut need);
        match step {
            Step::Run(run) => {
                need(!run.instructions.trim().is_empty(), format!("{id}: instructions are empty."));
                need(!run.checks.is_empty(), format!("{id}: a run step needs a check, so Buho can tell that it worked."));
            }
            Step::Form(form) => {
                for link in &form.links {
                    let ok = url::Url::parse(&link.url).is_ok_and(|url| {
                        url.scheme() == "https" && url.host_str().is_some() && url.username().is_empty() && url.password().is_none()
                    });
                    need(ok, format!("{id}: the link {} must be an https:// address.", link.label));
                }
                for name in &form.inputs {
                    need(app.inputs.contains_key(name), format!("{id}: the input {name} does not exist."));
                    if let Some(owner) = input_owner.insert(name, id) {
                        need(false, format!("the input {name} is asked twice, in {owner} and {id}."));
                    }
                }
                for name in &form.required {
                    need(form.inputs.contains(name), format!("{id}: required names {name}, which this step does not ask."));
                }
                for name in &form.redo_when {
                    need(known(name) && !secret(name), format!("{id}: redoWhen names {name}, which does not exist or is a secret."));
                }
            }
        }
    }
    for key in app.inputs.keys() {
        need(input_owner.contains_key(key.as_str()), format!("no step asks for the input {key}."));
    }
    for action in &app.actions {
        let id = action.id.as_str();
        need(is_id(id), format!("action id \"{id}\" may use a-z, 0-9 and -."));
        need((1..=60).contains(&action.title.trim().chars().count()), format!("{id}: title needs 1 to 60 characters."));
        need(ids.insert(id), format!("the id {id} is used twice."));
        need(!action.instructions.trim().is_empty(), format!("{id}: instructions are empty."));
        for (field, target) in [("undo", &action.undo), ("takes", &action.takes)] {
            if let Some(target) = target {
                need(target != id && action_ids.contains(target.as_str()), format!("{id}: {field} names {target}, which is not another action."));
            }
        }
        if let Some(source) = action.takes.as_ref().and_then(|name| app.actions.iter().find(|other| &other.id == name)) {
            need(source.produces.is_some(), format!("{id}: takes names {}, which produces nothing.", source.id));
        }
        need(
            !action.backup_first || app.actions.iter().any(|other| other.produces.is_some()),
            format!("{id}: backupFirst needs an action that produces a backup."),
        );
        check_all(id, &action.checks, &mut need);
    }
    let scripts = app
        .steps
        .iter()
        .filter_map(|step| match step {
            Step::Run(run) => Some((&run.id, &run.script, run.timeout_minutes)),
            Step::Form(_) => None,
        })
        .chain(app.actions.iter().map(|action| (&action.id, &action.script, action.timeout_minutes)));
    for (id, script, minutes) in scripts {
        if let Some(script) = script {
            need(app.files.contains(script), format!("{id}: the script {script} is not in files."));
        }
        need(minutes.is_none_or(|minutes| (1..=120).contains(&minutes)), format!("{id}: timeoutMinutes must be 1 to 120."));
    }
    out
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use serde_json::{Value, json};

    pub const SAMPLE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../docs/deploy-apps/examples/ticket-runner/buho");

    fn sample() -> Value {
        serde_json::from_slice(&fs::read(Path::new(SAMPLE).join(APP_FILE)).unwrap()).unwrap()
    }

    fn error(value: &Value) -> String {
        parse(value.to_string().as_bytes()).err().unwrap_or_default()
    }

    /// Checks a project's folder from the command line, as "Add app" does:
    /// BUHO_FOLDER=/path/to/project/buho cargo test --lib check_a_folder -- --ignored
    #[test]
    #[ignore = "needs BUHO_FOLDER"]
    fn check_a_folder() {
        if let Err(message) = read_folder(Path::new(&std::env::var("BUHO_FOLDER").unwrap())) {
            panic!("{message}");
        }
    }

    #[test]
    fn the_sample_in_the_docs_is_accepted() {
        let bundle = read_folder(Path::new(SAMPLE)).unwrap();
        assert_eq!(bundle.app.id, "tickets");
        assert_eq!(bundle.contents.len(), 2);
        // The project folder that holds buho/ works too, and means the same.
        let parent = Path::new(SAMPLE).parent().unwrap();
        assert_eq!(read_folder(parent).unwrap().digest, bundle.digest);
        assert!(read_folder(&std::env::temp_dir()).err().unwrap().contains("no buho.json"));
    }

    #[test]
    fn mistakes_are_named() {
        let cases: Vec<(&str, Value, &str)> = vec![
            ("/buho", json!(2), "Update Buho"),
            ("/id", json!("../x"), "may use a-z"),
            ("/id", json!("ticket-runner"), "already has"),
            ("/files", json!(["../secret"]), "inside the buho folder"),
            ("/files", json!([".env"]), "written by Buho"),
            ("/env/PUBLIC_URL", json!("{{url.nope}}"), "{{url.nope}} does not exist"),
            ("/env/PUBLIC_URL", json!("{{url.web"), "without a }}"),
            ("/steps/1/copy/0/value", json!("{{generated.dbPassword}}"), "would be shown"),
            ("/steps/1/copy/0/value", json!("{{input.githubClientSecret}}"), "would be shown"),
            ("/addresses/web/host", json!("{{input.webhookSecret}}.example.com"), "would be shown"),
            ("/steps/1/after", json!(["https"]), "not an earlier step"),
            ("/steps/1/apply", json!("nope"), "not an action"),
            ("/steps/1/links/0/url", json!("file:///etc/passwd"), "https://"),
            ("/steps/1/links/0/url", json!("http://example.com"), "https://"),
            ("/steps/1/required", json!(["domain"]), "does not ask"),
            ("/steps/2/inputs", json!(["githubClientId"]), "asked twice"),
            ("/steps/0/checks", json!([]), "needs a check"),
            ("/steps/0/checks", json!([{"type": "http", "address": "api"}]), "does not exist"),
            ("/steps/0/id", json!("server"), "used twice"),
            ("/inputs/githubAppId/pattern", json!("("), "regular expression"),
            ("/actions/2/takes", json!("update"), "produces nothing"),
        ];
        for (place, value, expected) in cases {
            let mut app = sample();
            *app.pointer_mut(place).unwrap() = value.clone();
            let found = error(&app);
            assert!(found.contains(expected), "{place} = {value}: {found}");
        }
        for place in ["", "/server", "/addresses/web", "/inputs/domain", "/steps/0", "/steps/1", "/steps/0/checks/0", "/actions/0"] {
            let mut app = sample();
            app.pointer_mut(place).unwrap()["surprise"] = json!(true);
            assert!(error(&app).contains("surprise"), "an unknown field in {place:?} was accepted");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_folder_is_refused() {
        let dir = crate::apps::tests::temp_dir("link");
        for name in [APP_FILE, "docker-compose.yml"] {
            fs::copy(Path::new(SAMPLE).join(name), dir.join(name)).unwrap();
        }
        assert!(read_folder(&dir).is_ok());
        fs::remove_file(dir.join("docker-compose.yml")).unwrap();
        assert!(read_folder(&dir).err().unwrap().contains("missing"));
        std::os::unix::fs::symlink("/etc/hosts", dir.join("docker-compose.yml")).unwrap();
        assert!(read_folder(&dir).err().unwrap().contains("is a link"));
        let _ = fs::remove_dir_all(dir);
    }
}
