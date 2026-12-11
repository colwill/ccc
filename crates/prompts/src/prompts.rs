use anyhow::{Context, Result};
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

mod attribution;
mod claude;
mod collection;
mod copilot;
mod sources;
mod text;

pub use attribution::attribute;
pub use collection::{collect, Asks};
pub use sources::{claude_root, claude_slug, claude_transcripts, jsonl_files};
pub use text::said;

pub const SCHEMA: &str = "ccc-prompts/1";

// the ledger `--record` appends to, under `.ccc/`
pub const LEDGER_NAME: &str = "prompts.jsonl";

// tool calls that write source. anything else an agent does to a file - a
// `sed -i`, a heredoc - arrives through Bash, where the command is not
// statically parseable, and is covered by the temporal rung instead
const EDIT_TOOLS: &[&str] = &["Edit", "Write", "MultiEdit", "NotebookEdit"];

// prompt text kept per turn. long enough to recognise the request, short
// enough that a report full of them still fits an agent's context
const PROMPT_CAP: usize = 500;

// proposed/agreed text kept per edit
const EDIT_TEXT_CAP: usize = 2000;

// what an agent said kept per beat - a message, not an essay
const BEAT_CAP: usize = 1200;

// current state - read alongside a pinned edit
const MAX_AGREED_LINES: usize = 60;

// how far after a request a file write may still be credited to it. beyond
// this the request is simply not the explanation, and saying so is the point
const MAX_TEMPORAL_GAP_SECS: i64 = 4 * 3600;

// guards the `parentUuid` walk against a malformed or cyclic transcript
const MAX_PARENT_HOPS: usize = 1000;

#[derive(Debug, Default, Clone)]
pub struct PromptsOptions {
    // base ref to diff against; None resolves the same way `changes` does
    pub base: Option<String>,
    // include uncommitted edits and untracked files
    pub worktree: bool,
    // restrict to one agent: `claude` or `copilot`; None reads both
    pub agent: Option<String>,
    // only turns from the last N days
    pub since_days: Option<u64>,
    // append the collected turns to `.ccc/prompts.jsonl`
    pub record: bool,
    // restrict to exactly one session id
    pub session: Option<String>,
    // self-reported model name
    pub model: Option<String>,
}

impl PromptsOptions {
    // filters a person typed that cannot mean anything - an agent ccc does not read, a model with no session
    pub fn check(&self) -> anyhow::Result<()> {
        if let Some(a) = self.agent.as_deref().filter(|a| !matches!(*a, "claude" | "copilot")) {
            anyhow::bail!("--agent wants `claude` or `copilot`, got '{a}'");
        }
        if self.model.is_some() && self.session.is_none() {
            anyhow::bail!("--model only takes effect paired with --session");
        }
        Ok(())
    }
}

// one file an agent wrote in service of a request
#[derive(Debug, Clone, Serialize)]
pub struct TurnEdit {
    // repo-relative where the write landed inside the project, absolute
    // otherwise; a turn may well touch files outside this checkout
    pub path: String,
    // Edit | Write | MultiEdit | NotebookEdit
    pub tool: String,
    // a distinctive line of what was written, used to find the edit again in
    // the file as it stands today
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anchor: Option<String>,
    // what the tool actually wrote
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proposed: Option<String>,
}

// one request sent to a model, and the edits it produced
#[derive(Debug, Clone, Serialize)]
pub struct Turn {
    // `<agent>:<session>:<uuid>`, stable across runs so a report can be diffed
    pub id: String,
    // claude | copilot
    pub agent: String,
    pub session: String,
    // the model that answered
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    // RFC3339, when the request was sent
    pub ts: String,
    // git branch recorded at the time, where the source knows it
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    // the request itself
    pub prompt: String,
    // the files it wrote; empty is meaningful - a question that changed
    // nothing is still an answer
    pub edits: Vec<TurnEdit>,
    // every changeset its calls to ccc's edit tools named - staged, applied or
    // dropped - so a step on the visualiser's timeline finds the ask behind it
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub changesets: Vec<String>,
    // epoch seconds, not serialised: ordering and windowing only
    #[serde(skip)]
    pub epoch: i64,
    // what the agent said as it worked, each with the calls it made next - the visualiser's story of the ask
    #[serde(skip)]
    pub beats: Vec<Beat>,
    // The harness sent it, not a person: the summary a compacted conversation goes on from, or a background
    // task's report. The work after it carries on the request before it. Not serialised.
    #[serde(skip)]
    pub resumes: bool,
}

// one thing an agent said as it worked, and the tool calls it made before it spoke again
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Beat {
    // what it said, as plain prose
    pub text: String,
    // when it said it, epoch milliseconds
    pub at: u64,
    // the tool calls it made next
    pub calls: Vec<String>,
    // the changesets those calls named
    pub changesets: Vec<String>,
    // the files those calls wrote that are still written - each with the reason the call gave for it
    pub wrote: Vec<Wrote>,
}

