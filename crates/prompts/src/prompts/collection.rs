use super::claude::parse_claude_with;
use super::copilot::parse_copilot;
use super::sources::{claude_root, claude_slug, claude_transcripts, copilot_sessions};
use super::{PromptsOptions, SourceStatus, Turn};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

// collection
// every request made against this project, oldest first
// ccc:skip
pub fn collect(root: &Path, opts: &PromptsOptions) -> (Vec<Turn>, Vec<SourceStatus>) {
    let want = |a: &str| opts.agent.as_deref().is_none_or(|w| w == a);
    let mut turns = Vec::new();
    let mut sources = Vec::new();

    if want("claude") {
        let (files, location) = claude_transcripts(root);
        sources.push(SourceStatus {
            agent: "claude".into(),
            location,
            sessions: files.len(),
        });
        let ledger = crate::ledger::ledger(root);
        for f in files {
            turns.extend(parse_claude_with(&f, root, &ledger));
        }
    }
    if want("copilot") {
        let (files, location) = copilot_sessions(root);
        sources.push(SourceStatus {
            agent: "copilot".into(),
            location,
            sessions: files.len(),
        });
        for f in files {
            turns.extend(parse_copilot(&f));
        }
    }

    if let Some(days) = opts.since_days {
        let cutoff = chrono::Utc::now().timestamp() - (days as i64) * 86_400;
        turns.retain(|t| t.epoch >= cutoff);
    }
    apply_session(&mut turns, opts);
    turns.sort_by(|a, b| (a.epoch, &a.id).cmp(&(b.epoch, &b.id)));
    turns.dedup_by(|a, b| a.id == b.id);
    (turns, sources)
}

// narrow to the caller's own session
pub(super) fn apply_session(turns: &mut Vec<Turn>, opts: &PromptsOptions) {
    let Some(session) = opts.session.as_deref() else {
        return;
    };
    turns.retain(|t| t.session == session);
    if let Some(model) = opts.model.as_deref() {
        for t in turns.iter_mut() {
            if t.model.is_none() {
                t.model = Some(model.to_string());
            }
        }
    }
}

// where agents' records are looked for again - finding them walks VS Code's storage
const ASK_SOURCES_EVERY: std::time::Duration = std::time::Duration::from_secs(30);
// and again for a project claude keeps no directory of its own for, where
// finding its sessions means opening every other project's
const ASK_SOURCES_SLOW: std::time::Duration = std::time::Duration::from_secs(600);

// One stamp per record: when it was last written, and how long it was.
type Stamp = (Option<std::time::SystemTime>, u64);

// The requests made in this project, kept per transcript and read again only
// once that transcript changes - the visualiser asks often, and one session's
// transcript runs to megabytes.
#[derive(Default)]
pub struct Asks {
    // the records found, claude's marked true, and when they were looked for
    sources: Option<(std::time::Instant, Vec<(PathBuf, bool)>)>,
    read: BTreeMap<PathBuf, (Stamp, Vec<Turn>)>,
}

impl Asks {
    // every request made since `since` (epoch seconds), oldest first
    pub fn since(&mut self, root: &Path, since: i64) -> Vec<Turn> {
        let quick = claude_root().is_some_and(|b| b.join(claude_slug(root)).is_dir());
        let every = if quick { ASK_SOURCES_EVERY } else { ASK_SOURCES_SLOW };
        let stale = self.sources.as_ref().is_none_or(|(at, _)| at.elapsed() > every);
        if stale {
            let mut found: Vec<(PathBuf, bool)> = claude_transcripts(root).0.into_iter().map(|f| (f, true)).collect();
            found.extend(copilot_sessions(root).0.into_iter().map(|f| (f, false)));
            self.sources = Some((std::time::Instant::now(), found));
        }
        let sources = self.sources.as_ref().map(|(_, s)| s.clone()).unwrap_or_default();
        // edits are not wanted here, so no ledger is read for them
        let ledger = BTreeMap::new();
        let mut out = Vec::new();
        let mut live = BTreeSet::new();
        for (f, claude) in sources {
            let Ok(md) = fs::metadata(&f) else {
                continue;
            };
            let modified = md.modified().ok();
            // a record last written before the window holds nothing inside it
            let secs = modified
                .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64);
            if secs.is_some_and(|s| s < since) {
                continue;
            }
            let stamp = (modified, md.len());
            if self.read.get(&f).is_none_or(|(s, _)| *s != stamp) {
                let turns = if claude { parse_claude_with(&f, root, &ledger) } else { parse_copilot(&f) };
                self.read.insert(f.clone(), (stamp, turns));
            }
            if let Some((_, turns)) = self.read.get(&f) {
                out.extend(turns.iter().filter(|t| t.epoch >= since).cloned());
            }
            live.insert(f);
        }
        self.read.retain(|f, _| live.contains(f));
        out.sort_by(|a, b| (a.epoch, &a.id).cmp(&(b.epoch, &b.id)));
        out.dedup_by(|a, b| a.id == b.id);
        out
    }
}
