//! Two ways the settings of an added app change besides its forms: variables the person adds to `.env`, and a newer
//! `buho.json` from the project.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::app_file::{self, AppFile, Bundle, EnvValue, Step};
use crate::app_runs::RunState;
use crate::apps::{AppView, Apps, Saved, write_file, write_state};
use crate::vault::Secrets;

const LONGEST: usize = 32 * 1024;

/// A variable the person added. The value of a secret one is only among the app's encrypted secrets.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Variable {
    pub secret: bool,
    #[serde(default)]
    pub value: String,
}

#[derive(Debug, Serialize)]
pub struct VariableView {
    pub name: String,
    #[serde(flatten)]
    pub variable: Variable,
    /// The project sets this one itself by now, and its value is used.
    pub replaced: bool,
}

#[derive(Debug, Serialize)]
pub struct Update {
    pub digest: String,
    /// What is different, one line each. Empty: nothing.
    pub changes: Vec<String>,
}

/// Where a secret variable is among the secrets. An input's name has no dot.
pub fn secret_key(name: &str) -> String {
    format!("env.{name}")
}

pub fn variables(app: &AppFile, saved: &Saved) -> Vec<VariableView> {
    saved
        .variables
        .iter()
        .map(|(name, variable)| VariableView {
            name: name.clone(),
            variable: variable.clone(),
            replaced: app.env.contains_key(name),
        })
        .collect()
}

fn check_name(app: &AppFile, name: &str) -> Result<(), String> {
    // Scripts run as root with these variables: such a name would change what the script itself does.
    const SHELL: [&str; 11] =
        ["PATH", "HOME", "IFS", "ENV", "BASH_ENV", "SHELLOPTS", "BASHOPTS", "PS4", "SHELL", "USER", "CDPATH"];
    let letters = name.len() <= 100
        && name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !letters {
        return Err("A name has letters, digits and _, and does not start with a digit, such as RESEND_API_KEY.".into());
    }
    if app.env.contains_key(name) {
        return Err(format!("The project already sets {name}. Change it in the form that asks for it."));
    }
    if SHELL.contains(&name) || ["BUHO_", "LD_", "BASH_FUNC_"].iter().any(|start| name.starts_with(start)) {
        return Err(format!("{name} is used by the server itself. Choose another name."));
    }
    Ok(())
}

fn check_value(name: &str, value: &str, secret: bool) -> Result<String, String> {
    let value = value.trim();
    if value.contains(|c: char| c.is_control()) {
        return Err(format!("The value of {name} must be one line."));
    }
    if value.len() > LONGEST || value.ends_with('\\') {
        return Err(format!("The value of {name} is too long, or ends with \\."));
    }
    if secret && value.chars().count() < app_file::SHORTEST_SECRET {
        return Err(format!("A secret needs at least {} characters, so Buho can hide it.", app_file::SHORTEST_SECRET));
    }
    Ok(value.to_string())
}

impl Apps {
    /// Adds a variable or changes it. No value keeps the saved one of a secret.
    pub fn set_variable(&self, id: &str, name: &str, value: &str, secret: bool) -> Result<AppView, String> {
        let _held = self.hold();
        let (folder, app, mut saved) = self.open(id)?;
        let name = name.trim();
        check_name(&app, name)?;
        let was_secret = saved.variables.get(name).is_some_and(|known| known.secret);
        if value.trim().is_empty() && secret && was_secret {
            return self.view_held(id);
        }
        let value = check_value(name, value, secret)?;
        if secret || was_secret {
            let mut secrets = self.vault.load(&self.dir, id)?;
            if secret {
                secrets.insert(secret_key(name), value.clone());
            } else {
                secrets.remove(&secret_key(name));
            }
            self.vault.save(&self.dir, id, &secrets)?;
        }
        let value = if secret { String::new() } else { value };
        saved.variables.insert(name.into(), Variable { secret, value });
        saved.settings_changed = true;
        write_state(&folder, &saved)?;
        self.view_held(id)
    }

    pub fn remove_variable(&self, id: &str, name: &str) -> Result<AppView, String> {
        let _held = self.hold();
        let (folder, _, mut saved) = self.open(id)?;
        let Some(variable) = saved.variables.remove(name) else {
            return Err("There is no such variable.".into());
        };
        if variable.secret {
            let mut secrets = self.vault.load(&self.dir, id)?;
            secrets.remove(&secret_key(name));
            self.vault.save(&self.dir, id, &secrets)?;
        }
        saved.settings_changed = true;
        write_state(&folder, &saved)?;
        self.view_held(id)
    }