// one file a beat's calls wrote, and why: the `intent` a ccc edit gives each change; an editor's own write gives none
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Wrote {
    pub path: String,
    pub why: Option<String>,
}

// the beat of its ask a step came in - its own call's, else the latest naming its changeset by then, else the one being spoken
pub fn beat_at(at: u64, changeset: Option<&str>, call: Option<&str>, t: &Turn) -> Option<usize> {
    if let Some(i) = call.and_then(|c| t.beats.iter().position(|b| b.calls.iter().any(|x| x == c))) {
        return Some(i);
    }
    if let Some(c) = changeset {
        let naming: Vec<usize> = (0..t.beats.len()).filter(|&i| t.beats[i].changesets.iter().any(|x| x == c)).collect();
        if let Some(&i) = naming.iter().rev().find(|&&i| t.beats[i].at <= at).or(naming.first()) {
            return Some(i);
        }
    }
    t.beats.iter().rposition(|b| b.at <= at).or((!t.beats.is_empty()).then_some(0))
}

// every turn by the changesets its calls named
pub fn by_changeset(turns: &[Turn]) -> BTreeMap<&str, Vec<&Turn>> {
    let mut named: BTreeMap<&str, Vec<&Turn>> = BTreeMap::new();
    for t in turns {
        for c in &t.changesets {
            named.entry(c.as_str()).or_default().push(t);
        }
    }
    named
}

// The ask a step answers: the latest whose calls named its changeset, or for a look the last before it,
// in its own session where it names one. A change made by hand answers none.
pub fn ask_of<'t>(
    human: bool,
    changeset: Option<&str>,
    session: Option<&str>,
    at_ms: u64,
    turns: &'t [Turn],
    named: &BTreeMap<&str, Vec<&'t Turn>>,
) -> Option<&'t Turn> {
    // a transcript's clock and the server's can sit a moment apart - a look
    // read from the transcript, which names its session, keeps the transcript's own
    let lead = if session.is_some() { 0 } else { 5000 };
    let made_before = |t: &&Turn| t.epoch * 1000 <= at_ms as i64 + lead;
    match (human, changeset) {
        (true, _) => None,
        (_, Some(c)) => named.get(c).and_then(|ts| ts.iter().rev().find(|t| made_before(t)).or(ts.first()).copied()),
        (_, None) => {
            let latest = |s: Option<&str>| turns.iter().filter(made_before).filter(|t| s.map_or(true, |s| t.session == s)).max_by_key(|t| t.epoch);
            session.and_then(|s| latest(Some(s))).or_else(|| latest(None))
        }
    }
}

// an ask as the visualiser tells its story - the request, the agent's plan, each beat of what it said, and its last word
pub fn ask_json(t: &Turn) -> serde_json::Value {
    serde_json::json!({
        "id": t.id,
        "agent": t.agent,
        "session": t.session,
        "at": t.epoch * 1000,
        "prompt": t.prompt,
        "model": t.model,
        "plan": t.plan(),
        "outcome": t.outcome(),
        "beats": t.beats.iter().map(|b| serde_json::json!({"text": b.text, "at": b.at})).collect::<Vec<_>>(),
    })
}

// what a branch adds that looks like a credential, as the warning a summary opens with - nothing when there is none
pub fn md_secrets(findings: &[Value]) -> String {
    if findings.is_empty() {
        return String::new();
    }
    let text = |s: &Value, k: &str| s.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let mut out = format!(
        "\n## WARNING: {} line(s) this branch adds look like a secret\ntake each out before it is pushed - once in git history it has to be rotated\n",
        findings.len()
    );
    for s in findings {
        out.push_str(&format!(
            "{}:{} {} {}{}\n",
            text(s, "file"),
            s.get("line").and_then(|x| x.as_i64()).unwrap_or(0),
            text(s, "what"),
            text(s, "evidence"),
            if s.get("uncommitted").and_then(|x| x.as_bool()).unwrap_or(false) { " - not committed yet" } else { "" },
        ));
    }
    out
}

impl Turn {
    // what the agent said it would do, before its first call
    pub fn plan(&self) -> Option<&str> {
        self.beats.first().filter(|b| !b.calls.is_empty()).map(|b| b.text.as_str()).filter(|t| !t.is_empty())
    }

    // its last word, said once its calls were done
    pub fn outcome(&self) -> Option<&str> {
        self.beats.last().filter(|b| b.calls.is_empty()).map(|b| b.text.as_str()).filter(|t| !t.is_empty())
    }
}

