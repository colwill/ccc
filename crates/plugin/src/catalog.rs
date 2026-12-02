pub struct Entry {
    pub name: &'static str,
    // the `ccc` commands it adds
    pub commands: &'static [&'static str],
    // what it adds, for a person choosing
    pub what: &'static str,
}

pub const PLUGINS: &[Entry] = &[
    Entry { name: "server", commands: &["run"], what: "the map served to agents over MCP and REST" },
    Entry { name: "edit", commands: &[], what: "the edit_* tools `ccc run` gives agents - ccc as the only writer" },
    Entry { name: "vis", commands: &[], what: "the architecture visualiser and its edit timeline, at /vis on `ccc run`" },
    Entry { name: "agents", commands: &["pr-summary", "violations"], what: "agents read from their transcripts - PR summaries, rule violations - and the gated `search` tool" },
    Entry {
        name: "replay",
        commands: &["replay", "voice", "login", "logout", "whoami", "hook"],
        what: "replays of agent sessions kept beside each branch, their narration, and the runccc key service",
    },
];

// the release plugin that adds `command`
pub fn for_command(command: &str) -> Option<&'static Entry> {
    PLUGINS.iter().find(|p| p.commands.contains(&command))
}

pub fn named(name: &str) -> Option<&'static Entry> {
    PLUGINS.iter().find(|p| p.name == name)
}

// a line for `ccc --help`: the commands plugins add, by plugin
pub fn help() -> String {
    let mut out = String::from("Plugins add more - `ccc add <plugin>`, and `ccc plugins` lists what is added:\n");
    for p in PLUGINS {
        let adds = if p.commands.is_empty() { String::new() } else { format!(" (ccc {})", p.commands.join(", ccc ")) };
        out.push_str(&format!("  {:<8} {}{adds}\n", p.name, p.what));
    }
    out
}