    fn read_update(&self, id: &str, chosen: &Path) -> Result<(Bundle, Bundle), String> {
        let old = app_file::read_folder(&self.folder(id)?.join("app"))?;
        let new = app_file::read_folder(chosen)?;
        if new.app.id != id {
            return Err(format!("That folder is for the app {}, not {id}.", new.app.id));
        }
        Ok((old, new))
    }

    pub fn preview_update(&self, id: &str, chosen: &Path) -> Result<Update, String> {
        let (old, new) = self.read_update(id, chosen)?;
        Ok(Update { changes: changes(&old, &new), digest: new.digest })
    }

    /// Puts the newer files in place and keeps every answer that still has a question.
    pub fn update_files(&self, id: &str, chosen: &Path, digest: &str) -> Result<AppView, String> {
        let _held = self.hold();
        let (old, new) = self.read_update(id, chosen)?;
        if new.digest != digest {
            return Err("The folder changed since you looked at it. Choose it again.".into());
        }
        let (folder, _, mut saved) = self.open(id)?;
        if saved.runs.values().any(|run| run.state.is_active()) {
            return Err("A script is running. Wait for it, or stop it first.".into());
        }
        // Opened before anything changes: when this fails, everything stays as it was.
        let mut secrets = self.vault.load(&self.dir, id)?;
        let secrets_before = secrets.clone();
        carry_over(&old, &new, &mut saved);
        move_variables(&new.app, &mut saved, &mut secrets);
        let secret_input = |name: &str| new.app.inputs.get(name).is_some_and(|input| input.kind.is_secret());
        // Generated passwords stay, also unused ones: a database may still have been made with them.
        secrets.retain(|name, _| name.contains('.') || (secret_input(name) && saved.values.contains_key(name)));

        let (draft, app, before) = (folder.join(".app-new"), folder.join("app"), folder.join(".app-old"));
        let _ = fs::remove_dir_all(&draft);
        let _ = fs::remove_dir_all(&before);
        for (name, bytes) in &new.contents {
            write_file(&draft.join(name), bytes)?;
        }
        let failed = |err: std::io::Error| format!("Could not put the new files in place: {err}");
        fs::rename(&app, &before).map_err(failed)?;
        if let Err(err) = fs::rename(&draft, &app) {
            let _ = fs::rename(&before, &app);
            return Err(failed(err));
        }
        write_state(&folder, &saved)?;
        if secrets != secrets_before {
            self.vault.save(&self.dir, id, &secrets)?;
        }
        let _ = fs::remove_dir_all(&before);
        self.changed(id);
        self.view_held(id)
    }
}

fn same<T: std::fmt::Debug>(a: &T, b: &T) -> bool {
    format!("{a:?}") == format!("{b:?}")
}

fn step<'a>(app: &'a AppFile, id: &str) -> Option<&'a Step> {
    app.steps.iter().find(|step| step.id() == id)
}

/// Drops what the new file has no place for, and marks as open again what it changed.
fn carry_over(old: &Bundle, new: &Bundle, saved: &mut Saved) {
    let app = &new.app;
    saved.values.retain(|name, value| {
        let (Some(before), Some(now)) = (old.app.inputs.get(name), app.inputs.get(name)) else { return false };
        if before.kind.is_secret() || now.kind.is_secret() {
            return before.kind.is_secret() && now.kind.is_secret();
        }
        // An empty answer is an answer; another one has to fit the new rules.
        value.is_empty() || app_file::clean(now, value).is_ok_and(|clean| clean == *value)
    });
    let unchanged = |id: &String| step(app, id).is_some_and(|now| step(&old.app, id).is_some_and(|before| same(before, now)));
    let values = &saved.values;
    saved.done.retain(|id, seen| {
        let Some(Step::Form(form)) = step(app, id) else { return false };
        seen.retain(|name, _| form.redo_when.contains(name));
        form.required.iter().all(|name| {
            values.get(name).is_some_and(|value| !value.is_empty() || app.inputs[name].kind.is_secret())
        })
    });
    saved.finished.retain(unchanged);
    saved.checked.retain(|id, _| unchanged(id));
    saved.confirmed.retain(unchanged);
    saved.approved.retain(|id, _| matches!(step(app, id), Some(Step::Run(_))));
    saved.runs.retain(|id, _| matches!(step(app, id), Some(Step::Run(_))));
    for run in saved.runs.values_mut().filter(|run| run.state == RunState::WaitingForApproval) {
        run.state = RunState::Declined;
        run.message = "The project's file changed. Read the app again with get_app.".into();
    }
    saved.versions.retain(|name, _| {
        let image = |app: &AppFile| app.versions.get(name).map(|version| version.image.clone());
        image(app).is_some() && image(app) == image(&old.app)
    });
    saved.settings_changed |= old.contents[1..] != new.contents[1..] || !same(&old.app.env, &app.env);
    if let Some(server) = saved.server.as_mut().filter(|_| !same(&old.app.server, &app.server)) {
        server.found.problems = vec!["The project needs something else from the server now. Choose Check again.".into()];
    }
}