// a change, and the request that produced it
#[derive(Debug, Clone, Serialize)]
pub struct PromptRef {
    // Turn.id
    pub turn: String,
    pub agent: String,
    pub ts: String,
    pub prompt: String,
    // content-match | tool-edit | temporal, weakest last
    pub evidence: String,
    // the changed range this reference was pinned to. Absent means the
    // reference covers the whole file, which is all `tool-edit` and `temporal`
    // can honestly claim
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lines: Option<[usize; 2]>,
    // only for `content-match`, where a span is known
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proposed: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agreed: Option<String>,
}

impl PromptRef {
    // does this reference cover a span, given that a file-wide one covers all
    // ccc:skip
    pub fn covers(&self, start: usize, end: usize) -> bool {
        match self.lines {
            None => true,
            Some([s, e]) => s <= end && start <= e,
        }
    }

    // rank of the evidence that produced it, strongest first
    // ccc:skip
    fn rank(&self) -> u8 {
        match self.evidence.as_str() {
            "content-match" => 0,
            "tool-edit" => 1,
            _ => 2,
        }
    }
}

// what the attribution pass concluded
#[derive(Debug, Default, Clone)]
pub struct Attribution {
    // repo-relative path -> the requests that produced its changes
    pub by_file: BTreeMap<String, Vec<PromptRef>>,
    // changed files no request claims: written by hand, or by an agent whose
    // record ccc cannot read
    pub unattributed: Vec<String>,
}

#[derive(Debug, Serialize, Clone, Copy)]
pub struct PromptsCounts {
    pub turns: usize,
    pub edits: usize,
    pub attributed_files: usize,
    pub unattributed_files: usize,
    pub claude_turns: usize,
    pub copilot_turns: usize,
}

#[derive(Debug, Serialize)]
pub struct PromptsReport {
    pub schema: &'static str,
    pub root: String,
    pub base: String,
    pub turns: Vec<Turn>,
    // repo-relative path -> the requests behind its changes
    pub attributed: BTreeMap<String, Vec<PromptRef>>,
    pub unattributed: Vec<String>,
    // agent records ccc looked for and could not read, so an empty report is
    // distinguishable from a missing one
    pub sources: Vec<SourceStatus>,
    pub counts: PromptsCounts,
    // what the branch adds that looks like a credential - a pr summary says it first
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub secrets: Vec<crate::secrets::Finding>,
}

#[derive(Debug, Serialize, Clone)]
pub struct SourceStatus {
    pub agent: String,
    pub location: String,
    pub sessions: usize,
}

// Build the standalone report: collect the requests, diff the branch, and attribute.
// `changes` performs the same join at function granularity.
// ccc:skip
pub fn prompts(root: &Path, root_label: &str, opts: &PromptsOptions) -> Result<PromptsReport> {
    let (turns, sources) = collect(root, opts);
    let (base_label, hunks, times) = crate::diff::changed_line_times(root, opts.base.as_deref(), opts.worktree)?;
    let attribution = attribute(root, &turns, &hunks, &times);

    if opts.record {
        record(root, &turns).context("recording the prompt ledger")?;
    }

    let counts = PromptsCounts {
        turns: turns.len(),
        edits: turns.iter().map(|t| t.edits.len()).sum(),
        attributed_files: attribution.by_file.len(),
        unattributed_files: attribution.unattributed.len(),
        claude_turns: turns.iter().filter(|t| t.agent == "claude").count(),
        copilot_turns: turns.iter().filter(|t| t.agent == "copilot").count(),
    };
    Ok(PromptsReport {
        schema: SCHEMA,
        root: root_label.to_string(),
        base: base_label,
        turns,
        attributed: attribution.by_file,
        unattributed: attribution.unattributed,
        sources,
        counts,
        secrets: crate::secrets::branch(root, opts.base.as_deref(), opts.worktree).findings,
    })
}

// Append the collected requests to `.ccc/prompts.jsonl`, and keep git from committing them:
// prompt text is the user's own words, and `.ccc/` is a tracked directory in most projects
// ccc:skip
fn record(root: &Path, turns: &[Turn]) -> Result<()> {
    use std::io::Write;

    let dir = root.join(".ccc");
    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let ledger = dir.join(LEDGER_NAME);

    // only append what is not already there, so repeated runs stay idempotent
    let existing: BTreeSet<String> = fs::read_to_string(&ledger)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter_map(|v| v.get("id").and_then(|i| i.as_str()).map(str::to_string))
        .collect();

    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&ledger)
        .with_context(|| format!("opening {}", ledger.display()))?;
    for t in turns.iter().filter(|t| !existing.contains(&t.id)) {
        writeln!(f, "{}", serde_json::to_string(t)?)?;
    }
    ignore_ledger(root)
}

// ccc:skip
fn ignore_ledger(root: &Path) -> Result<()> {
    ignore_path(
        root,
        &format!("/.ccc/{LEDGER_NAME}"),
        "prompt text recorded by `ccc prompts --record`",
    )
}

use crate::git::ignore_path;

#[cfg(test)]
mod tests;
