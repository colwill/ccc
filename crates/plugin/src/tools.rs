use serde_json::{json, Value};

// what a staging call's `intent` asks for - its own reason, read aloud as the step's subtitle on the visualiser's replay
pub const INTENT_DOC: &str = "required - why THIS change, in one terse line specific to it (`retry the charge on timeout`), not the goal of the whole changeset; it is the subtitle a person watching the visualiser's replay reads and hears for this step";
// what a read tool's `why` asks for
pub const WHY_DOC: &str = "why you are looking, in one terse line (`find where the retry is set`) - shown on the visualiser's timeline so a person watching follows your reasoning (optional)";

// one tool as MCP lists it
pub fn tool(name: &str, desc: &str, props: Value, required: &[&str]) -> Value {
    json!({
        "name": name,
        "description": desc,
        "inputSchema": {
            "type": "object",
            "properties": props,
            "required": required,
        },
    })
}

// a tool's answer - markdown, and whether it is an error
pub fn answer(text: impl Into<String>, error: bool) -> Value {
    json!({ "text": text.into(), "error": error })
}
