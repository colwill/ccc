// does a grammar's node kind hold a string literal
pub fn is_string_kind(kind: &str) -> bool {
    // `string_content` would double-report the same literal its parent already carries
    (kind.contains("string") || kind == "raw_string_literal" || kind == "interpreted_string_literal")
        && kind != "string_content"
        && !kind.contains("interpolation")
}

// strip the quoting a grammar hands back, whatever flavour it is
pub fn unquote(raw: &str) -> String {
    let t = raw.trim();
    // rust r#".."#, python/go prefixes, c# verbatim
    let t = t
        .trim_start_matches(|c: char| c.is_ascii_alphabetic() || c == '@')
        .trim_start_matches('#');
    let t = t.trim_start_matches("r#").trim();
    for q in ['"', '\'', '`'] {
        if let Some(inner) = t.strip_prefix(q) {
            return inner
                .strip_suffix(&format!("{q}#"))
                .or_else(|| inner.strip_suffix(q))
                .unwrap_or(inner)
                .to_string();
        }
    }
    t.to_string()
}

// `crypto.createHash` -> `createHash`, `Md5::new` -> `new`
pub fn rightmost(s: &str) -> &str {
    let s = s.trim();
    let cut = s
        .rfind("::")
        .map(|i| i + 2)
        .or_else(|| s.rfind('.').map(|i| i + 1))
        .or_else(|| s.rfind("->").map(|i| i + 2))
        .unwrap_or(0);
    &s[cut..]
}
