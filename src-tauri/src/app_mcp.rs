//! The MCP server for deploying added apps: what an agent may ask Buho for. No tool returns a secret, approves a
//! script, changes an answer or opens a shell.
//!
//! It is separate from control.rs, which drives the open page: other port, other token. The token stays the same
//! between starts, so an agent keeps its connection.

use std::fs;
use std::io::Read;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

use crate::app_file::Step;
use crate::app_runs::{self, Run, RunState, SCRIPT_RULES};
use crate::apps::{Apps, StepState, host_of, value_of, write_file};
use crate::journal;

const PORT: u16 = 47_323;
const MAX_BODY: u64 = 1024 * 1024;
const LOG_PART: usize = 30_000;
/// Newest first. One that an agent asks for and Buho does not know is answered with the newest.
const PROTOCOLS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

pub struct AgentServer {
    token_file: PathBuf,
    token: Arc<RwLock<String>>,
    /// Where it listens, or why it does not.
    listening: Result<SocketAddr, String>,
}

#[derive(Serialize)]
pub struct Connection {
    url: String,
    token: String,
    /// Empty when agents can connect.
    problem: String,
}

impl AgentServer {
    pub fn start(data_dir: &Path, apps: Arc<Apps>) -> Self {
        Self::start_on(data_dir, apps, PORT)
    }

    fn start_on(data_dir: &Path, apps: Arc<Apps>, port: u16) -> Self {
        let token_file = data_dir.join("agent-token");
        let saved = fs::read_to_string(&token_file).ok().filter(|token| token.len() == 48);
        let token = Arc::new(RwLock::new(saved.clone().unwrap_or_default()));
        let mut server = Self { token_file, token, listening: Err(String::new()) };
        if saved.is_none() {
            if let Err(problem) = server.replace_token() {
                server.listening = Err(problem);
                return server;
            }
        }
        // No other port when this one is taken: agents know this address.
        server.listening = Server::http(("127.0.0.1", port))
            .map_err(|_| format!("Port {port} is taken on this computer, perhaps by another Buho. Close it and open Buho again."))
            .and_then(|http| {
                let at = http.server_addr().to_ip().ok_or("Buho has no local address.")?;
                let token = Arc::clone(&server.token);
                thread::spawn(move || {
                    for request in http.incoming_requests() {
                        let (apps, token) = (Arc::clone(&apps), Arc::clone(&token));
                        thread::spawn(move || answer(request, &apps, &token, at));
                    }
                });
                Ok(at)
            });
        if let Err(problem) = &server.listening {
            journal::write("agent server", problem);
        }
        server
    }

    pub fn connection(&self) -> Connection {
        let at = self.listening.clone().unwrap_or_else(|_| ([127, 0, 0, 1], PORT).into());
        Connection {
            url: format!("http://{at}/mcp"),
            token: self.token.read().unwrap_or_else(|poisoned| poisoned.into_inner()).clone(),
            problem: self.listening.clone().err().unwrap_or_default(),
        }
    }

    /// Every connected agent has to be given the new one.
    pub fn replace_token(&self) -> Result<Connection, String> {
        let token = app_runs::new_id()? + &app_runs::new_id()?;
        write_file(&self.token_file, token.as_bytes())?;
        *self.token.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = token;
        Ok(self.connection())
    }
}

fn header<'a>(request: &'a Request, name: &'static str) -> Option<&'a str> {
    request.headers().iter().find(|header| header.field.equiv(name)).map(|header| header.value.as_str())
}

fn answer(mut request: Request, apps: &Apps, token: &RwLock<String>, at: SocketAddr) {
    let (status, body) = reply(&mut request, apps, token, at);
    let mut response = Response::from_data(body.map(|body| body.to_string()).unwrap_or_default())
        .with_status_code(StatusCode(status));
    if let Ok(header) = Header::from_bytes("content-type", "application/json") {
        response.add_header(header);
    }
    let _ = request.respond(response);
}

