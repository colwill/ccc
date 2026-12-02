use super::*;

// record an import/use/include as a module path plus the names it binds, read from text in every language.
// Over-collecting names is harmless to `dependencies`; under-collecting loses type-only edges.
pub(super) fn extract_import(node: Node, ctx: &mut Ctx) {
    let line = pos(node).0;
    let stmt = oneline(text(node, ctx.src));
    let reexport = is_reexport(ctx.lang, &stmt);
    for (module, names) in parse_import(ctx.lang, &stmt) {
        ctx.imports.push(Import {
            line,
            module,
            names,
            reexport,
        });
    }
}

// does the current statement (stmt) hand the names it binds onward
fn is_reexport(lang: Language, stmt: &str) -> bool {
    match lang {
        Language::Rust => stmt
            .trim_start()
            .strip_prefix("pub")
            .is_some_and(|rest| rest.starts_with(['(', ' ', '\t'])),
        Language::Proto => stmt.split_whitespace().nth(1) == Some("public"),
        _ => false,
    }
}

// split one import statement into (module, bound names) pairs.
fn parse_import(lang: Language, stmt: &str) -> Vec<(String, Vec<String>)> {
    let idents = |s: &str| -> Vec<String> {
        s.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .filter(|w| !w.is_empty() && !matches!(*w, "as" | "self" | "type" | "crate" | "super"))
            .map(str::to_string)
            .collect()
    };
    // last `::`/`.`-separated segment of a path item, resolving `a as b` to
    // both the real name and the alias
    let item_names = |item: &str| -> Vec<String> {
        let item = item.trim();
        if item.is_empty() || item == "*" {
            return Vec::new();
        }
        let (path, alias) = match item.split_once(" as ") {
            Some((p, a)) => (p.trim(), Some(a.trim())),
            None => (item, None),
        };
        let mut names = idents(path).last().cloned().into_iter().collect::<Vec<_>>();
        if let Some(a) = alias {
            names.extend(idents(a));
        }
        names
    };
    match lang {
        Language::Rust => {
            // `pub(crate) use` / `pub(super) use` are re-exports too, and used
            // to be dropped whole: stripping the bare `pub` left `(crate) use`,
            // which is not a `use` prefix, so the statement produced no import
            // and the names it binds were invisible to every lookup.
            let s = stmt.trim_start().strip_prefix("pub").unwrap_or(stmt).trim();
            let s = match s.strip_prefix('(') {
                Some(rest) => rest.split_once(')').map_or(s, |(_, tail)| tail).trim(),
                None => s,
            };
            let Some(s) = s.strip_prefix("use") else {
                return Vec::new();
            };
            let s = s.trim().trim_end_matches(';').trim();
            match s.split_once('{') {
                Some((prefix, rest)) => {
                    let module = prefix.trim().trim_end_matches("::").to_string();
                    let inner = rest.rsplit_once('}').map(|(i, _)| i).unwrap_or(rest);
                    // flatten nested groups to identifiers - module segments
                    // that leak in only ever match real module files
                    vec![(module, idents(inner))]
                }
                None => match s.strip_suffix("::*") {
                    Some(module) => vec![(module.to_string(), Vec::new())],
                    None => {
                        let module = s.rsplit_once("::").map(|(m, _)| m).unwrap_or("");
                        vec![(module.to_string(), item_names(s))]
                    }
                },
            }
        }
        Language::Python => {
            if let Some(s) = stmt.trim().strip_prefix("from ") {
                let Some((module, items)) = s.split_once(" import ") else {
                    return Vec::new();
                };
                let names = items
                    .trim()
                    .trim_matches(|c| c == '(' || c == ')')
                    .split(',')
                    .flat_map(item_names)
                    .collect();
                vec![(module.trim().to_string(), names)]
            } else if let Some(s) = stmt.trim().strip_prefix("import ") {
                s.split(',')
                    .filter(|i| !i.trim().is_empty())
                    .map(|i| {
                        let module = i
                            .trim()
                            .split_once(" as ")
                            .map(|(m, _)| m.trim())
                            .unwrap_or(i.trim());
                        (module.to_string(), item_names(i))
                    })
                    .collect()
            } else {
                Vec::new()
            }
        }
        Language::JavaScript | Language::TypeScript | Language::Tsx => {
            // module is the quoted source; bound names are everything between
            // `import` and `from` (default, namespace, and named bindings)
            let module = stmt
                .split(['\'', '"'])
                .nth(1)
                .unwrap_or("")
                .to_string();
            let bound = stmt
                .trim()
                .strip_prefix("import")
                .map(|s| s.split(" from ").next().unwrap_or(s))
                .unwrap_or("");
            vec![(module, idents(bound))]
        }
        Language::Go => {
            // one or more `alias "path/to/pkg"` specs; the bound name is the
            // alias when present, else the last path segment
            let mut out = Vec::new();
            let mut parts = stmt.split('"');
            let mut before = parts.next().unwrap_or("").to_string();
            while let (Some(path), Some(after)) = (parts.next(), parts.next()) {
                let alias = idents(&before).pop().filter(|a| a != "import");
                let names = alias
                    .map(|a| vec![a])
                    .unwrap_or_else(|| idents(path).last().cloned().into_iter().collect());
                out.push((path.to_string(), names));
                before = after.to_string();
            }
            out
        }
        Language::C => {
            let s = stmt.trim().strip_prefix("#include").unwrap_or("").trim();
            let module = s.trim_matches(|c| c == '"' || c == '<' || c == '>').to_string();
            if module.is_empty() {
                Vec::new()
            } else {
                vec![(module, Vec::new())]
            }
        }
        Language::CSharp => {
            // `using System.Text;`, `using static A.B;`, `using X = A.B;`
            let s = stmt.trim().trim_end_matches(';').trim();
            let Some(s) = s.strip_prefix("using") else {
                return Vec::new();
            };
            let s = s.trim().strip_prefix("static").unwrap_or(s).trim();
            match s.split_once('=') {
                // an alias binds the name on the left to the path on the right
                Some((alias, path)) => {
                    vec![(path.trim().to_string(), idents(alias))]
                }
                // a plain `using` opens a namespace without binding a name; the
                // module is what a qualifier can then reach through
                None => vec![(s.to_string(), Vec::new())],
            }
        }
        Language::Zig => {
            // only `@import(...)` bindings are imports - every other `const`
            // arrives here too, because they share a node kind
            let Some((bound, rest)) = stmt.split_once('=') else {
                return Vec::new();
            };
            if !rest.contains("@import") {
                return Vec::new();
            }
            let module = rest.split('"').nth(1).unwrap_or("").to_string();
            if module.is_empty() {
                return Vec::new();
            }
            // `const std = @import("std")` binds `std`; drop the keywords
            let names: Vec<String> = idents(bound)
                .into_iter()
                .filter(|w| !matches!(w.as_str(), "pub" | "const" | "var"))
                .collect();
            vec![(module, names)]
        }
        // `import "google/protobuf/timestamp.proto";` / `import public "a.proto";`
        // binds no names - the package inside the file does
        Language::Proto => {
            let module = stmt.split('"').nth(1).unwrap_or("").to_string();
            if module.is_empty() {
                return Vec::new();
            }
            vec![(module, Vec::new())]
        }
        Language::Odin => {
            // `import "core:fmt"` / `import os "core:os"`
            let module = stmt.split('"').nth(1).unwrap_or("").to_string();
            if module.is_empty() {
                return Vec::new();
            }
            let before = stmt.split('"').next().unwrap_or("");
            let alias = idents(before).into_iter().find(|w| w != "import");
            // with no alias the package is bound under its last path segment:
            // `core:fmt` -> `fmt`
            let names = alias.map(|a| vec![a]).unwrap_or_else(|| {
                module
                    .rsplit([':', '/'])
                    .next()
                    .filter(|s| !s.is_empty())
                    .map(|s| vec![s.to_string()])
                    .unwrap_or_default()
            });
            vec![(module, names)]
        }
        Language::Cpp => {
            if let Some(s) = stmt.trim().strip_prefix("#include") {
                let module = s
                    .trim()
                    .trim_matches(|c| c == '"' || c == '<' || c == '>')
                    .to_string();
                vec![(module, Vec::new())]
            } else if let Some(s) = stmt.trim().strip_prefix("using") {
                let s = s.trim().trim_start_matches("namespace").trim();
                let s = s.trim_end_matches(';').trim();
                let module = s.rsplit_once("::").map(|(m, _)| m).unwrap_or(s);
                vec![(module.to_string(), item_names(s))]
            } else {
                Vec::new()
            }
        }
    }
}
