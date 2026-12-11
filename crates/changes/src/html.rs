use anyhow::{Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::Value;
use std::path::Path;

// The report page: one file a person opens, with the report carried inside it. Its markup and its script
// stay files of their own so they read, diff and lint as what they are.
const TEMPLATE: &str = include_str!("../assets/changes.html");
const SCRIPT: &str = include_str!("../assets/changes.js");
// the runccc wordmark, white on clear, and the tab icon - inline, so the page is branded with no file beside it
const LOGO: &[u8] = include_bytes!("../../../ccc.png");
const FAVICON: &[u8] = include_bytes!("../assets/favicon.png");

// a JSON block that stays one inside a page: `<\/` is a legal JSON escape and defuses any `</script` in strings
fn inline_json(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "{}".into()).replace("</", "<\\/")
}

// render the single-file report page. `title` names the report (by
// convention the output file stem, e.g. `ccc-changes-rust`).
pub fn render_changes_html(report: &Value, title: &str) -> String {
    let json = inline_json(report);
    // the report goes in last, so nothing in it is ever read as a placeholder
    TEMPLATE
        .replace("__CCC_TITLE__", &esc(title))
        .replace("__CCC_LOGO__", &STANDARD.encode(LOGO))
        .replace("__CCC_FAVICON__", &STANDARD.encode(FAVICON))
        .replace("/*__CCC_CHANGES_JS__*/", &SCRIPT.replace("</script", "<\\/script"))
        .replace("__CCC_REPORT__", &json)
}

pub fn write_changes_html(path: &Path, report: &Value, title: &str) -> Result<()> {
    std::fs::write(path, render_changes_html(report, title))
        .with_context(|| format!("writing {}", path.display()))
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn embeds_report_and_title() {
        let report = json!({
            "schema": "ccc-changes/3",
            "services_to_test": ["api", "lib"],
            "counts": {"untested": 1},
        });
        let html = render_changes_html(&report, "ccc-changes-rust");
        assert!(html.contains("<title>ccc-changes-rust</title>"));
        // the embedded block parses back to the same report
        let start = html.find(r#"<script id="ccc-report" type="application/json">"#).unwrap();
        let rest = &html[start..];
        let open = rest.find('>').unwrap() + 1;
        let close = rest.find("</script>").unwrap();
        let parsed: Value = serde_json::from_str(&rest[open..close]).unwrap();
        assert_eq!(parsed, report);
        // stack of record: tailwind, and nothing that asks a server
        assert!(html.contains("cdn.tailwindcss.com"));
    }

    // every placeholder is filled - the script, the wordmark and the icon ride inside the page
    #[test]
    fn the_page_carries_its_script_and_brand_inline() {
        let html = render_changes_html(&json!({}), "t");
        assert!(!html.contains("__CCC_"), "a placeholder was left unfilled");
        assert!(html.contains("const R = JSON.parse"));
        assert!(html.contains(&format!("data:image/png;base64,{}", STANDARD.encode(LOGO))));
        assert!(html.contains(&format!("data:image/png;base64,{}", STANDARD.encode(FAVICON))));
    }

    // A function only test code naming no test reaches, or only a call that may reach another definition,
    // is not `tested` - and must not read as untested either: the page goes by the coverage label
    #[test]
    fn the_page_labels_coverage_by_the_report_s_label_not_tested_alone() {
        for label in ["direct", "reachable", "unattributed", "uncertain", "untested", "test"] {
            assert!(SCRIPT.contains(&format!("  {label}: '<span")), "no rendering for `{label}`");
        }
        assert!(SCRIPT.contains("${coverageOf(f)}") && !SCRIPT.contains("${f.tested ? "));
    }

    // The page renders service names
    #[test]
    fn every_template_labels_the_implicit_root_service() {
        assert!(SCRIPT.contains("const svcLabel"), "the page renders service names without svcLabel");
        // the un-labelled chip body: a service name escaped straight in
        assert!(!SCRIPT.contains("${esc(s)}</span>`;"), "the page has a chip that skips svcLabel");
    }

    // an arrow on the page is the brand's own glyph, never the font's `→`
    #[test]
    fn arrows_are_the_ccc_glyph() {
        for page in [TEMPLATE, SCRIPT] {
            assert!(!page.contains("&rarr;") && !page.contains('\u{2192}'), "a font arrow is back on the page");
        }
        assert!(SCRIPT.contains(r#"class="ccc-arrow""#) && TEMPLATE.contains(".ccc-arrow {"));
    }

    // the report is the whole page: nothing on it asks a running server
    #[test]
    fn the_page_asks_no_server() {
        let html = render_changes_html(&json!({}), "t");
        for live in ["htmx", "/fragment/", r#"id="live""#, "data-frag"] {
            assert!(!html.contains(live), "the page still carries `{live}`");
        }
    }

    // the page opens folded: the summary leads, and every section and fold waits for the reader to open it
    #[test]
    fn every_fold_starts_closed() {
        assert!(!TEMPLATE.contains("<details open"), "the template renders a fold open");
        assert!(!SCRIPT.contains("' open'") && !SCRIPT.contains("open: "), "the script renders a fold open");
    }

    // the fewest tests to run is a section of its own, read off the report's `minimal_tests`: a bar of how much
    // of the change they run, and what kind of test each one is
    #[test]
    fn the_page_shows_the_fewest_tests_to_run() {
        assert!(SCRIPT.contains("R.minimal_tests") && SCRIPT.contains("id: 'minimal'"));
        assert!(SCRIPT.contains(r#"role="progressbar""#) && SCRIPT.contains("t.kind"));
    }

    #[test]
    fn script_breakout_is_defused() {
        let report = json!({"root": "</script><script>alert(1)</script>"});
        let html = render_changes_html(&report, "t");
        // the raw close tag from the data must not appear inside the JSON block
        let start = html.find(r#"<script id="ccc-report""#).unwrap();
        let rest = &html[start..];
        let close = rest.find("</script>").unwrap();
        let block = &rest[..close];
        assert!(!block.contains("</script>"));
        assert!(block.contains(r"<\/script>"));
        // and it still round-trips
        let open = rest.find('>').unwrap() + 1;
        let parsed: Value = serde_json::from_str(&rest[open..close]).unwrap();
        assert_eq!(parsed["root"], "</script><script>alert(1)</script>");
    }
}