/// The project now asks for something the person had added as a variable: their value becomes the answer. Otherwise
/// the empty new question would take the value away from the app.
fn move_variables(app: &AppFile, saved: &mut Saved, secrets: &mut Secrets) {
    let names: Vec<String> = saved.variables.keys().filter(|name| app.env.contains_key(*name)).cloned().collect();
    for name in names {
        let EnvValue::Same(text) = &app.env[&name] else { continue };
        let Some(key) = text.strip_prefix("{{input.").and_then(|rest| rest.strip_suffix("}}")) else { continue };
        let (Some(input), Some(variable)) = (app.inputs.get(key), saved.variables.get(&name)) else { continue };
        let answered = saved.values.contains_key(key);
        // A secret does not become a visible answer.
        if answered || (variable.secret && !input.kind.is_secret()) {
            continue;
        }
        let value = if variable.secret { secrets.get(&secret_key(&name)).cloned() } else { Some(variable.value.clone()) };
        let Some(value) = value.and_then(|value| app_file::clean(input, &value).ok()) else { continue };
        if input.kind.is_secret() {
            secrets.insert(key.into(), value);
            saved.values.insert(key.into(), String::new());
        } else {
            saved.values.insert(key.into(), value);
        }
        secrets.remove(&secret_key(&name));
        saved.variables.remove(&name);
    }
}

/// Names that were added, removed or changed, as one line each.
fn compare<T: std::fmt::Debug>(what: &str, old: &BTreeMap<String, T>, new: &BTreeMap<String, T>, out: &mut Vec<String>) {
    let names: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
    for name in names {
        let how = match (old.get(name), new.get(name)) {
            (None, _) => "New",
            (_, None) => "Removed",
            (Some(before), Some(now)) if !same(before, now) => "Changed",
            _ => continue,
        };
        out.push(format!("{how} {what}: {name}"));
    }
}

