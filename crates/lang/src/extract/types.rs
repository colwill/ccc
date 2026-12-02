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

// Bind a definition's parameters and receiver into the current scope, so calls
// in the body can be attributed to the right type.
pub(super) fn bind_signature(node: Node, ctx: &mut Ctx) {
    for (name, ty) in param_pairs(node, ctx) {
        if let (Some(name), Some(ty)) = (name, ty) {
            let ty = normalize_type(&ty);
            ctx.bind(name, ty);
        }
    }
    // go carries the receiver outside the parameter list; rust/c++/ts reach
    // their own type through `self`/`this`
    if let Some((ty, recv)) = func_owner(node, ctx) {
        if let Some(recv) = recv {
            ctx.bind(recv, normalize_type(&ty));
        }
        ctx.bind("self".into(), normalize_type(&ty));
        ctx.bind("this".into(), normalize_type(&ty));
    }
}

// Bind a local declaration to its declared or directly constructed type (`let c: Client`, `c := Client{}`,
// `var c = new Client()`). An initialiser that is a plain call (`let c = make_client()`) binds a
// `returned_by` marker instead: what the callee returns is known only once every file is read, so
// `coverage` resolves it there rather than anything here guessing.
pub(super) fn bind_declaration(node: Node, ctx: &mut Ctx) {
    // c# declares one type for a list of declarators, each with its own initialiser
    if ctx.lang == Language::CSharp && node.kind() == "variable_declaration" {
        bind_csharp_declarators(node, ctx);
        return;
    }
    let src = ctx.src;
    let name_of = |n: Node| oneline(text(n, src));

    // an explicit annotation always wins over an inferred initialiser
    let declared = node
        .child_by_field_name("type")
        .map(name_of)
        .filter(|t| !t.is_empty() && !is_inferred(t));
    let declarator = node.child_by_field_name("declarator");
    // otherwise read the type off the initialiser
    let value = node
        .child_by_field_name("value")
        // c++ `auto f = Fees{}` keeps it on the declarator
        .or_else(|| {
            declarator
                .filter(|d| d.kind() == "init_declarator")
                .and_then(|d| d.child_by_field_name("value"))
        })
        .or(declarator)
        // go `x := ...`, python `x = ...`
        .or_else(|| node.child_by_field_name("right"))
        .map(name_of);
    let (ty, returned) = match declared {
        Some(t) => (normalize_type(&t), false),
        None => match value.as_deref().and_then(|v| initialised_type(v, ctx.lang)) {
            Some(t) => {
                let returned = returned_by_callee(&t).is_some();
                (t, returned)
            }
            None => return,
        },
    };
    if ty.is_empty() {
        return;
    }

    // the bound name(s): a pattern, a name, or a c++ declarator
    let mut names = Vec::new();
    for field in ["pattern", "name", "declarator", "left"] {
        if let Some(n) = node.child_by_field_name(field) {
            names.push(name_of(n));
        }
    }
    // go binds several names at once (`var a, b T`); zig names one, beside a value that may be an identifier too
    if names.is_empty() {
        let mut cursor = node.walk();
        for c in node.named_children(&mut cursor) {
            if c.kind() == "identifier" {
                names.push(name_of(c));
                if ctx.lang == Language::Zig {
                    break;
                }
            }
        }
    }
    let mut bound: Vec<String> = Vec::new();
    for raw in names {
        for name in raw.split(',') {
            let name = name
                .trim()
                .trim_start_matches(['&', '*', ' '])
                .trim_start_matches("mut ")
                .trim();
            // a c++ declarator carries the initialiser: `p = new Client()`
            let name = name.split(['=', '(', '[', ':']).next().unwrap_or(name).trim();
            if !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') {
                bound.push(name.to_string());
            }
        }
    }
    // A call's result bound to several names is a tuple. Go's `f, err := billing.Open()` puts the
    // value first; anywhere else which element is which is not the callee's return type to say.
    if returned && bound.len() > 1 {
        if ctx.lang != Language::Go {
            return;
        }
        bound.truncate(1);
    }
    for name in bound {
        ctx.bind(name, ty.clone());
    }
}

// `Fees a = new(), b;` / `var f = new Fees();` - one declared type for every declarator, and `var` read
// off each declarator's own initialiser
fn bind_csharp_declarators(node: Node, ctx: &mut Ctx) {
    let src = ctx.src;
    let declared = node
        .child_by_field_name("type")
        .map(|t| oneline(text(t, src)))
        .filter(|t| !t.is_empty() && !is_inferred(t));
    let mut cursor = node.walk();
    let declarators: Vec<Node> = node
        .named_children(&mut cursor)
        .filter(|d| d.kind() == "variable_declarator")
        .collect();
    for d in declarators {
        let Some(name) = d.child_by_field_name("name") else { continue };
        let ty = match &declared {
            Some(t) => normalize_type(t),
            None => {
                let mut cursor = d.walk();
                let value = d.named_children(&mut cursor).find(|c| {
                    c.id() != name.id() && !matches!(c.kind(), "bracketed_argument_list" | "tuple_pattern")
                });
                match value.and_then(|v| initialised_type(&oneline(text(v, src)), ctx.lang)) {
                    Some(t) => t,
                    None => continue,
                }
            }
        };
        if !ty.is_empty() {
            ctx.bind(oneline(text(name, src)), ty);
        }
    }
}

