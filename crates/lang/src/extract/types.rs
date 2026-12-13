use super::*;

// Reduce a declared type to the bare name a definition is looked up by: sigils, single-type containers and
// generic arguments stripped, last path segment kept - `&mut Option<billing::Client<'a>>` -> `Client`.
pub fn normalize_type(raw: &str) -> String {
    // containers whose single type argument is the type actually being used
    const WRAPPERS: &[&str] = &[
        "Option", "Result", "Vec", "Box", "Rc", "Arc", "RefCell", "Cell", "Mutex", "RwLock",
        "shared_ptr", "unique_ptr", "weak_ptr", "vector", "optional", "Promise", "Array",
        "ReadonlyArray", "Partial", "Readonly",
    ];
    let mut s = raw.trim().to_string();
    for _ in 0..8 {
        let before = s.clone();
        s = s
            .trim()
            .trim_start_matches([':', '&', '*', '(', ' '])
            .trim_end_matches([';', '?', ')', ' ', ','])
            .trim()
            .to_string();
        for kw in ["mut ", "const ", "readonly ", "dyn ", "impl ", "static ", "final "] {
            if let Some(rest) = s.strip_prefix(kw) {
                s = rest.trim().to_string();
            }
        }
        // `T[]` / `[]T` (go slices) are still uses of T
        s = s.trim_end_matches("[]").trim().to_string();
        if let Some(rest) = s.strip_prefix("[]") {
            s = rest.trim().to_string();
        }
        // unwrap a container down to its first type argument
        if let Some((head, rest)) = s.split_once('<') {
            let head_name = last_segment(head);
            if WRAPPERS.contains(&head_name.trim()) {
                let inner = rest.strip_suffix('>').unwrap_or(rest);
                // first argument, ignoring lifetimes
                let first = inner
                    .split(',')
                    .map(str::trim)
                    .find(|a| !a.starts_with('\'') && !a.is_empty())
                    .unwrap_or(inner);
                s = first.to_string();
            }
        }
        if s == before {
            break;
        }
    }
    // drop any remaining generic arguments, then keep the last path segment
    if let Some((head, _)) = s.split_once('<') {
        s = head.to_string();
    }
    for sep in ["::", ".", "->"] {
        if let Some((_, last)) = s.rsplit_once(sep) {
            s = last.to_string();
        }
    }
    s.trim().to_string()
}

// `var`, `auto`, `dynamic`: a declaration that asks the initialiser for its type
pub(super) fn is_inferred(declared: &str) -> bool {
    let t = declared.trim().trim_end_matches(['&', '*']).trim();
    let t = t.strip_prefix("const ").unwrap_or(t).trim();
    matches!(t, "var" | "auto" | "dynamic" | "decltype(auto)")
}

// The type a constructor-ish initialiser produces (`Client::new(..)`, `Client { .. }`, `new Client(..)`),
// or `None` for anything that needs real inference to know.
pub(super) fn constructed_type(value: &str, lang: Language) -> Option<String> {
    let v = value.trim().trim_start_matches(['&', '*', ' ']).trim();
    // `new Client(...)` (ts/js/c++)
    if let Some(rest) = v.strip_prefix("new ") {
        let name = rest.split(['(', '{', '<', ' ']).next()?.trim();
        return (!name.is_empty()).then(|| name.to_string());
    }
    // `Client::new(...)` / `Client::default()` - the type is the qualifier
    if let Some((head, tail)) = v.split_once("::") {
        let ctor = tail.split(['(', ':']).next().unwrap_or("");
        // `connect` is how a tonic client is built (`BillingClient::connect(addr)`)
        if matches!(ctor, "new" | "default" | "from" | "with_capacity" | "create" | "connect") {
            let name = head.rsplit("::").next()?.trim();
            return (!name.is_empty()).then(|| name.to_string());
        }
    }
    // a bare type name as the whole initialiser: a unit struct (`let l = Ledger;`)
    let bare = v.trim_end_matches(';').trim();
    let unit_struct = !bare.is_empty()
        && bare.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        && bare.chars().all(|c| c.is_alphanumeric() || c == '_')
        // an ALL_CAPS name is a constant, not a type
        && bare.chars().any(|c| c.is_ascii_lowercase());
    if unit_struct {
        return Some(bare.to_string());
    }
    // go's constructor convention: `NewClient(..)` / `billingv1.NewBillingClient(..)` returns the type it
    // is named after. Go builds a struct with braces, never a call, so this goes ahead of the literal rule
    // below - which would read `NewLedger()` as a type called `NewLedger`.
    if lang == Language::Go {
        if let Some(ty) = go_constructor_type(v) {
            return Some(ty);
        }
    }
    // `Client { .. }` struct literal (rust/go), `Client(..)` where a call on a type builds one
    let prefix = v.split(['{', '(']).next()?;
    let head = prefix.trim();
    let is_type_name = head
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_uppercase())
        && head.chars().all(|c| c.is_alphanumeric() || c == '_' || c == ':');
    // `Client::lookup(..)` is a call through the type, not a literal of it
    let last = head.rsplit("::").next()?;
    let last_is_type = last.chars().next().is_some_and(|c| c.is_ascii_uppercase());
    // A call spelled with a type's name builds one only where the language says so: a python class, a
    // rust tuple struct, a c++ functional cast. In go and c# `Open()` is an exported function like any other.
    let constructs = match v[prefix.len()..].chars().next() {
        Some('{') => true,
        Some('(') => matches!(lang, Language::Python | Language::Rust | Language::Cpp | Language::C),
        _ => false,
    };
    if !(is_type_name && last_is_type && constructs) {
        return None;
    }
    if lang == Language::Rust {
        // `Some(x)`, `Ok(x)`: the library's option or result of what `x` is, which no name here says
        if matches!(last, "Some" | "Ok" | "Err" | "None") {
            return None;
        }
        // `Fault::Unusable(..)`, `Self::Leaf { .. }`: a variant, whose value is of its enum's type
        let mut segs = head.rsplit("::").skip(1);
        if let Some(owner) = segs.next().filter(|o| o.starts_with(|c: char| c.is_ascii_uppercase())) {
            return Some(owner.to_string());
        }
    }
    Some(last.to_string())
}

// `NewLedger(..)` / `billing.NewLedger(..)` -> `Ledger`
fn go_constructor_type(v: &str) -> Option<String> {
    let (callee, _) = v.split_once('(')?;
    let callee = callee.trim();
    if callee.contains('{') {
        return None;
    }
    let ty = callee.rsplit('.').next()?.strip_prefix("New")?;
    let is_type = ty.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        && ty.chars().all(|c| c.is_alphanumeric() || c == '_');
    is_type.then(|| ty.to_string())
}

// What follows the last `::`, `.` or `->` in a path - `Client` in `billing::Client` and `pkg.Client`
fn last_segment(path: &str) -> &str {
    ["::", ".", "->"]
        .iter()
        .filter_map(|sep| path.rfind(sep).map(|i| i + sep.len()))
        .max()
        .map_or(path, |i| &path[i..])
}