fn changes(old: &Bundle, new: &Bundle) -> Vec<String> {
    let steps = |app: &AppFile| app.steps.iter().map(|step| (step.title().to_string(), step.clone())).collect();
    let inputs = |app: &AppFile| app.inputs.values().map(|input| (input.label.clone(), input.clone())).collect();
    let files = |bundle: &Bundle| bundle.contents[1..].iter().cloned().collect();
    let actions = |app: &AppFile| app.actions.iter().map(|action| (action.title.clone(), action.clone())).collect();
    let mut out = Vec::new();
    compare("step", &steps(&old.app), &steps(&new.app), &mut out);
    compare("question", &inputs(&old.app), &inputs(&new.app), &mut out);
    compare("variable", &old.app.env, &new.app.env, &mut out);
    compare("address", &old.app.addresses, &new.app.addresses, &mut out);
    compare("password Buho makes", &old.app.generated, &new.app.generated, &mut out);
    compare("image", &old.app.versions, &new.app.versions, &mut out);
    compare("action", &actions(&old.app), &actions(&new.app), &mut out);
    compare::<Vec<u8>>("file", &files(old), &files(new), &mut out);
    if !same(&old.app.server, &new.app.server) {
        out.push("Changed what the server needs".into());
    }
    if out.is_empty() && old.digest != new.digest {
        out.push("Changed only texts or the order of things".into());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_runs::Approval;
    use crate::apps::tests::{SIGN_IN, answers, with_sample, with_server};
    use serde_json::{Value, json};

    #[test]
    fn a_variable_is_added_changed_and_removed_without_showing_a_secret() {
        let (dir, apps) = with_sample("variables");
        apps.set_variable("tickets", "RESEND_API_KEY", " re_secret_value ", true).unwrap();
        let view = apps.set_variable("tickets", "LOG_LEVEL", "it's debug", false).unwrap();
        assert!(!serde_json::to_string(&view).unwrap().contains("re_secret"));
        assert!(!fs::read_to_string(dir.join("apps/tickets/state.json")).unwrap().contains("re_secret"));
        let env = || {
            let (_, app, saved) = apps.open("tickets").unwrap();
            let secrets = apps.vault.load(&apps.dir, "tickets").unwrap();
            crate::app_runs::env(&app, &saved, &secrets).into_iter().collect::<BTreeMap<_, _>>()
        };
        assert_eq!((env()["RESEND_API_KEY"].as_str(), env()["LOG_LEVEL"].as_str()), ("re_secret_value", "it's debug"));
        // Nothing typed keeps a secret; made plain, it needs a new value and leaves the secrets.
        apps.set_variable("tickets", "RESEND_API_KEY", "", true).unwrap();
        assert_eq!(env()["RESEND_API_KEY"], "re_secret_value");
        apps.set_variable("tickets", "RESEND_API_KEY", "", false).unwrap();
        assert_eq!(env()["RESEND_API_KEY"], "");
        assert!(!dir.join("apps/tickets/secrets").exists());

        for name in ["", "1A", "A-B", "A B", "SECRET_KEY", "PATH", "LD_PRELOAD", "BUHO_APP", "BASH_ENV"] {
            assert!(apps.set_variable("tickets", name, "value-value", false).is_err(), "{name}");
        }
        for (value, secret) in [("two\nlines", false), ("ends\\", false), ("short", true), ("", true)] {
            let message = apps.set_variable("tickets", "OTHER", value, secret).unwrap_err();
            assert!(value.is_empty() || !message.contains(value));
        }
        apps.remove_variable("tickets", "LOG_LEVEL").unwrap();
        assert!(!env().contains_key("LOG_LEVEL") && apps.remove_variable("tickets", "LOG_LEVEL").is_err());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_newer_file_keeps_the_answers_that_still_fit() {
        let (dir, apps) = with_sample("update");
        with_server(&apps, vec![]);
        apps.save_step("tickets", "github-sign-in", answers(&SIGN_IN)).unwrap();
        apps.save_step("tickets", "domain", answers(&[("domain", "example.com")])).unwrap();
        apps.set_variable("tickets", "RESEND_API_KEY", "re_secret_value", true).unwrap();
        let (folder, _, mut saved) = apps.open("tickets").unwrap();
        saved.finished = BTreeSet::from(["install".to_string()]);
        saved.approved.insert("install".into(), Approval { hash: "x".into(), version: 1 });
        saved.settings_changed = false;
        write_state(&folder, &saved).unwrap();
        let mut secrets = apps.vault.load(&apps.dir, "tickets").unwrap();
        secrets.insert("generated.dbPassword".into(), "db-pass-word".into());
        apps.vault.save(&apps.dir, "tickets", &secrets).unwrap();

        // The project now asks for the Resend key itself, no longer has a domain step, and has a new compose file.
        let project = dir.join("project");
        let sample = Path::new(crate::app_file::tests::SAMPLE);
        let mut file: Value = serde_json::from_slice(&fs::read(sample.join("buho.json")).unwrap()).unwrap();
        file["inputs"]["resendKey"] = json!({ "label": "Resend API key", "type": "secret" });
        file["env"]["RESEND_API_KEY"] = json!("{{input.resendKey}}");
        file["steps"][1]["inputs"].as_array_mut().unwrap().push(json!("resendKey"));
        file["steps"].as_array_mut().unwrap().truncate(3);
        file["inputs"].as_object_mut().unwrap().remove("domain");
        file["addresses"]["web"].as_object_mut().unwrap().retain(|name, _| name != "host" && name != "secureStep");
        write_file(&project.join("buho.json"), file.to_string().as_bytes()).unwrap();
        write_file(&project.join("docker-compose.yml"), b"services: {}\n").unwrap();

        let update = apps.preview_update("tickets", &project).unwrap();
        for line in ["New question: Resend API key", "New variable: RESEND_API_KEY", "Removed step: Your domain", "Changed file: docker-compose.yml"] {
            assert!(update.changes.contains(&line.to_string()), "{line}: {:?}", update.changes);
        }
        assert!(apps.update_files("tickets", &project, "other").unwrap_err().contains("changed since"));
        let view = apps.update_files("tickets", &project, &update.digest).unwrap();
        // The key the person had added answers the new question.
        assert!(view.settings_changed && view.variables.is_empty());

        let (_, _, saved) = apps.open("tickets").unwrap();
        assert_eq!(saved.values["githubClientId"], "Iv1.abc");
        assert!(!saved.values.contains_key("domain") && !saved.done.contains_key("domain"));
        assert!(saved.done.contains_key("github-sign-in") && saved.finished.contains("install") && saved.server.is_some());
        let secrets = apps.vault.load(&apps.dir, "tickets").unwrap();
        for (name, value) in [("generated.dbPassword", "db-pass-word"), ("githubClientSecret", "top-secret-value"), ("resendKey", "re_secret_value"), ("server.key", "the-ssh-key")] {
            assert_eq!(secrets[name], value);
        }
        assert!(apps.preview_update("tickets", &project).unwrap().changes.is_empty());

        // Another app's folder is not an update.
        file["id"] = json!("other");
        write_file(&project.join("buho.json"), file.to_string().as_bytes()).unwrap();
        assert!(apps.preview_update("tickets", &project).unwrap_err().contains("other"));
        let _ = fs::remove_dir_all(dir);
    }
}