// `var`, `auto`, `dynamic`: a declaration that asks the initialiser for its type
fn is_inferred(declared: &str) -> bool {
    let t = declared.trim().trim_end_matches(['&', '*']).trim();
    let t = t.strip_prefix("const ").unwrap_or(t).trim();
    matches!(t, "var" | "auto" | "dynamic" | "decltype(auto)")
}

// What an initialiser makes the bound name hold: a constructed type, or the marker for a call's result
fn initialised_type(value: &str, lang: Language) -> Option<String> {
    constructed_type(value, lang)
        .map(|t| normalize_type(&t))
        .filter(|t| !t.is_empty())
        .or_else(|| returned_by(value))
}

// Ends a `recv_type` that names the call whose result the receiver holds rather than a type:
// `make_fees()`, `billing.Open()`, `Fees::build()`.
pub const RETURNED_BY: &str = "()";

// The callee a `returned_by` receiver names - `Some("billing.Open")` for `billing.Open()` - or `None`
// for a receiver typed outright
pub fn returned_by_callee(recv_type: &str) -> Option<&str> {
    recv_type.strip_suffix(RETURNED_BY).filter(|c| !c.is_empty())
}

// The marker for an initialiser that is one plain call, so a call on the local can be typed by what the
// callee returns. What unwraps or awaits the call (`?`, `.unwrap()`, `.await`) is stepped over: the return
// type's payload is what `normalize_type` reaches as well.
fn returned_by(value: &str) -> Option<String> {
    let mut v = value.trim().trim_end_matches(';').trim();
    loop {
        let before = v;
        v = v.trim_end_matches('?').trim();
        for suffix in [".await", ".unwrap()"] {
            v = v.strip_suffix(suffix).unwrap_or(v).trim();
        }
        if v == before {
            break;
        }
    }
    let v = v.strip_prefix("await ").unwrap_or(v).trim();
    let open = v.find('(')?;
    let callee = v[..open].trim();
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    if callee.is_empty()
        || !callee.chars().all(|c| ident(c) || c == '.' || c == ':')
        || !callee.ends_with(ident)
    {
        return None;
    }
    // the call must be the whole initialiser: its argument list is the one that closes at the end
    let mut depth = 0usize;
    for (i, c) in v[open..].char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return (open + i + 1 == v.len()).then(|| format!("{callee}{RETURNED_BY}"));
                }
            }
            _ => {}
        }
    }
    None
}

// The type a constructor-ish initialiser produces (`Client::new(..)`, `Client { .. }`, `new Client(..)`),
// or `None` for anything that needs real inference to know.
fn constructed_type(value: &str, lang: Language) -> Option<String> {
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
    if is_type_name && last_is_type && constructs {
        return Some(last.to_string());
    }
    None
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

// Declared type of a call's receiver: `c` from the scope's type environment, `self` the enclosing type,
// a type-name qualifier (`Client::new`) that type; anything else is `None` - never guessed.
pub(super) fn receiver_type(callee: Node, qualifier: Option<&str>, ctx: &Ctx) -> Option<String> {
    if !matches!(
        callee.kind(),
        "field_expression" | "member_expression" | "selector_expression" | "attribute"
            | "scoped_identifier" | "qualified_identifier" | "member_access_expression"
    ) {
        return None;
    }
    qualifier_type(qualifier?, ctx)
}

// The type a call's qualifier holds, by the same rules wherever the call was found - a macro's token
// tree included. Only a qualifier that is one name is looked up in scope: `self.client.charge()` is a
// call on the field's type, which neither `self` nor `client` alone says.
pub(super) fn qualifier_type(qualifier: &str, ctx: &Ctx) -> Option<String> {
    let q = qualifier.trim_start_matches(['&', '*', '(', ' ']).trim();
    // `self.x()` / `this.x()` / `Self::x()`
    if matches!(q, "self" | "this" | "Self") {
        return ctx.current_type().map(|(t, _)| normalize_type(&t));
    }
    // a bound local, parameter or receiver
    if q.chars().all(|c| c.is_alphanumeric() || c == '_') {
        if let Some(t) = ctx.type_of(q) {
            return Some(t);
        }
    }
    // the qualifier is written as the type itself (`Client::new`, `billing.Client.of`)
    let last = last_segment(q).trim();
    let looks_like_type = last.chars().next().is_some_and(|c| c.is_ascii_uppercase());
    if looks_like_type && ctx.types.iter().any(|t| t.name == last) {
        return Some(last.to_string());
    }
    None
}

// What follows the last `::`, `.` or `->` in a path - `Client` in `billing::Client` and `pkg.Client`
fn last_segment(path: &str) -> &str {
    ["::", ".", "->"]
        .iter()
        .filter_map(|sep| path.rfind(sep).map(|i| i + sep.len()))
        .max()
        .map_or(path, |i| &path[i..])
}