fn reply(request: &mut Request, apps: &Apps, token: &RwLock<String>, at: SocketAddr) -> (u16, Option<Value>) {
    // A web page has an Origin, and one that tricks its way to this address has its own Host.
    let host = header(request, "Host").unwrap_or("");
    let local = host == at.to_string() || host == format!("localhost:{}", at.port());
    if header(request, "Origin").is_some() || !local {
        return (403, None);
    }
    let given = header(request, "Authorization").and_then(|value| value.strip_prefix("Bearer ")).unwrap_or("");
    let right = {
        let token = token.read().unwrap_or_else(|poisoned| poisoned.into_inner());
        // Hashes, so the time this takes says nothing about how much of a guess was right.
        !token.is_empty() && Sha256::digest(given.trim()) == Sha256::digest(token.as_str())
    };
    if !right {
        return (401, None);
    }
    if request.url() != "/mcp" {
        return (404, None);
    }
    if request.method() != &Method::Post {
        return (405, None);
    }
    let mut bytes = Vec::new();
    if request.as_reader().take(MAX_BODY + 1).read_to_end(&mut bytes).is_err() || bytes.len() as u64 > MAX_BODY {
        return (413, None);
    }
    let Ok(message) = serde_json::from_slice::<Value>(&bytes) else {
        return (400, Some(failure(&Value::Null, -32700, "Parse error")));
    };
    let Some(method) = message.get("method").and_then(Value::as_str) else {
        return (400, Some(failure(&Value::Null, -32600, "Invalid request")));
    };
    let Some(id) = message.get("id").filter(|id| !id.is_null()) else {
        return (202, None); // a notification
    };
    let params = message.get("params").cloned().unwrap_or_else(|| json!({}));
    let result = match method {
        "initialize" => {
            let asked = params.get("protocolVersion").and_then(Value::as_str).unwrap_or("");
            let version = PROTOCOLS.iter().find(|known| **known == asked).unwrap_or(&PROTOCOLS[0]);
            json!({
                "protocolVersion": version,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "buho", "version": env!("CARGO_PKG_VERSION") },
                "instructions": format!("Buho sets up apps on servers. Read an app with get_app first.\n{SCRIPT_RULES}"),
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({ "tools": tools() }),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let arguments = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            match call(apps, name, &arguments) {
                Ok(value) => json!({ "content": [{ "type": "text", "text": text(&value) }] }),
                Err(message) => json!({ "content": [{ "type": "text", "text": message }], "isError": true }),
            }
        }
        _ => return (200, Some(failure(id, -32601, "Method not found"))),
    };
    (200, Some(json!({ "jsonrpc": "2.0", "id": id, "result": result })))
}

fn text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        value => serde_json::to_string_pretty(value).unwrap_or_default(),
    }
}

