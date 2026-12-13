// What `.ccc/map.json`'s `exclude` leaves out of everything ccc reads, whether or not git tracks it: the map and
// every answer built on it, and what a change report counts as changed. Patterns read as `services` patterns
// do - relative to the root, `*` stopping at a `/`, and a bare path naming a file or everything under a
// directory. The credential and dependency checks still read what is left out, as they read dotfiles: a secret
// or an advisory is one wherever it sits.
use crate::config::ChangesConfig;
use anyhow::{Context, Result};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use std::path::Path;

#[derive(Debug, Clone, Default)]
pub struct Exclude {
    // `None` when nothing is left out
    set: Option<GlobSet>,
}

impl Exclude {
    pub fn new(patterns: &[String]) -> Result<Exclude> {
        let patterns: Vec<&str> = patterns
            .iter()
            .map(|p| p.trim().trim_start_matches("./").trim_end_matches('/'))
            .filter(|p| !p.is_empty())
            .collect();
        if patterns.is_empty() {
            return Ok(Exclude::default());
        }
        let mut b = GlobSetBuilder::new();
        for p in patterns {
            // a bare path is the file or directory it names, and everything under it
            let expanded =
                if p.contains(['*', '?', '[', '{']) { vec![p.to_string()] } else { vec![p.to_string(), format!("{p}/**")] };
            for e in expanded {
                let glob = GlobBuilder::new(&e)
                    .literal_separator(true)
                    .build()
                    .with_context(|| format!("`exclude` in .ccc/map.json: bad glob '{p}'"))?;
                b.add(glob);
            }
        }
        Ok(Exclude { set: Some(b.build().context("`exclude` in .ccc/map.json")?) })
    }

    // the project's own: `.ccc/map.json`'s `exclude`, and nothing when it has none
    pub fn load(root: &Path) -> Result<Exclude> {
        Exclude::new(&ChangesConfig::load(root)?.exclude)
    }

    pub fn is_empty(&self) -> bool {
        self.set.is_none()
    }

    // is `rel` - relative to the root, `/`-separated - left out?
    pub fn excludes(&self, rel: &str) -> bool {
        self.set.as_ref().is_some_and(|s| s.is_match(rel.trim_start_matches("./")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(patterns: &[&str]) -> Exclude {
        Exclude::new(&patterns.iter().map(|p| p.to_string()).collect::<Vec<_>>()).unwrap()
    }

    #[test]
    fn a_bare_path_leaves_out_what_it_names_and_everything_under_it() {
        let e = of(&["scripts", "tools/gen.py"]);
        assert!(e.excludes("scripts") && e.excludes("scripts/deploy.py") && e.excludes("scripts/ci/release.sh"));
        assert!(e.excludes("tools/gen.py") && !e.excludes("tools/run.py"));
        assert!(!e.excludes("src/scripts.py") && !e.excludes("web/scripts/x.py"), "a bare path starts at the root");
    }

    #[test]
    fn a_glob_reads_as_a_services_glob_does() {
        let e = of(&["**/*.gen.rs", "examples/*"]);
        assert!(e.excludes("api.gen.rs") && e.excludes("src/api.gen.rs") && e.excludes("a/b/c.gen.rs"));
        assert!(e.excludes("examples/demo.py") && !e.excludes("examples/deep/demo.py"), "`*` stops at a `/`");
        assert!(!e.excludes("src/api.rs"));
    }

    #[test]
    fn nothing_is_left_out_without_a_pattern_and_a_bad_glob_says_so() {
        assert!(of(&[]).is_empty() && !of(&[]).excludes("anything.py"));
        assert!(of(&["./scripts/"]).excludes("scripts/x.py"), "a leading `./` and a trailing `/` change nothing");
        assert!(Exclude::new(&["src/[".to_string()]).is_err());
    }
}
