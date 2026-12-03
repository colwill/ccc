use crate::changes::manifests::manifest_identity;
use serde_json::Value;

// files that declare a project (some can be a workspace root instead)
const PROJECT_FILES: &[&str] = &[
    "go.mod", "Cargo.toml", "package.json", "pyproject.toml", "setup.py", "setup.cfg",
    "requirements.txt", "Pipfile", "pom.xml", "build.gradle", "build.gradle.kts",
];

// files that only tie projects together
const WORKSPACE_FILES: &[&str] = &[
    "go.work", "pnpm-workspace.yaml", "lerna.json", "nx.json", "turbo.json", "rush.json",
    "settings.gradle", "settings.gradle.kts",
];

#[derive(Debug, Default, Clone)]
pub(super) struct Manifest {
    // path relative to the root
    pub file: String,
    pub identity: Option<String>,
    // declares a project of its own, rather than only listing others
    pub project: bool,
    // why it reads as the root of a workspace
    pub workspace: Option<String>,
    // why what it builds is a program
    pub runs: Option<String>,
    // why what it builds is a server
    pub serves: Option<String>,
}

pub(super) fn is_manifest(name: &str) -> bool {
    PROJECT_FILES.contains(&name) || WORKSPACE_FILES.contains(&name) || is_dotnet(name)
}

fn is_dotnet(name: &str) -> bool {
    name.ends_with(".csproj") || name.ends_with(".fsproj")
}

// the language family a manifest's code is written in, where it names one
pub(super) fn family(name: &str) -> Option<&'static str> {
    Some(match name {
        "go.mod" | "go.work" => "go",
        "Cargo.toml" => "rust",
        "package.json" | "pnpm-workspace.yaml" | "lerna.json" | "nx.json" | "turbo.json"
        | "rush.json" => "js",
        "pyproject.toml" | "setup.py" | "setup.cfg" | "requirements.txt" | "Pipfile" => "python",
        n if is_dotnet(n) => "csharp",
        _ => return None,
    })
}

pub(super) fn read(rel: &str, name: &str, text: &str) -> Manifest {
    let mut m = Manifest { file: rel.to_string(), ..Manifest::default() };
    match name {
        "go.mod" => {
            m.identity = manifest_identity(name, text);
            m.project = true;
        }
        "go.work" => {
            let uses = go_work_uses(text);
            m.workspace = Some(format!("{rel} uses {uses} module(s)"));
        }
        "Cargo.toml" => {
            let headers = toml_headers(text);
            m.identity = manifest_identity(name, text);
            m.project = headers.iter().any(|h| h == "[package]");
            if headers.iter().any(|h| h == "[workspace]") {
                m.workspace = Some(format!("{rel} declares a [workspace]"));
            }
            if headers.iter().any(|h| h == "[[bin]]") {
                m.runs = Some(format!("{rel} declares a [[bin]]"));
            }
        }
        "package.json" => {
            let v: Value = serde_json::from_str(text).unwrap_or(Value::Null);
            m.identity = v.get("name").and_then(Value::as_str).map(str::to_string);
            let workspaces = v.get("workspaces").is_some();
            m.project = !workspaces;
            if workspaces {
                m.workspace = Some(format!("{rel} lists workspaces"));
            }
            if v.get("bin").is_some() {
                m.runs = Some(format!("{rel} declares \"bin\""));
            }
            if v.pointer("/scripts/start").is_some() {
                m.serves = Some(format!("{rel} has a \"start\" script"));
            }
        }
        "pyproject.toml" => {
            let headers = toml_headers(text);
            m.identity = toml_name(text, &["[project]", "[tool.poetry]"]);
            m.project = true;
            if headers.iter().any(|h| h == "[tool.uv.workspace]") {
                m.workspace = Some(format!("{rel} declares [tool.uv.workspace]"));
            }
            if headers.iter().any(|h| h == "[project.scripts]" || h == "[tool.poetry.scripts]") {
                m.runs = Some(format!("{rel} declares scripts"));
            }
        }
        "setup.cfg" => {
            m.identity = toml_name(text, &["[metadata]"]);
            m.project = true;
        }
        "setup.py" => {
            m.identity = setup_py_name(text);
            m.project = true;
        }
        "requirements.txt" | "Pipfile" | "build.gradle" | "build.gradle.kts" => {
            m.project = true;
            if name.starts_with("build.gradle") {
                if text.contains("org.springframework.boot") {
                    m.serves = Some(format!("{rel} applies Spring Boot"));
                } else if ["'application'", "\"application\"", "id(\"application\")"]
                    .iter()
                    .any(|p| text.contains(p))
                {
                    m.runs = Some(format!("{rel} applies the application plugin"));
                }
            }
        }
        "pom.xml" => {
            let own = strip_block(text, "parent");
            m.identity = xml_tag(&own, "artifactId").map(str::to_string);
            let aggregator = xml_tag(&own, "packaging") == Some("pom");
            m.project = !aggregator;
            if own.contains("<modules>") {
                m.workspace = Some(format!("{rel} lists <modules>"));
            }
            if text.contains("spring-boot") {
                m.serves = Some(format!("{rel} uses Spring Boot"));
            }
        }
        "settings.gradle" | "settings.gradle.kts" => {
            if text.lines().any(|l| l.trim_start().starts_with("include")) {
                m.workspace = Some(format!("{rel} includes projects"));
            }
        }
        n if is_dotnet(n) => {
            m.identity = n.rsplit_once('.').map(|(stem, _)| stem.to_string());
            m.project = true;
            if text.contains("Microsoft.NET.Sdk.Web") {
                m.serves = Some(format!("{rel} uses the web SDK"));
            } else if text.contains("<OutputType>Exe</OutputType>") {
                m.runs = Some(format!("{rel} builds an executable"));
            }
        }
        // pnpm-workspace.yaml, lerna.json, nx.json, turbo.json, rush.json
        _ => m.workspace = Some(format!("{rel} is present")),
    }
    m
}

