use anyhow::{Context, Result};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use std::collections::BTreeMap;

// build one matcher per service; bare pattern with no glob is a dir prefix
pub fn build_matchers(services: &BTreeMap<String, Vec<String>>) -> Result<Vec<(String, GlobSet)>> {
    let mut out = Vec::new();
    for (name, patterns) in services {
        let mut b = GlobSetBuilder::new();
        for p in patterns {
            for expanded in expand_pattern(p) {
                let glob = GlobBuilder::new(&expanded)
                    .literal_separator(true)
                    .build()
                    .with_context(|| format!("service '{name}': bad glob '{p}'"))?;
                b.add(glob);
            }
        }
        let set = b
            .build()
            .with_context(|| format!("service '{name}': building glob set"))?;
        out.push((name.clone(), set));
    }
    Ok(out)
}

fn expand_pattern(p: &str) -> Vec<String> {
    let p = p.trim_end_matches('/');
    if p.contains(['*', '?', '[', '{']) {
        vec![p.to_string()]
    } else {
        vec![p.to_string(), format!("{p}/**")]
    }
}

// services whose globs match `path` (sorted; may be several for shared code)
pub fn assign(matchers: &[(String, GlobSet)], path: &str) -> Vec<String> {
    matchers
        .iter()
        .filter(|(_, set)| set.is_match(path))
        .map(|(name, _)| name.clone())
        .collect()
}
