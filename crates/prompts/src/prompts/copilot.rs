use super::text::condense;
use super::Turn;
use serde_json::Value;
use std::fs;
use std::path::Path;

// VS Code stores a chat session as an initial snapshot plus a patch log: `kind:0` seeds the object,
// `kind:1` sets the value at a path, `kind:2` appends to the array at a path. Only `requests` matters here
pub(super) fn parse_copilot(path: &Path) -> Vec<Turn> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let session = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();

    let mut requests: Vec<Value> = Vec::new();
    for line in raw.lines().filter(|l| !l.trim().is_empty()) {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let kind = v.get("kind").and_then(|k| k.as_u64()).unwrap_or(u64::MAX);
        let key: Vec<&str> = v
            .get("k")
            .and_then(|k| k.as_array())
            .map(|a| a.iter().filter_map(|s| s.as_str()).collect())
            .unwrap_or_default();
        match kind {
            0 => {
                if let Some(rs) = v.get("v").and_then(|o| o.get("requests")).and_then(|r| r.as_array()) {
                    requests = rs.clone();
                }
            }
            1 if key == ["requests"] => {
                if let Some(rs) = v.get("v").and_then(|r| r.as_array()) {
                    requests = rs.clone();
                }
            }
            2 if key == ["requests"] => {
                if let Some(rs) = v.get("v").and_then(|r| r.as_array()) {
                    requests.extend(rs.iter().cloned());
                }
            }
            _ => {}
        }
    }

    requests
        .iter()
        .filter_map(|r| {
            let text = r.get("message")?.get("text")?.as_str()?;
            let prompt = condense(text);
            if prompt.is_empty() {
                return None;
            }
            let ms = r.get("timestamp").and_then(|t| t.as_i64()).unwrap_or(0);
            let ts = chrono::DateTime::from_timestamp_millis(ms)
                .map(|d| d.to_rfc3339())
                .unwrap_or_default();
            let id = r
                .get("requestId")
                .and_then(|i| i.as_str())
                .unwrap_or_default();
            Some(Turn {
                id: format!("copilot:{session}:{id}"),
                agent: "copilot".into(),
                session: session.clone(),
                // copilot has to be different
                model: None,
                ts,
                epoch: ms / 1000,
                branch: None,
                prompt,
                // copilot's log records the request and the rendered reply, not
                // the edit payload, so its changes can only be placed in time
                edits: Vec::new(),
                changesets: Vec::new(),
                beats: Vec::new(),
                resumes: false,
            })
        })
        .collect()
}
