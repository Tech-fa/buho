//! The SSH connection to the server of an app added from a file, and the look Buho takes at that server.
//! Looking changes nothing there. The key and the known host line are only files while a command runs.

use std::io::{Read, Write};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use std::{fs, thread};

use base64::Engine;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::app_file::Server as Needs;
use crate::{deploy, journal};

/// Longer than ssh's own limits below, for a server that accepts the connection and then hangs.
const TIME_LIMIT: Duration = Duration::from_secs(45);

/// Prints `name=value` lines. Everything in it only reads. Listening ports come from /proc, as small servers have
/// no `ss`.
const LOOK: &str = r#"
[ "$(id -u)" = 0 ] || { echo 'not-root=1'; exit 0; }
echo "system=$(. /etc/os-release 2>/dev/null; echo "${PRETTY_NAME:-$(uname -s)}")"
echo "kernel=$(uname -s)"
echo "processor=$(uname -m)"
echo "memory_kb=$(awk '/^MemTotal:/ {print $2}' /proc/meminfo)"
echo "disk_kb=$(df -Pk / | awk 'NR == 2 {print $2}')"
echo "free_kb=$(df -Pk / | awk 'NR == 2 {print $4}')"
cat /proc/net/tcp /proc/net/tcp6 2>/dev/null | awk '$4 == "0A" {split($2, at, ":"); print "port=" at[2]}' | sort -u
for folder in /opt/fourss /opt/ticket-runner /opt/buho/*; do [ -d "$folder" ] && echo "app=$folder"; done
echo 'looked=1'
"#;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Address {
    pub ip: String,
    pub port: u16,
    pub user: String,
}

impl Address {
    pub fn new(ip: &str, port: &str, user: &str) -> Result<Self, String> {
        let ip = deploy::require_target_ip(ip.trim())?.to_string();
        let port = match port.trim() {
            "" => 22,
            text => text.parse().ok().filter(|port| *port != 0).ok_or("The SSH port must be 1 to 65535.")?,
        };
        let user = match user.trim() {
            "" => "root",
            text => text,
        };
        if !deploy::valid_ssh_user(user) {
            return Err("Type the user name you use to sign in to that server, such as root.".into());
        }
        Ok(Self { ip, port, user: user.into() })
    }

    /// The IP address as it is written in a web address.
    pub fn url_host(&self) -> String {
        match self.ip.parse() {
            Ok(IpAddr::V6(ip)) => format!("[{ip}]"),
            _ => self.ip.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Found {
    pub system: String,
    pub processor: String,
    pub memory_mb: u64,
    pub disk_gb: u64,
    pub free_gb: u64,
    /// What keeps the app from being installed there.
    pub problems: Vec<String>,
}

/// A folder for the files ssh wants, gone when this is dropped.
struct Workspace(PathBuf);

impl Workspace {
    fn new(key: &str, host_line: &str) -> Result<Self, String> {
        let mut random = [0u8; 12];
        getrandom::fill(&mut random).map_err(|err| err.to_string())?;
        let name: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
        let folder = std::env::temp_dir().join(format!("buho-ssh-{name}"));
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(&folder).map_err(|err| format!("Could not prepare the connection: {err}"))?;
        let workspace = Self(folder);
        crate::apps::write_file(&workspace.key(), key.as_bytes())?;
        crate::apps::write_file(&workspace.known_hosts(), host_line.as_bytes())?;
        Ok(workspace)
    }

    fn key(&self) -> PathBuf {
        self.0.join("key")
    }

    fn known_hosts(&self) -> PathBuf {
        self.0.join("known_hosts")
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Reads a private key file and makes sure ssh can use it without asking for anything.
pub fn read_key(path: &Path) -> Result<String, String> {
    let key = deploy::load_private_key(path)?.replace("\r\n", "\n");
    let workspace = Workspace::new(&key, "")?;
    let output = Command::new("ssh-keygen")
        .args(["-y", "-P", "", "-f"])
        .arg(workspace.key())
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("Could not start ssh-keygen: {err}"))?;
    if output.status.success() {
        Ok(key)
    } else {
        Err("That private key cannot be used. Choose one that does not ask for a password.".into())
    }
}

/// Runs a script as root on the server and returns what it printed, with the server's identity line.
/// An empty `host_line` accepts the identity it finds (the first connection); otherwise it must be the same one.
pub fn run(address: &Address, key: &str, host_line: &str, script: &str) -> Result<(String, String), String> {
    let workspace = Workspace::new(key, host_line)?;
    // ssh splits this value at spaces unless it is quoted, and reads \ as an escape.
    let hosts = workspace.known_hosts().display().to_string().replace('\\', "/");
    let mut command = Command::new("ssh");
    // Nothing from the person's own ssh settings: an alias or a proxy there would lead somewhere else.
    command.args(["-F", "none", "-T", "-i"]).arg(workspace.key());
    for option in [
        "BatchMode=yes",
        "IdentitiesOnly=yes",
        "IdentityAgent=none",
        "ConnectTimeout=10",
        "ServerAliveInterval=5",
        "ServerAliveCountMax=3",
        "UpdateHostKeys=no",
        "HashKnownHosts=no",
        "GlobalKnownHostsFile=none",
        if host_line.is_empty() { "StrictHostKeyChecking=accept-new" } else { "StrictHostKeyChecking=yes" },
        &format!("UserKnownHostsFile=\"{hosts}\""),
    ] {
        command.args(["-o", option]);
    }
    command.args(["-p", &address.port.to_string(), "-l", &address.user, "--", &address.ip]);
    command.arg(if address.user == "root" { "bash -s" } else { "sudo -n bash -s" });
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("Could not start ssh: {err}"))?;
    if let Some(mut input) = child.stdin.take() {
        // Fails when ssh ended already; its exit says why.
        let _ = input.write_all(script.as_bytes());
    }
    let printed = drain(child.stdout.take());
    let errors = drain(child.stderr.take());
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|err| err.to_string())? {
            break Some(status);
        }
        if started.elapsed() > TIME_LIMIT {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        thread::sleep(Duration::from_millis(50));
    };
    let printed = printed.join().unwrap_or_default();
    let errors = errors.join().unwrap_or_default();
    match status {
        None => Err("The server accepted the connection and then stopped answering. Try again.".into()),
        Some(status) if status.success() => {
            let line = fs::read_to_string(workspace.known_hosts()).map_err(|err| err.to_string())?;
            Ok((printed, line))
        }
        Some(_) => {
            journal::write("server", &format!("{errors}\n{printed}"));
            Err(explain(&errors, &printed, address))
        }
    }
}

/// Reads all of it, so the other side never blocks, and keeps the first part.
fn drain(source: Option<impl Read + Send + 'static>) -> thread::JoinHandle<String> {
    const KEEP: usize = 1024 * 1024;
    thread::spawn(move || {
        let mut kept = Vec::new();
        let mut part = [0u8; 8192];
        if let Some(mut source) = source {
            while let Ok(count @ 1..) = source.read(&mut part) {
                let room = KEEP.saturating_sub(kept.len());
                kept.extend_from_slice(&part[..count.min(room)]);
            }
        }
        String::from_utf8_lossy(&kept).into_owned()
    })
}

fn explain(errors: &str, printed: &str, address: &Address) -> String {
    let lower = errors.to_lowercase();
    let has = |parts: &[&str]| parts.iter().any(|part| lower.contains(part));
    if has(&["host key verification failed", "identification has changed"]) {
        "This server's identity is not the one Buho saved. If you reinstalled it, disconnect it and connect it again. \
         If you did not, something else may be answering at that address."
            .into()
    } else if has(&["sudo:", "not in the sudoers", "not allowed to execute"]) {
        format!("{} cannot run commands as root without a password. Use root, or a user that can.", address.user)
    } else if has(&["permission denied", "too many authentication failures"]) {
        format!("The server refused this key for the user {}. Check the user name and the key.", address.user)
    } else if has(&["timed out", "refused", "no route", "unreachable", "connection closed", "connection reset", "not responding"]) {
        format!("Nothing answered SSH at {}, port {}. Check the address, and that the port is open.", address.ip, address.port)
    } else {
        let last = [errors, printed].iter().find_map(|text| text.lines().rev().find(|line| !line.trim().is_empty()));
        format!("Could not connect to the server: {}", last.unwrap_or("ssh gave no reason."))
    }
}

/// Connects and looks. Returns what was found and the server's identity line, to be saved with the app.
pub fn look(address: &Address, key: &str, host_line: &str, app: &str, needs: &Needs) -> Result<(Found, String), String> {
    let (printed, line) = run(address, key, host_line, LOOK)?;
    Ok((read_look(&printed, app, needs)?, line))
}

fn read_look(printed: &str, app: &str, needs: &Needs) -> Result<Found, String> {
    let pairs: Vec<(&str, &str)> = printed.lines().filter_map(|line| line.trim().split_once('=')).collect();
    let one = |name: &str| pairs.iter().find(|(key, _)| *key == name).map_or("", |(_, value)| *value);
    let all = |name: &'static str| pairs.iter().filter(move |(key, _)| *key == name).map(|(_, value)| *value);
    if one("not-root") == "1" {
        return Err("Buho needs to run commands as root there. Use root, or a user with sudo.".into());
    }
    if one("looked") != "1" {
        // Some providers answer root with "please log in as the user ubuntu" and run nothing.
        return Err("The server let Buho in but did not run its commands. It may want another user name, such as ubuntu.".into());
    }
    let number = |name: &str| one(name).parse::<u64>().unwrap_or(0);
    // Cut: this is the server's text, and it goes on the page and into a file.
    let short = |name: &str| one(name).chars().filter(|c| !c.is_control()).take(80).collect::<String>();
    let mut problems = Vec::new();
    if one("kernel") != "Linux" {
        problems.push("This is not a Linux server.".to_string());
    }
    let memory_mb = number("memory_kb") / 1024;
    let disk_gb = number("disk_kb") / 1024 / 1024;
    // A server sold with 2 GB reports a little less, and so does a disk.
    if memory_mb * 10 < u64::from(needs.memory_mb) * 9 {
        problems.push(format!("It has {memory_mb} MB of memory. The app needs {} MB.", needs.memory_mb));
    }
    if let Some(wanted) = needs.disk_gb.map(u64::from).filter(|wanted| disk_gb * 10 < wanted * 9) {
        problems.push(format!("Its disk has {disk_gb} GB. The app needs {wanted} GB."));
    }
    let own = format!("/opt/buho/{app}");
    let folders: Vec<&str> = all("app").collect();
    for other in folders.iter().filter(|folder| **folder != own) {
        let name = match *other {
            "/opt/fourss" => "Fourss",
            "/opt/ticket-runner" => "ticket runner",
            folder => folder.trim_start_matches("/opt/buho/"),
        };
        let name: String = name.chars().filter(|c| !c.is_control()).take(40).collect();
        problems.push(format!("It already runs {name}. Each app needs its own server."));
    }
    // Once the app is there, it is the one using its ports.
    if !folders.contains(&own.as_str()) {
        let used: Vec<u16> = all("port").filter_map(|hex| u16::from_str_radix(hex, 16).ok()).collect();
        let busy: Vec<String> = needs.ports.iter().filter(|port| used.contains(port)).map(u16::to_string).collect();
        if !busy.is_empty() {
            problems.push(format!("Another program there uses port {}.", busy.join(", ")));
        }
    }
    Ok(Found {
        system: short("system"),
        processor: short("processor"),
        memory_mb,
        disk_gb,
        free_gb: number("free_kb") / 1024 / 1024,
        problems,
    })
}

/// The identity as `ssh-keygen -l` writes it, to compare with what the provider shows.
pub fn fingerprint(host_line: &str) -> String {
    host_line
        .lines()
        .filter_map(|line| line.split_whitespace().nth(2))
        .find_map(|key| base64::engine::general_purpose::STANDARD.decode(key).ok())
        .map(|key| format!("SHA256:{}", base64::engine::general_purpose::STANDARD_NO_PAD.encode(Sha256::digest(key))))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "system=Ubuntu 24.04 LTS\nkernel=Linux\nprocessor=x86_64\nmemory_kb=2014000\ndisk_kb=50000000\nfree_kb=40000000\nport=0016\nlooked=1\n";

    fn needs() -> Needs {
        serde_json::from_str(r#"{"memoryMb": 2048, "diskGb": 25, "ports": [80, 8000]}"#).unwrap()
    }

    fn problems(printed: &str) -> String {
        read_look(printed, "tickets", &needs()).unwrap().problems.join(" ")
    }

    #[test]
    fn a_server_that_fits_has_no_problems() {
        let found = read_look(GOOD, "tickets", &needs()).unwrap();
        assert!(found.problems.is_empty(), "{:?}", found.problems);
        assert_eq!((found.memory_mb, found.disk_gb, found.system.as_str()), (1966, 47, "Ubuntu 24.04 LTS"));
    }

    #[test]
    fn what_is_missing_is_named() {
        assert!(problems(&GOOD.replace("2014000", "1000000")).contains("976 MB of memory"));
        assert!(problems(&GOOD.replace("=50000000", "=10000000")).contains("needs 25 GB"));
        assert!(problems(&GOOD.replace("=Linux", "=FreeBSD")).contains("not a Linux"));
        let busy = GOOD.replace("port=0016", "port=0050\nport=1F40\nport=0016");
        assert!(problems(&busy).contains("uses port 80, 8000"));
        // Its own ports, once it is installed.
        assert_eq!(problems(&format!("app=/opt/buho/tickets\n{busy}")), "");
        for (folder, name) in [("/opt/fourss", "Fourss"), ("/opt/ticket-runner", "ticket runner"), ("/opt/buho/shop", "shop")] {
            assert!(problems(&format!("app={folder}\n{GOOD}")).contains(&format!("already runs {name}")));
        }
        assert!(read_look("not-root=1\n", "tickets", &needs()).unwrap_err().contains("root"));
        assert!(read_look("Please login as the user ubuntu", "tickets", &needs()).unwrap_err().contains("another user name"));
    }

    #[test]
    fn addresses_are_checked_before_ssh_sees_them() {
        let address = Address::new(" 203.0.113.5 ", "", "").unwrap();
        assert_eq!((address.ip.as_str(), address.port, address.user.as_str()), ("203.0.113.5", 22, "root"));
        assert_eq!(Address::new("2001:db8::1", "2222", "deploy").unwrap().url_host(), "[2001:db8::1]");
        for (ip, port, user) in
            [("-oProxyCommand=x", "", ""), ("example.com", "", ""), ("0.0.0.0", "", ""), ("203.0.113.5", "0", ""),
             ("203.0.113.5", "22 -v", ""), ("203.0.113.5", "", "-oX"), ("203.0.113.5", "", "a b")]
        {
            assert!(Address::new(ip, port, user).is_err(), "{ip} {port} {user}");
        }
    }

    #[test]
    fn the_key_is_only_a_file_while_it_is_used() {
        let workspace = Workspace::new("the key", "").unwrap();
        let (folder, key) = (workspace.0.clone(), workspace.key());
        assert_eq!(fs::read_to_string(&key).unwrap(), "the key");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&key).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(fs::metadata(&folder).unwrap().permissions().mode() & 0o777, 0o700);
        }
        drop(workspace);
        assert!(!folder.exists());
    }

    /// Against a real sshd: BUHO_TEST_SSH="<ip> <port> <folder>", where the folder has `key` (accepted for root,
    /// `deploy` with sudo and `plain` without), `other` (accepted for nobody) and `locked` (with a password).
    /// cargo test --lib real_server -- --ignored
    #[test]
    #[ignore = "needs an SSH server"]
    fn a_real_server() {
        let given = std::env::var("BUHO_TEST_SSH").unwrap();
        let parts: Vec<&str> = given.splitn(3, ' ').collect();
        let folder = Path::new(parts[2]);
        let key = read_key(&folder.join("key")).unwrap();
        let at = |user: &str| Address::new(parts[0], parts[1], user).unwrap();
        let look = |user: &str, key: &str, line: &str| look(&at(user), key, line, "tickets", &needs());

        let (found, line) = look("root", &key, "").unwrap();
        println!("{found:?} {}", fingerprint(&line));
        assert!(found.memory_mb > 0 && found.disk_gb > 0 && fingerprint(&line).starts_with("SHA256:"));
        assert_eq!(look("deploy", &key, &line).unwrap().1, line);
        assert!(look("plain", &key, "").unwrap_err().contains("without a password"));
        let other = read_key(&folder.join("other")).unwrap();
        assert!(look("root", &other, "").unwrap_err().contains("refused this key"));
        assert!(read_key(&folder.join("locked")).unwrap_err().contains("password"));
        assert!(read_key(&folder.join("key.pub")).unwrap_err().contains("private key"));
        // Another server at the same address.
        let public = fs::read_to_string(folder.join("other.pub")).unwrap();
        let forged = format!("[{}]:{} {public}", parts[0], parts[1]);
        assert!(look("root", &key, &forged).unwrap_err().contains("identity"));
        let closed = Address::new(parts[0], "1", "root").unwrap();
        assert!(super::look(&closed, &key, "", "tickets", &needs()).unwrap_err().contains("Nothing answered"));
    }
}
