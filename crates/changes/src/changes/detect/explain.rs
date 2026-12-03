use super::{Plan, Unit};
use std::collections::BTreeMap;
use std::fmt::Write;

impl Plan {
    // every decision, then the map they add up to
    pub fn text(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "{}", self.layout_line());
        for r in &self.layout.reasons {
            let _ = writeln!(out, "  - {r}");
        }
        let _ = writeln!(out, "languages: {}", languages(&self.languages));
        let _ = writeln!(out, "\nservices ({}):", self.services.len());
        for u in &self.services {
            let _ = writeln!(out, "  {}", unit_line(u));
            if !u.languages.is_empty() {
                let _ = writeln!(out, "    {}", languages(&u.languages));
            }
            for w in &u.why {
                let _ = writeln!(out, "    - {w}");
            }
        }
        if !self.left_out.is_empty() {
            let _ = writeln!(out, "\nleft out:");
            for l in &self.left_out {
                let _ = writeln!(out, "  - {l}");
            }
        }
        out.push_str(&self.relatives_text());
        let _ = write!(out, "\n.ccc/map.json:\n{}", self.map_json());
        out
    }

    // one line per service, for after the map is written
    pub fn summary(&self) -> String {
        let mut out = format!("{}, {} service(s):\n", self.layout_line(), self.services.len());
        for u in &self.services {
            let _ = writeln!(out, "  {}", unit_line(u));
        }
        out.push_str(&self.relatives_text());
        out
    }

    fn layout_line(&self) -> String {
        let shape = if self.layout.monorepo { "several projects" } else { "one project" };
        format!("layout: {shape} ({} confidence)", self.layout.confidence)
    }

    fn relatives_text(&self) -> String {
        if self.relatives.is_empty() {
            return String::new();
        }
        let mut out = String::from(
            "\nrelatives to consider - not written; add the ones that are real dependencies:\n",
        );
        for r in &self.relatives {
            let _ = writeln!(out, "  {} -> {}: {}", r.from, r.to, r.why);
        }
        let block = serde_json::json!({ "relatives": self.relatives_map() });
        let _ = writeln!(out, "  {}", serde_json::to_string(&block).unwrap_or_default());
        out
    }
}

fn unit_line(u: &Unit) -> String {
    format!("{} [{}]: {}", u.name, u.kind.label(), u.patterns.join(", "))
}

// `go 9, typescript 2`, most files first
fn languages(counts: &BTreeMap<String, usize>) -> String {
    if counts.is_empty() {
        return "no source ccc reads".to_string();
    }
    let mut v: Vec<(&String, &usize)> = counts.iter().collect();
    v.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    v.iter().map(|(l, n)| format!("{l} {n}")).collect::<Vec<_>>().join(", ")
}
