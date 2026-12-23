//! One script run on a server: writing the files, starting the script apart from the connection, following its
//! output, stopping it, and hiding the secrets in what it printed.
//!
//! On the server, in `/opt/buho/<app>/.buho/` (root only): `lock` is held while a script runs, and `run-<id>/` has
//! `script.sh`, `log`, `pid` and, at the end, `exit`. The run goes on when the connection or Buho ends.

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

use crate::server_link::{self, Address};

const CHUNK: usize = 400_000;

pub struct Target<'a> {
    pub address: &'a Address,
    pub key: &'a str,
    pub host_line: &'a str,
    pub app: &'a str,
}

pub struct Work<'a> {
    pub run: &'a str,
    pub files: &'a [(String, Vec<u8>)],
    /// Name and value; written to `.env` and given to the script.
    pub env: &'a [(String, String)],
    /// Given to the script only.
    pub extra: &'a [(String, String)],
    pub script: &'a str,
    pub minutes: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Progress {
    Running,
    Ended(i32),
    /// The script is gone without a result: the server restarted, or something killed it.
    Interrupted,
    /// The server has no such run.
    Missing,
}

/// A line of `.env` that Docker Compose reads back as exactly this value.
/// Single quotes take everything as it is but have no way to hold a single quote; double quotes do.
fn env_line(name: &str, value: &str) -> Result<String, String> {
    if value.ends_with('\\') || value.contains(['\n', '\r', '\0']) {
        return Err(format!("The value for {name} cannot be used: it ends with \\ or has more than one line."));
    }
    if !value.contains('\'') {
        return Ok(format!("{name}='{value}'\n"));
    }
    let escaped = value.replace('\\', "\\\\").replace('"', "\\\"").replace('$', "\\$");
    Ok(format!("{name}=\"{escaped}\"\n"))
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

fn put(path: &str, mode: &str, bytes: &[u8]) -> String {
    format!("put {} {mode} <<'BUHO'\n{}\nBUHO\n", shell_quote(path), STANDARD.encode(bytes))
}

fn start_script(app: &str, work: &Work) -> Result<String, String> {
    let dotenv: String = work.env.iter().map(|(name, value)| env_line(name, value)).collect::<Result<_, _>>()?;
    let exports: String = work
        .env
        .iter()
        .chain(work.extra)
        .map(|(name, value)| format!("export {name}={}\n", shell_quote(value)))
        .collect();
    let mut puts = String::new();
    for (name, bytes) in work.files {
        puts += &put(&format!("/opt/buho/{app}/{name}"), "644", bytes);
    }
    puts += &put(&format!("/opt/buho/{app}/.env"), "600", dotenv.as_bytes());
    let run = format!("/opt/buho/{app}/.buho/run-{}", work.run);
    puts += &put(&format!("{run}/env"), "600", exports.as_bytes());
    puts += &put(&format!("{run}/script.sh"), "600", work.script.as_bytes());
    // The lock stays with this small script: what the app leaves running must not keep it.
    let runner = format!(
        r#"cd /opt/buho/{app} || exit 1
export HOME=/root PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
exec 9>/opt/buho/{app}/.buho/lock
flock -n 9 || exit 1
timeout -k 30 {minutes}m bash -c '. "$1"; rm -f "$1"; bash -n "$2" && exec bash "$2"' _ {run}/env {run}/script.sh >{run}/log 2>&1 9>&- </dev/null &
echo $! >{run}/pid
wait $!
echo $? >{run}/exit.new
mv {run}/exit.new {run}/exit
"#,
        minutes = work.minutes
    );
    puts += &put(&format!("{run}/runner.sh"), "600", runner.as_bytes());
    // In a function, so that a connection that breaks half way runs nothing at all.
    Ok(format!(
        r#"put() {{
  mkdir -p "$(dirname "$1")" && (umask 077; base64 -d >"$1.buho-new") && chmod "$2" "$1.buho-new" && mv -f "$1.buho-new" "$1"
}}
main() {{
set -eu
umask 022
for tool in flock timeout base64 setsid; do
  command -v $tool >/dev/null || {{ echo "missing=$tool"; exit 0; }}
done
mkdir -p /opt/buho/{app}
(umask 077; mkdir -p /opt/buho/{app}/.buho)
flock -n /opt/buho/{app}/.buho/lock true || {{ echo busy=1; exit 0; }}
rm -rf /opt/buho/{app}/.buho/run-*
(umask 077; mkdir {run})
{puts}
setsid nohup bash {run}/runner.sh >/dev/null 2>&1 </dev/null &
for try in $(seq 1 50); do
  [ -f {run}/pid ] && {{ echo started=1; exit 0; }}
  sleep 0.2
done
}}
main
"#
    ))
}

