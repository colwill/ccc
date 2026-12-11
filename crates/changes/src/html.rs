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
// `--session`: the branch as stories, in runcorp.dev's look - its markup, style and script, files of their own too
const STORY_TEMPLATE: &str = include_str!("../assets/story.html");
const STORY_CSS: &str = include_str!("../assets/story.css");
const STORY_SCRIPT: &str = include_str!("../assets/story.js");

// a JSON block that stays one inside a page: `<\/` is a legal JSON escape and defuses any `</script` in strings
fn inline_json(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "{}".into()).replace("</", "<\\/")
}

// the story page: one file, the stories carried inside it, as the report page carries the report
pub fn render_story_html(stories: &Value, title: &str) -> String {
    // the style goes in before the logo, which it draws; the stories go in last, so nothing in them is ever
    // read as a placeholder
    STORY_TEMPLATE
        .replace("/*__CCC_STORY_CSS__*/", STORY_CSS)
        .replace("__CCC_TITLE__", &esc(title))
        .replace("__CCC_LOGO__", &STANDARD.encode(LOGO))
        .replace("__CCC_FAVICON__", &STANDARD.encode(FAVICON))
        .replace("/*__CCC_STORY_JS__*/", &STORY_SCRIPT.replace("</script", "<\\/script"))
        .replace("__CCC_STORY__", &inline_json(stories))
}

pub fn write_story_html(path: &Path, stories: &Value, title: &str) -> Result<()> {
    std::fs::write(path, render_story_html(stories, title)).with_context(|| format!("writing {}", path.display()))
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

    // The story page carries its stories, its style, script and brand inside it. The one thing it asks for is
    // runcorp.dev's display face, which it names with a fallback, so it reads as it should offline too.
    #[test]
    fn the_story_page_is_one_file_its_stories_inside() {
        let stories = json!({"schema": "ccc-story/1", "stories": [], "base": "</script><b>x</b>"});
        let html = render_story_html(&stories, "ccc-story");
        assert!(!html.contains("__CCC_"), "a placeholder was left unfilled");
        assert!(html.contains("<title>ccc-story</title>"));
        assert!(html.contains(&format!("data:image/png;base64,{}", STANDARD.encode(LOGO))));
        assert!(html.contains("const S = JSON.parse"));
        let start = html.find(r#"<script id="ccc-story" type="application/json">"#).unwrap();
        let rest = &html[start..];
        let (open, close) = (rest.find('>').unwrap() + 1, rest.find("</script>").unwrap());
        let parsed: Value = serde_json::from_str(&rest[open..close]).unwrap();
        assert_eq!(parsed, stories, "the stories round-trip, their `</script` defused");
        for live in ["htmx", "fetch(", "XMLHttpRequest", "cdn.tailwindcss.com", "<script src", "http://"] {
            assert!(!html.contains(live), "the story page reaches out with `{live}`");
        }
        let outside: Vec<&str> =
            html.match_indices("https://").map(|(i, _)| html[i..].split(['"', '\'', ')', ' ']).next().unwrap()).collect();
        assert!(!outside.is_empty(), "the page names no display face");
        for url in outside {
            assert!(url.starts_with("https://fonts.googleapis.com") || url.starts_with("https://fonts.gstatic.com"), "the page asks `{url}`");
        }
        assert!(STORY_CSS.contains("--display: Montserrat, ui-sans-serif, system-ui, sans-serif"), "the display face has no fallback");
    }

    // the story wears runcorp.dev's look: the neutral ground with its glow, the ccc teal, and Montserrat set heavy,
    // italic and upper case for display
    #[test]
    fn the_story_wears_runcorp_s_look() {
        for token in ["--n950: #0a0a0a", "--n50: #fafafa", "--ccc100: #e0eceb", "--ccc600: #36726f", "--ccc800: #254346"] {
            assert!(STORY_CSS.contains(token), "the story sets no `{token}`");
        }
        assert!(STORY_CSS.contains("radial-gradient(ellipse at top, rgba(255, 255, 255, 0.08), transparent 60%)"));
        let at = STORY_CSS.find(".display {").expect("no `.display` rule");
        let display = &STORY_CSS[at..at + STORY_CSS[at..].find('}').unwrap()];
        for part in ["var(--display)", "font-weight: 900", "font-style: italic", "text-transform: uppercase"] {
            assert!(display.contains(part), "`.display` is not set `{part}`");
        }
        assert!(STORY_TEMPLATE.contains("family=Montserrat:ital,wght@0,800;0,900;1,800;1,900"));
    }

    // What plays it: a ring for each story, a bar for each card, a card that taps through and holds still, the
    // lines behind a tap, keys to step with, and each kind of card and coverage told. No arrow is on it but a
    // key's own label.
    #[test]
    fn the_story_page_plays_as_a_story_does() {
        for id in [r#"id="tray""#, r#"id="bars""#, r#"id="story""#, r#"id="head""#, r#"id="card""#, r#"id="sheet""#] {
            assert!(STORY_TEMPLATE.contains(id), "the story page has no `{id}`");
        }
        for part in [
            "function show(",
            "function next(",
            "function prev(",
            "function cardHtml(",
            "function openSheet(",
            "ArrowRight",
            "ArrowDown",
            "pointerdown",
            "visibilitychange",
            "localStorage",
        ] {
            assert!(STORY_SCRIPT.contains(part), "the story script has no `{part}`");
        }
        for kind in ["ask", "plan", "change", "outcome", "note", "check"] {
            assert!(STORY_SCRIPT.contains(&format!("case '{kind}':")), "the story script tells no `{kind}` card");
        }
        for label in ["direct", "reachable", "unattributed", "uncertain", "untested", "test"] {
            assert!(STORY_SCRIPT.contains(&format!("  {label}: [")), "the story script labels no `{label}` coverage");
        }
        for page in [STORY_TEMPLATE, STORY_SCRIPT] {
            let pointing = page.replace("<kbd>\u{2192}</kbd>", "");
            assert!(!pointing.contains("&rarr;") && !pointing.contains('\u{2192}'), "a font arrow is on the story page");
        }
    }
}
