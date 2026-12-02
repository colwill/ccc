#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct Service {
    pub name: String,
    // build context, relative to the compose file's directory
    pub context: Option<String>,
    // the Dockerfile, relative to the context
    pub dockerfile: Option<String>,
    // (other service or host, how this service names it)
    pub needs: Vec<(String, String)>,
}

impl Service {
    // the directory, relative to the root, holding the code this service is built from - the Dockerfile's
    // own when one is named, since `.` with `dockerfile: services/billing/Dockerfile` builds only billing
    pub(super) fn code_dir(&self, compose_dir: &str) -> Option<String> {
        let context = self.context.as_deref()?;
        let base = join(compose_dir, context)?;
        match self.dockerfile.as_deref() {
            Some(df) => {
                let file = join(&base, df)?;
                Some(file.rsplit_once('/').map(|(d, _)| d.to_string()).unwrap_or_default())
            }
            None => Some(base),
        }
    }
}

// every service in a compose file's `services:` block
pub(super) fn parse(text: &str) -> Vec<Service> {
    let lines: Vec<(usize, &str)> = text
        .lines()
        .filter_map(|l| {
            let body = l.trim();
            (!body.is_empty() && !body.starts_with('#'))
                .then(|| (l.len() - l.trim_start().len(), body))
        })
        .collect();
    let Some(start) = lines.iter().position(|(n, l)| *n == 0 && *l == "services:") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut i = start + 1;
    let Some(&(svc_indent, _)) = lines.get(i).filter(|(n, _)| *n > 0) else { return out };
    while i < lines.len() && lines[i].0 > 0 {
        let (indent, line) = lines[i];
        i += 1;
        let Some(name) = line.strip_suffix(':').filter(|_| indent == svc_indent) else { continue };
        let body_start = i;
        while i < lines.len() && lines[i].0 > svc_indent {
            i += 1;
        }
        let mut svc = Service { name: unquote(name), ..Service::default() };
        read_service(&lines[body_start..i], &mut svc);
        out.push(svc);
    }
    out
}

fn read_service(body: &[(usize, &str)], svc: &mut Service) {
    let Some(&(key_indent, _)) = body.first() else { return };
    let mut j = 0;
    while j < body.len() {
        let (indent, line) = body[j];
        j += 1;
        if indent != key_indent {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else { continue };
        let value = value.trim();
        let start = j;
        while j < body.len() && body[j].0 > key_indent {
            j += 1;
        }
        let block = &body[start..j];
        match key.trim() {
            "build" if !value.is_empty() => svc.context = Some(unquote(value)),
            "build" => {
                for (_, l) in block {
                    let Some((k, v)) = l.split_once(':') else { continue };
                    match k.trim() {
                        "context" => svc.context = Some(unquote(v.trim())),
                        "dockerfile" => svc.dockerfile = Some(unquote(v.trim())),
                        _ => {}
                    }
                }
            }
            key @ ("depends_on" | "links") => {
                for item in items(value, block) {
                    // `links: - db:database` names `db`
                    let target = item.split(':').next().unwrap_or(&item).trim().to_string();
                    let why = format!("`{}` {key} `{target}`", svc.name);
                    svc.needs.push((target, why));
                }
            }
            "environment" => {
                for (k, v) in env(value, block) {
                    if let Some(host) = address_host(&v) {
                        let why = format!("`{}` sets {k}={v}", svc.name);
                        svc.needs.push((host, why));
                    }
                }
            }
            _ => {}
        }
    }
}

// a list written `[a, b]`, as `- a` lines, or as the keys of a map
// (`depends_on: {db: {condition: ...}}` in block form)
fn items(value: &str, block: &[(usize, &str)]) -> Vec<String> {
    if let Some(flow) = value.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
        return flow.split(',').map(unquote).filter(|s| !s.is_empty()).collect();
    }
    let Some(&(first, _)) = block.first() else { return Vec::new() };
    block
        .iter()
        .filter(|(n, _)| *n == first)
        .filter_map(|(_, l)| match l.strip_prefix("- ") {
            Some(item) => Some(unquote(item)),
            None => l.strip_suffix(':').map(unquote),
        })
        .filter(|s| !s.is_empty())
        .collect()
}

// `- KEY=value` lines or `KEY: value` lines
fn env(value: &str, block: &[(usize, &str)]) -> Vec<(String, String)> {
    if !value.is_empty() {
        return Vec::new();
    }
    block
        .iter()
        .filter_map(|(_, l)| {
            let l = l.strip_prefix("- ").unwrap_or(l);
            let l = unquote(l);
            let (k, v) = l.split_once('=').or_else(|| l.split_once(": "))?;
            Some((k.trim().to_string(), unquote(v.trim())))
        })
        .collect()
}

// the host an address names: `http://billing:8080/x` and `billing:50051` both name `billing`.
// Without a scheme only `host:port` counts, so `LOG_LEVEL=debug` names nothing.
fn address_host(value: &str) -> Option<String> {
    let (rest, schemed) = match value.split_once("://") {
        Some((_, rest)) => (rest, true),
        None => (value, false),
    };
    let rest = rest.rsplit_once('@').map(|(_, r)| r).unwrap_or(rest);
    let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.'))
        .unwrap_or(rest.len());
    let (host, after) = rest.split_at(end);
    if host.is_empty() {
        return None;
    }
    let port = after
        .strip_prefix(':')
        .is_some_and(|p| p.starts_with(|c: char| c.is_ascii_digit()));
    (schemed || port).then(|| host.to_string())
}

fn unquote(s: &str) -> String {
    s.trim().trim_matches(['"', '\'']).trim().to_string()
}

// `rel` resolved against `dir`, both relative to the root; None when it climbs
// out of the root
fn join(dir: &str, rel: &str) -> Option<String> {
    let mut parts: Vec<&str> = dir.split('/').filter(|p| !p.is_empty()).collect();
    for seg in rel.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s),
        }
    }
    Some(parts.join("/"))
}