pub fn start(target: &Target, work: &Work) -> Result<(), String> {
    let printed = target.run(&start_script(target.app, work)?)?;
    let has = |line: &str| printed.lines().any(|found| found.trim() == line);
    if has("started=1") {
        Ok(())
    } else if has("busy=1") {
        Err("Another script of this app is still running on the server.".into())
    } else if let Some(tool) = printed.lines().find_map(|line| line.trim().strip_prefix("missing=")) {
        let tool: String = tool.chars().filter(char::is_ascii_alphanumeric).take(20).collect();
        Err(format!("The server has no {tool} command, which Buho needs."))
    } else {
        Err("The script did not start on the server.".into())
    }
}

/// Waits up to 15 seconds for something new. Returns the output from `offset` on, and how it stands.
pub fn follow(target: &Target, run: &str, offset: u64) -> Result<(Vec<u8>, Progress), String> {
    let app = target.app;
    let printed = target.run(&format!(
        r#"run=/opt/buho/{app}/.buho/run-{run}
[ -d $run ] || {{ echo state=missing; exit 0; }}
for try in $(seq 1 15); do
  state=running
  flock -n /opt/buho/{app}/.buho/lock true && state=ended
  size=$(stat -c %s $run/log 2>/dev/null || echo 0)
  if [ $state = ended ] || [ "$size" -gt {offset} ]; then break; fi
  sleep 1
done
echo state=$state
echo exit=$(cat $run/exit 2>/dev/null)
echo size=$size
echo data=$(tail -c +{from} $run/log 2>/dev/null | head -c {CHUNK} | base64 | tr -d '\n')
"#,
        from = offset + 1
    ))?;
    let value = |name: &str| printed.lines().find_map(|line| line.strip_prefix(name)).unwrap_or("").trim();
    if value("state=") == "missing" {
        return Ok((Vec::new(), Progress::Missing));
    }
    let data = STANDARD.decode(value("data=")).map_err(|_| "The server's answer was cut off.".to_string())?;
    let size: u64 = value("size=").parse().map_err(|_| "The server's answer was cut off.".to_string())?;
    let more = offset + (data.len() as u64) < size;
    let progress = match (value("state="), value("exit=").parse()) {
        ("ended", _) if more => Progress::Running,
        ("ended", Ok(code)) => Progress::Ended(code),
        ("ended", Err(_)) => Progress::Interrupted,
        _ => Progress::Running,
    };
    Ok((data, progress))
}

/// Asks the script and everything it started to end; 30 seconds later they are killed.
pub fn stop(target: &Target, run: &str) -> Result<(), String> {
    let app = target.app;
    target
        .run(&format!(
            "flock -n /opt/buho/{app}/.buho/lock true || kill -TERM \"$(cat /opt/buho/{app}/.buho/run-{run}/pid)\"\n"
        ))
        .map(|_| ())
}

impl Target<'_> {
    fn run(&self, script: &str) -> Result<String, String> {
        server_link::run(self.address, self.key, self.host_line, script).map(|(printed, _)| printed)
    }
}

/// Hides secrets in text that comes in pieces.
pub struct Redactor {
    /// Longest first, so a secret inside another one does not leave the rest of it visible.
    forms: Vec<String>,
    waiting: Vec<u8>,
}

const HIDDEN: &str = "[secret]";

impl Redactor {
    pub fn new<'a>(secrets: impl Iterator<Item = &'a str>) -> Self {
        let mut forms = Vec::new();
        for secret in secrets {
            add_forms(secret, &mut forms);
            // The way a key file is written in .env.
            add_forms(&secret.replace('\n', "\\n"), &mut forms);
            for line in secret.lines().filter(|line| line.trim().len() >= 8) {
                add_forms(line.trim(), &mut forms);
            }
        }
        forms.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        forms.dedup();
        Self { forms, waiting: Vec::new() }
    }

    pub fn text(&self, text: &str) -> String {
        self.forms.iter().fold(text.to_string(), |text, form| {
            if text.contains(form.as_str()) { text.replace(form.as_str(), HIDDEN) } else { text }
        })
    }

    /// Takes the next piece and returns the whole lines that are ready: a secret may be cut between two pieces.
    pub fn push(&mut self, bytes: &[u8]) -> String {
        const LONGEST_LINE: usize = 256 * 1024;
        self.waiting.extend_from_slice(bytes);
        let end = self.waiting.iter().rposition(|byte| *byte == b'\n').map_or(0, |at| at + 1);
        let end = if end == 0 && self.waiting.len() > LONGEST_LINE {
            // A line without an end: keep back what could be the start of a secret.
            self.waiting.len() - self.forms.first().map_or(0, String::len).min(LONGEST_LINE / 2)
        } else {
            end
        };
        let ready: Vec<u8> = self.waiting.drain(..end).collect();
        self.clean(&ready)
    }

    pub fn finish(&mut self) -> String {
        let rest = std::mem::take(&mut self.waiting);
        self.clean(&rest)
    }

    fn clean(&self, bytes: &[u8]) -> String {
        // Colours and cursor moves go first: they could sit in the middle of a secret.
        self.text(&plain_text(&String::from_utf8_lossy(bytes)))
    }
}