// `use ./a` lines, and the lines of a `use ( ... )` block
fn go_work_uses(text: &str) -> usize {
    let mut n = 0;
    let mut in_block = false;
    for line in text.lines().map(str::trim) {
        if in_block {
            if line.starts_with(')') {
                in_block = false;
            } else if !line.is_empty() && !line.starts_with("//") {
                n += 1;
            }
        } else if let Some(rest) = line.strip_prefix("use") {
            let rest = rest.trim();
            if rest.starts_with('(') {
                in_block = true;
            } else if !rest.is_empty() {
                n += 1;
            }
        }
    }
    n
}

fn toml_headers(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| l.starts_with('['))
        .map(|l| l.split('#').next().unwrap_or(l).trim().to_string())
        .collect()
}

// `name = "x"` inside one of `sections` (an ini-style `name = x` too)
fn toml_name(text: &str, sections: &[&str]) -> Option<String> {
    let mut inside = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            inside = sections.contains(&line);
            continue;
        }
        if !inside {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        if key.trim() == "name" {
            let v = value.trim().trim_matches(['"', '\'']).trim();
            return (!v.is_empty()).then(|| v.to_string());
        }
    }
    None
}

// `name="x"` / `name = 'x'` in a `setup(...)` call
fn setup_py_name(text: &str) -> Option<String> {
    let mut from = 0;
    while let Some(at) = text[from..].find("name") {
        let at = from + at;
        from = at + 4;
        // a keyword of its own, not the tail of `__name__` or `filename`
        let word = text[..at]
            .chars()
            .next_back()
            .map_or(true, |c| !(c.is_alphanumeric() || c == '_'));
        let Some(rest) = text[from..].trim_start().strip_prefix('=') else { continue };
        let Some(quote) = rest.trim_start().chars().next().filter(|c| *c == '"' || *c == '\'') else {
            continue;
        };
        if !word {
            continue;
        }
        let body = &rest.trim_start()[1..];
        return body.find(quote).map(|end| body[..end].to_string());
    }
    None
}

// the text between the first `<tag>` and its `</tag>`
fn xml_tag<'a>(text: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let start = text.find(&open)? + open.len();
    let end = text[start..].find(&format!("</{tag}>"))?;
    Some(text[start..start + end].trim())
}

// `text` without its first `<tag>...</tag>` block: a pom's `<parent>` names
// another project's artifact, not this one's
fn strip_block(text: &str, tag: &str) -> String {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    match (text.find(&open), text.find(&close)) {
        (Some(s), Some(e)) if e > s => format!("{}{}", &text[..s], &text[e + close.len()..]),
        _ => text.to_string(),
    }
}
