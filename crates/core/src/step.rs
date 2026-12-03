use serde::{Deserialize, Serialize};

// what a step can be: staged, applied, reverted or discarded through the edit tools - or
// edited, a change made by hand that the server found on disk
pub const STATUSES: &[&str] = &["staged", "applied", "reverted", "discarded", "edited"];

// a status as the one `STATUSES` holds
pub fn status(s: &str) -> Option<&'static str> {
    STATUSES.iter().copied().find(|k| *k == s)
}

// One step - staged, applied, reverted or discarded - with every file it touches and that
// file's text on each side, so the visualiser can show the change as it happens and replay it.
#[derive(Debug, Clone, Serialize)]
pub struct Activity {
    pub changeset: String,
    pub status: &'static str,
    pub ops: Vec<String>,
    pub files: Vec<FileText>,
    // why, as the agent put it when staging - a line per call that said
    pub intent: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileText {
    pub path: String,
    // none - the file did not exist before the step
    pub before: Option<String>,
    // none - the step removes the file
    pub after: Option<String>,
}

// a step as it is read, its status still a string
#[derive(Deserialize)]
struct Wire {
    changeset: String,
    status: String,
    ops: Vec<String>,
    files: Vec<FileText>,
    intent: Vec<String>,
}

impl<'de> Deserialize<'de> for Activity {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Activity, D::Error> {
        let w = Wire::deserialize(d)?;
        let status = status(&w.status)
            .ok_or_else(|| serde::de::Error::custom(format!("'{}' is not a step status - one of {}", w.status, STATUSES.join(", "))))?;
        Ok(Activity { changeset: w.changeset, status, ops: w.ops, files: w.files, intent: w.intent })
    }
}

// A logged step that kept the texts it is drawn from, as git objects - a write, staged or made
// by hand. A discarded step is drawn already, as the step that staged it.
pub fn keeps_texts(v: &serde_json::Value) -> bool {
    matches!(v["status"].as_str(), Some("staged" | "applied" | "reverted" | "edited")) && v["texts"].as_array().is_some_and(|t| !t.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_crosses_as_json_and_an_unknown_status_does_not() {
        let step = Activity {
            changeset: "c1-x".into(),
            status: "applied",
            ops: vec!["edit_text a.rs".into()],
            files: vec![FileText { path: "a.rs".into(), before: None, after: Some("fn a() {}\n".into()) }],
            intent: vec!["add a".into()],
        };
        let back: Activity = serde_json::from_value(serde_json::to_value(&step).unwrap()).unwrap();
        assert_eq!(back.status, "applied");
        assert_eq!(back.files, step.files);
        let mut odd = serde_json::to_value(&step).unwrap();
        odd["status"] = "lost".into();
        assert!(serde_json::from_value::<Activity>(odd).is_err());
    }
}