/// Every way a secret is commonly printed.
fn add_forms(secret: &str, forms: &mut Vec<String>) {
    if secret.len() < 8 {
        return;
    }
    forms.push(secret.to_string());
    forms.push(shell_quote(secret).trim_matches('\'').to_string());
    let json = serde_json::to_string(secret).unwrap_or_default();
    forms.push(json.trim_matches('"').to_string());
    let percent = utf8_percent_encode(secret, NON_ALPHANUMERIC).to_string();
    forms.push(percent.to_lowercase());
    forms.push(percent);
    // As form encoders and curl write it, with - . _ ~ left alone.
    const UNRESERVED: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_').remove(b'~');
    forms.push(utf8_percent_encode(secret, UNRESERVED).to_string());
    forms.push(secret.bytes().map(|byte| format!("{byte:02x}")).collect());
    // Base64 looks different for each of the three places a secret can start at inside a longer text. Only the
    // letters that depend on the secret alone are taken.
    for shift in 0..3usize {
        let mut bytes = vec![0u8; shift];
        bytes.extend_from_slice(secret.as_bytes());
        let from = (shift * 8).div_ceil(6);
        let to = bytes.len() * 8 / 6;
        forms.push(STANDARD.encode(&bytes)[from..to].to_string());
        forms.push(URL_SAFE.encode(&bytes)[from..to].to_string());
    }
}

/// Without escape sequences and control characters; a carriage return starts a line.
fn plain_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => {
                if chars.next_if_eq(&'[').is_some() {
                    while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {}
                } else {
                    chars.next();
                }
            }
            '\r' if chars.peek() == Some(&'\n') => {}
            '\r' => out.push('\n'),
            c if c.is_control() && c != '\n' && c != '\t' => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_values_are_written_the_way_compose_reads_them() {
        // Each checked with `docker compose config`.
        assert_eq!(env_line("A", "plain $HOME `x` \"q\" #c").unwrap(), "A='plain $HOME `x` \"q\" #c'\n");
        assert_eq!(env_line("A", r#"it's $1 "q" \n"#).unwrap(), "A=\"it's \\$1 \\\"q\\\" \\\\n\"\n");
        assert_eq!(env_line("A", "").unwrap(), "A=''\n");
        for bad in ["ends\\", "two\nlines"] {
            let message = env_line("A", bad).unwrap_err();
            assert!(message.contains('A') && !message.contains(bad));
        }
    }

    #[test]
    fn secrets_are_hidden_however_they_are_printed() {
        let secret = "p@ss/w+rd'9\"x";
        let redactor = Redactor::new([secret, "-----BEGIN KEY-----\nline-one-abc\n-----END KEY-----"].into_iter());
        let base = |prefix: &str| STANDARD.encode(format!("{prefix}{secret}:tail"));
        for printed in [
            secret.to_string(),
            format!("X={}", shell_quote(secret)),
            serde_json::to_string(secret).unwrap(),
            utf8_percent_encode(secret, NON_ALPHANUMERIC).to_string(),
            base(""),
            base("u"),
            base("us"),
            base("user:"),
            "\u{1b}[31mp@ss/\u{1b}[0mw+rd'9\"x".into(),
            "key: line-one-abc".into(),
            "-----BEGIN KEY-----\\nline-one-abc\\n-----END KEY-----".into(),
        ] {
            let shown = redactor.clean(printed.as_bytes());
            assert!(shown.contains(HIDDEN), "{printed} -> {shown}");
        }
        assert_eq!(redactor.clean(b"pulling image\r50%\r\ndone"), "pulling image\n50%\ndone");
    }

    #[test]
    fn a_secret_cut_between_two_pieces_is_hidden() {
        let mut redactor = Redactor::new(["top-secret-value"].into_iter());
        let mut shown = redactor.push(b"one\ntwo top-sec");
        assert_eq!(shown, "one\n");
        shown += &redactor.push(b"ret-value three");
        shown += &redactor.finish();
        assert_eq!(shown, "one\ntwo [secret] three");
        // Also in a line that never ends.
        let mut endless = vec![b'x'; 256 * 1024 - 4];
        endless.extend_from_slice(b"top-secret");
        let mut shown = redactor.push(&endless);
        shown += &redactor.push(b"-value");
        shown += &redactor.finish();
        assert!(shown.ends_with("x[secret]"), "{}", &shown[shown.len() - 40..]);
    }
}
