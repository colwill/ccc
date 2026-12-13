use super::{branch_of, git, remote_for};
use serde::Serialize;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

// what `.ccc/map.json` says to allow a public remote
pub const ALLOW_PUBLIC: &str = r#""replays": { "allow_public_remote": true }"#;

// hosting services where a repository readable without signing in is readable by anyone on the internet
const PUBLIC_HOSTS: &[&str] = &[
    "github.com", "gitlab.com", "bitbucket.org", "codeberg.org", "gitee.com", "dev.azure.com", "sourceforge.net",
];

// how far a replay pushed to a remote would travel
#[derive(Debug, Clone, Serialize)]
pub struct Exposure {
    pub remote: String,
    // its address, any credentials in it left out
    pub url: String,
    pub host: String,
    // readable without signing in - none when that could not be told
    pub public: Option<bool>,
    // a hosting service, where public means anyone on the internet
    pub public_host: bool,
    // `.ccc/map.json` allows replays to a remote anyone can read
    pub allowed: bool,
    // `.ccc/map.json` encrypts replays to a runccc team's key, so only the team opens one wherever it goes
    pub sealed: bool,
}

impl Exposure {
    // may a replay - prompts and code - go to this remote: one that needs a sign-in, that map.json
    // explicitly allows, or any remote at all once replays are encrypted to the team
    pub fn shareable(&self) -> bool {
        self.sealed || self.public != Some(true) || self.allowed
    }

    // why a replay stays on this machine, when it does
    pub fn withheld(&self) -> Option<String> {
        if self.shareable() {
            return None;
        }
        let why = format!(
            "{} ({}) can be read without signing in, so the replay stays on this machine - it carries your prompts and the code each step touched",
            self.remote, self.url
        );
        Some(if self.public_host {
            format!("{why}. Make the repository private to share replays with your team - allowing it in .ccc/map.json ({ALLOW_PUBLIC}) would publish them to anyone")
        } else {
            format!(
                "{why}. If {} is your company's internal instance, where every repository is readable company-wide, allow it in .ccc/map.json: {ALLOW_PUBLIC}",
                self.host
            )
        })
    }
}

// How far a replay pushed to `remote` would travel - found by asking it,
// signed out, whether it answers. Nothing is sent but that question.
pub fn exposure(root: &Path, remote: &str) -> Option<Exposure> {
    let url = git(root, &["remote", "get-url", remote]).filter(|u| !u.is_empty())?;
    let (host, probe) = readable_url(&url);
    let lower = host.to_ascii_lowercase();
    let config = crate::config::ChangesConfig::load(root).ok();
    Some(Exposure {
        remote: remote.to_string(),
        url: without_userinfo(&url),
        public: probe.map_or(Some(false), |u| anonymous_read(&u)),
        public_host: PUBLIC_HOSTS.iter().any(|h| lower == *h || lower.ends_with(&format!(".{h}"))),
        host,
        allowed: config.as_ref().and_then(|c| c.replays.as_ref()).is_some_and(|r| r.allow_public_remote),
        sealed: config.as_ref().and_then(|c| c.replays.as_ref()).is_some_and(|r| r.encrypt.is_some()),
    })
}

// the remote this checkout's branch pushes to, and how far a replay would travel there
pub fn exposure_here(root: &Path) -> Option<Exposure> {
    let remote = branch_of(root).and_then(|b| remote_for(root, &b)).or_else(|| remote_for(root, ""))?;
    exposure(root, &remote)
}

// A remote's host, and the address a signed-out read is asked at: https for every network form
// (scp-like, ssh, git), none for a path on this machine, which nobody else reads.
pub(super) fn readable_url(url: &str) -> (String, Option<String>) {
    let (scheme, rest) = match url.split_once("://") {
        Some((s, r)) => (s.to_ascii_lowercase(), r),
        // scp-like `user@host:path`, never a local path such as `../remote.git` or `C:\x`
        None => match url.split_once(':') {
            Some((h, p)) if !h.contains('/') && h.len() > 1 && !p.starts_with('\\') => ("scp".to_string(), url),
            _ => return (String::new(), None),
        },
    };
    if scheme == "file" {
        return (String::new(), None);
    }
    let (authority, path) = if scheme == "scp" {
        let (h, p) = rest.split_once(':').unwrap_or((rest, ""));
        (h, p.trim_start_matches('/'))
    } else {
        rest.split_once('/').unwrap_or((rest, ""))
    };
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = host_port.split(':').next().unwrap_or(host_port).to_string();
    // an ssh port is not an https one - the web server answers on its own
    let at = if scheme == "https" || scheme == "http" { host_port.to_string() } else { host.clone() };
    let web = if scheme == "http" { "http" } else { "https" };
    (host, Some(format!("{web}://{at}/{path}")))
}

// an address with any `user:token@` taken out, for saying aloud
pub(super) fn without_userinfo(url: &str) -> String {
    match url.split_once("://") {
        Some((scheme, rest)) => {
            let (authority, path) = rest.split_once('/').map_or((rest, ""), |(a, p)| (a, p));
            let host = authority.rsplit('@').next().unwrap_or(authority);
            if path.is_empty() { format!("{scheme}://{host}") } else { format!("{scheme}://{host}/{path}") }
        }
        None => url.to_string(),
    }
}

// Does `url` answer a signed-out read? Every git sign-in is stripped, so a private repository says no
// rather than borrowing the user's login; none when it does not answer in time, or says something else.
fn anonymous_read(url: &str) -> Option<bool> {
    let mut child = Command::new("git")
        .args(["-c", "credential.helper=", "-c", "core.askPass=", "-c", "http.extraHeader="])
        .args(["ls-remote", url, "HEAD"])
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_ASKPASS")
        .env_remove("SSH_ASKPASS")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Some(true),
            Ok(Some(_)) => {
                let mut said = String::new();
                if let Some(mut e) = child.stderr.take() {
                    let _ = e.read_to_string(&mut said);
                }
                let said = said.to_ascii_lowercase();
                let refused = ["authentication", "could not read username", "terminal prompts disabled", "401", "403", "not found", "permission denied", "access denied"];
                return refused.iter().any(|s| said.contains(s)).then_some(false);
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}