fn failure(id: &Value, code: i32, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

const TOOLS: [(&str, &str, &[&str]); 9] = [
    ("list_apps", "The apps in Buho.", &[]),
    (
        "get_app",
        "One app: its server, addresses, files, variable names, and its steps with what each must achieve and how it stands.",
        &["app"],
    ),
    ("get_file", "The text of one of the app's files, by its name in get_app.", &["app", "path"]),
    ("get_script", "The newest saved script of a step.", &["app", "step"]),
    (
        "save_script",
        "Saves the bash script of a step as a new version. The summary tells the person in one or two sentences what it does.",
        &["app", "step", "script", "summary"],
    ),
    (
        "run_step",
        "Asks the person to approve and run the newest script of a step. Returns at once; tell the person to look at Buho, and follow with get_run.",
        &["app", "step"],
    ),
    (
        "get_run",
        "How a run stands, and its output from `after` on (0 at first, then the returned `next`). Waits up to 20 seconds for something new.",
        &["app", "run", "after"],
    ),
    ("stop_run", "Stops a run, or takes back one that waits for approval.", &["app", "run"]),
    ("check_step", "Runs the checks of a step now.", &["app", "step"]),
];

fn tools() -> Vec<Value> {
    TOOLS
        .iter()
        .map(|(name, description, fields)| {
            let properties: serde_json::Map<String, Value> = fields
                .iter()
                .map(|field| {
                    let kind = if *field == "after" { json!({ "type": "integer", "minimum": 0 }) } else { json!({ "type": "string" }) };
                    (field.to_string(), kind)
                })
                .collect();
            let required: Vec<&&str> = fields.iter().filter(|field| **field != "after").collect();
            json!({
                "name": name,
                "description": description,
                "inputSchema": { "type": "object", "properties": properties, "required": required, "additionalProperties": false },
            })
        })
        .collect()
}

fn call(apps: &Apps, name: &str, arguments: &Value) -> Result<Value, String> {
    let (_, _, fields) = TOOLS.iter().find(|(known, ..)| *known == name).ok_or_else(|| format!("There is no tool {name}."))?;
    if let Some(extra) = arguments.as_object().and_then(|given| given.keys().find(|key| !fields.contains(&key.as_str()))) {
        return Err(format!("{name} takes no {extra}."));
    }
    let field = |field: &str| {
        arguments.get(field).and_then(Value::as_str).ok_or_else(|| format!("{name} needs {field}, as text."))
    };
    if name == "list_apps" {
        let apps: Vec<Value> = apps
            .list()
            .into_iter()
            .map(|app| json!({ "id": app.id, "name": app.name, "summary": app.summary, "problem": app.problem }))
            .collect();
        return Ok(json!({ "apps": apps }));
    }
    let app = field("app")?;
    match name {
        "get_app" => get_app(apps, app),
        "get_file" => {
            let (folder, file, _) = apps.open(app)?;
            let path = field("path")?;
            // Only names of the checked file, so this reads nothing else on this computer.
            let known = file.files.iter().find(|known| *known == path).ok_or("The app has no such file.")?;
            let bytes = fs::read(folder.join("app").join(known)).map_err(|err| err.to_string())?;
            String::from_utf8(bytes).map(Value::String).map_err(|_| "That file is not text.".into())
        }
        "get_script" => {
            let step = field("step")?;
            let (_, file, saved) = apps.open(app)?;
            if !file.steps.iter().any(|known| known.id() == step) {
                return Err("There is no such step.".into());
            }
            let script = apps.script(app, &file, &saved, step).ok_or("This step has no script yet.")?;
            Ok(json!({ "version": script.version, "summary": script.summary, "approved": script.approved, "script": script.text }))
        }
        "save_script" => {
            let version = apps.save_script(app, field("step")?, field("script")?, field("summary")?)?;
            Ok(json!({ "version": version, "next": "Ask for it with run_step." }))
        }
        "run_step" => Ok(run_view(&apps.request_run(app, field("step")?)?)),
        "get_run" => {
            let after = match arguments.get("after") {
                None | Some(Value::Null) => 0,
                Some(value) => value.as_u64().ok_or("after must be a number from 0.")?,
            };
            get_run(apps, app, field("run")?, after)
        }
        "stop_run" => Ok(run_view(&apps.stop(app, field("run")?)?)),
        _ => Ok(json!({ "checks": apps.check_step(app, field("step")?)? })),
    }
}

fn run_view(run: &Run) -> Value {
    let hint = match run.state {
        RunState::WaitingForApproval => "The person has to approve it in Buho. Tell them, then follow with get_run.",
        RunState::WaitingForConfirmation => "The person has to answer a question in Buho.",
        RunState::Declined => "The person said no. The message is theirs.",
        _ => "",
    };
    json!({
        "run": run.id, "step": run.step, "version": run.version, "state": run.state, "exit": run.exit,
        "message": run.message, "checks": run.checks, "hint": hint,
    })
}

fn get_run(apps: &Apps, app: &str, id: &str, after: u64) -> Result<Value, String> {
    let first = apps.find_run(app, id)?;
    let started = Instant::now();
    loop {
        let run = apps.find_run(app, id)?;
        let (output, next) = apps.log(app, id, after, LOG_PART);
        let waits = run.state.is_active() || run.state == RunState::WaitingForApproval;
        if !output.is_empty() || !waits || run.state != first.state || started.elapsed() > Duration::from_secs(20) {
            let mut view = run_view(&run);
            view["output"] = json!(output);
            view["next"] = json!(next);
            return Ok(view);
        }
        thread::sleep(Duration::from_millis(500));
    }
}

fn get_app(apps: &Apps, id: &str) -> Result<Value, String> {
    let (_, app, saved) = apps.open(id)?;
    let view = apps.view(id)?;
    let secret = app_runs::secret_names(&app, &saved);
    let env: serde_json::Map<String, Value> =
        app.env.keys().chain(saved.variables.keys()).map(|name| (name.clone(), json!(if secret.contains(name) { "secret" } else { "setting" }))).collect();
    let addresses: serde_json::Map<String, Value> = app
        .addresses
        .iter()
        .map(|(name, address)| {
            let about = json!({
                "port": address.port, "health": address.health, "host": host_of(&app, &saved, name),
                "url": value_of(&app, &saved, &format!("url.{name}")),
            });
            (name.clone(), about)
        })
        .collect();
    let steps: Vec<Value> = view
        .steps
        .iter()
        .zip(&app.steps)
        .map(|(step, source)| {
            let state = match step.state {
                StepState::Done => "done",
                StepState::Redo | StepState::Open => "open",
                StepState::Waiting => "waiting",
            };
            let mut out = json!({
                "id": step.id, "title": step.title, "state": state, "optional": step.optional,
                "after": source.after(), "checks": step.checks,
            });
            match source {
                Step::Form(_) => {
                    out["kind"] = json!("form, filled in by the person in Buho");
                    let fields: Vec<Value> =
                        step.inputs.iter().map(|input| json!({ "label": input.label, "answered": input.has_value })).collect();
                    out["fields"] = json!(fields);
                }
                Step::Run(run) => {
                    out["kind"] = json!("run, your work");
                    out["instructions"] = json!(run.instructions);
                    out["cannotRunBecause"] = json!(step.blocked);
                    out["startFromFile"] = json!(run.script);
                    out["timeoutMinutes"] = json!(run.timeout_minutes);
                    out["script"] =
                        json!(step.script.as_ref().map(|script| json!({ "version": script.version, "approved": script.approved })));
                    out["lastRun"] = json!(step.run.as_ref().map(|run| run_view(&run.run)));
                }
            }
            out
        })
        .collect();
    let server = view.server.as_ref().map(|server| {
        json!({
            "ip": server.address.ip, "system": server.found.system, "processor": server.found.processor,
            "memoryMb": server.found.memory_mb, "freeDiskGb": server.found.free_gb, "problems": server.found.problems,
        })
    });
    Ok(json!({
        "id": app.id, "name": app.name, "summary": app.summary, "folder": format!("/opt/buho/{id}"),
        "rules": SCRIPT_RULES, "server": server, "addresses": addresses, "files": app.files, "env": env,
        "settingsChangedSinceLastRun": view.settings_changed, "steps": steps,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::tests::{SIGN_IN, answers, with_sample, with_server};

    fn post(server: &AgentServer, token: &str, extra: Option<(&str, &str)>, body: &Value) -> (u16, Value) {
        let mut request = ureq::post(&server.connection().url).set("Authorization", &format!("Bearer {token}"));
        if let Some((name, value)) = extra {
            request = request.set(name, value);
        }
        match request.send_string(&body.to_string()) {
            Ok(response) => (response.status(), response.into_json().unwrap_or(Value::Null)),
            Err(ureq::Error::Status(status, _)) => (status, Value::Null),
            Err(err) => panic!("{err}"),
        }
    }

    #[test]
    fn only_an_agent_with_the_token_gets_in() {
        let (dir, apps) = with_sample("mcp-token");
        let apps = Arc::new(apps);
        let server = AgentServer::start_on(&dir, Arc::clone(&apps), 0);
        let token = server.connection().token;
        let ping = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" });
        assert_eq!(post(&server, &token, None, &ping).0, 200);
        assert_eq!(post(&server, "", None, &ping).0, 401);
        assert_eq!(post(&server, &token[1..], None, &ping).0, 401);
        assert_eq!(post(&server, &token, Some(("Origin", "http://example.com")), &ping).0, 403);
        assert_eq!(post(&server, &token, Some(("Host", "example.com")), &ping).0, 403);
        let note = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
        assert_eq!(post(&server, &token, None, &note).0, 202);
        // The same after a restart; another one when it is replaced.
        assert_eq!(AgentServer::start_on(&dir, apps, 0).connection().token, token);
        let new = server.replace_token().unwrap().token;
        assert_eq!((post(&server, &token, None, &ping).0, post(&server, &new, None, &ping).0), (401, 200));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn an_agent_can_ask_but_not_approve_and_sees_no_secret() {
        let (dir, apps) = with_sample("mcp-tools");
        apps.save_step("tickets", "github-sign-in", answers(&SIGN_IN)).unwrap();
        with_server(&apps, vec![]);
        let server = AgentServer::start_on(&dir, Arc::new(apps), 0);
        let token = server.connection().token;
        let mut all = String::new();
        let mut call = |name: &str, arguments: Value| {
            let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": arguments } });
            let result = post(&server, &token, None, &body).1["result"].clone();
            let text = result["content"][0]["text"].as_str().unwrap().to_string();
            all += &text;
            (result["isError"] == true, text)
        };
        assert!(call("list_apps", json!({})).1.contains("tickets"));
        let (_, app) = call("get_app", json!({ "app": "tickets" }));
        for part in ["Install Docker", "\"POSTGRES_PASSWORD\": \"secret\"", "\"PUBLIC_URL\": \"setting\"", "http://203.0.113.5:8000"] {
            assert!(app.contains(part), "{part}");
        }
        assert!(call("get_file", json!({ "app": "tickets", "path": "docker-compose.yml" })).1.contains("postgres"));
        for path in ["../state.json", "../secrets", "/etc/passwd", "buho.json"] {
            assert!(call("get_file", json!({ "app": "tickets", "path": path })).0);
        }
        assert!(call("run_step", json!({ "app": "tickets", "step": "install" })).0);
        let script = json!({ "app": "tickets", "step": "install", "script": "true\n", "summary": "Nothing" });
        assert!(!call("save_script", script).0);
        let (_, run) = call("run_step", json!({ "app": "tickets", "step": "install" }));
        assert!(run.contains("waiting_for_approval"));
        for name in ["start_step", "approve", "start_app_step", "save_app_step", "app_password"] {
            assert!(call(name, json!({ "app": "tickets", "step": "install" })).0);
        }
        assert!(call("run_step", json!({ "app": "tickets", "step": "install", "approved": true })).0);
        assert!(!all.contains("top-secret-value") && !all.contains("the-ssh-key") && !all.contains(&token));
        let _ = fs::remove_dir_all(dir);
    }
}
