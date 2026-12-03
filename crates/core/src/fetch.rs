use anyhow::{bail, Context, Result};
use std::process::Command;

const FETCH_TIMEOUT_SECS: u64 = 20;

// The body at `url`, refused past `max_bytes`. `auth` is `env:NAME`, the
// variable holding a bearer token for a private url.
pub fn fetch_limited(url: &str, auth: Option<&str>, max_bytes: u64) -> Result<String> {
    let token = match auth {
        Some(spec) => Some(read_auth(spec)?),
        None => None,
    };
    let mut cmd = Command::new("curl");
    cmd.args([
        "--silent",
        "--show-error",
        "--location",
        "--fail",
        "--max-time",
        &FETCH_TIMEOUT_SECS.to_string(),
        "--max-filesize",
        &max_bytes.to_string(),
    ]);
    if let Some(token) = &token {
        // via a header argument rather than the URL, so the token cannot end
        // up in a redirect, a proxy log or an error message
        cmd.arg("--header")
            .arg(format!("Authorization: Bearer {token}"));
    }
    cmd.arg(url);

    let output = cmd
        .output()
        .with_context(|| format!("running curl for {url} (is curl installed?)"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "fetching {url} failed ({}): {}",
            output.status,
            stderr.trim()
        );
    }
    String::from_utf8(output.stdout).with_context(|| format!("{url} returned invalid UTF-8"))
}

// The body at `url` written to `dest`, refused past `max_bytes` - for a file that is not text, such as
// a plugin `ccc add` fetches. `file://` urls work too, so a release can be tried from a local directory.
pub fn download(url: &str, dest: &std::path::Path, max_bytes: u64) -> Result<()> {
    let output = Command::new("curl")
        .args(["--silent", "--show-error", "--location", "--fail", "--retry", "2", "--max-filesize", &max_bytes.to_string(), "--output"])
        .arg(dest)
        .arg(url)
        .output()
        .with_context(|| format!("running curl for {url} (is curl installed?)"))?;
    if !output.status.success() {
        let _ = std::fs::remove_file(dest);
        bail!("fetching {url} failed ({}): {}", output.status, String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(())
}

// Only `env:NAME` is accepted: a literal token in a file that belongs in git
// is a mistake worth refusing rather than supporting.
fn read_auth(spec: &str) -> Result<String> {
    let Some(var) = spec.strip_prefix("env:") else {
        bail!("auth must be written `env:VARIABLE`, got '{spec}'");
    };
    let var = var.trim();
    std::env::var(var).with_context(|| format!("reading auth token from ${var}"))
}
