// What ccc knows of a value's type, without a compiler. A `Ty` is a type the way the source writes it, its type
// arguments kept - `Vec<Fees>` is a vector of fees, not fees. A `TyExpr` is what one file's syntax says about a
// value whose type is written somewhere else: the type a function returns, a field is declared with, a collection
// holds. Only the whole map settles one (`coverage::Reach::receiver`), and `library` says what each language's
// standard containers hand back, where there is no source to read.
use crate::languages::Language;
use serde::{Deserialize, Serialize};
use std::fmt;

pub mod library;

// A type as written: the name a definition is looked up under - the last segment of its path - and its type
// arguments. Arrays and slices are `[]`, tuples `()`, go maps `map` and channels `chan`; a reference, a pointer,
// a nullable mark is not a type of its own.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Ty {
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<Ty>,
}

// How a value's type follows from what the project defines, read off one expression. Each step names where the
// answer is written: a declaration, a function's return type, a field's declared type, what a collection holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TyExpr {
    // a type written out: a declaration, a parameter, a constructor, a cast
    Is(Ty),
    // what calling a function a path reaches returns: `make_fees()`, `billing.Open()`
    Returned(String),
    // what a method of a value returns: `fees.total()`
    Method(Box<TyExpr>, String),
    // a field of a value: `self.client`, the `.0` of a tuple
    Field(Box<TyExpr>, String),
    // what iterating a value hands out: the `x` of `for x in xs`, the item a `map(|x| ..)` closure is handed -
    // for a rust map a key and value pair
    Elem(Box<TyExpr>),
    // what indexing a value reaches: `xs[0]`, `prices["eu"]` - for a map, the value
    Index(Box<TyExpr>),
    // what `?`, `.await`, `await`, `if let Some(x)` reach into: the value an option, result or promise carries
    Payload(Box<TyExpr>),
    // what a pointer points at, read through it on purpose: c++ `p->`, rust `*p` - where `p.get()` would be the
    // smart pointer's own method, `p->get()` is the pointee's
    Deref(Box<TyExpr>),
}

impl Ty {
    pub fn named(name: impl Into<String>) -> Ty {
        Ty { name: name.into(), args: Vec::new() }
    }

    pub fn of(name: impl Into<String>, args: Vec<Ty>) -> Ty {
        Ty { name: name.into(), args }
    }

    // A type written in `lang`, or `None` where the text names none: a union of several types, an anonymous
    // object, a lifetime alone
    pub fn parse(raw: &str, lang: Language) -> Option<Ty> {
        parse(raw, lang, 0).filter(|t| !t.name.is_empty())
    }

    // every type parameter named in `params` replaced by the type standing for it - `T` in `Vec<T>` by `Fees`
    pub fn substitute(&self, params: &[String], with: &[Ty]) -> Ty {
        if self.args.is_empty() {
            if let Some(i) = params.iter().position(|p| *p == self.name) {
                if let Some(t) = with.get(i) {
                    return t.clone();
                }
            }
        }
        Ty { name: self.name.clone(), args: self.args.iter().map(|a| a.substitute(params, with)).collect() }
    }

    // does `name` appear anywhere in the type, its own name or an argument's
    pub fn mentions(&self, pred: &dyn Fn(&str) -> bool) -> bool {
        pred(&self.name) || self.args.iter().any(|a| a.mentions(pred))
    }
}

impl TyExpr {
    // the type named outright, where the expression is one - what a consumer that cannot read the rest of the map
    // (a stub's type, read before any of it) is handed
    pub fn written(&self) -> Option<&str> {
        match self {
            TyExpr::Is(t) => Some(t.name.as_str()),
            _ => None,
        }
    }

    pub fn method(self, name: impl Into<String>) -> TyExpr {
        TyExpr::Method(Box::new(self), name.into())
    }

    pub fn field(self, name: impl Into<String>) -> TyExpr {
        TyExpr::Field(Box::new(self), name.into())
    }

    pub fn elem(self) -> TyExpr {
        TyExpr::Elem(Box::new(self))
    }

    pub fn payload(self) -> TyExpr {
        TyExpr::Payload(Box::new(self))
    }

    pub fn index(self) -> TyExpr {
        TyExpr::Index(Box::new(self))
    }

    pub fn deref(self) -> TyExpr {
        TyExpr::Deref(Box::new(self))
    }

    // how many steps lie between the value and what is written: a guard against a chain no file could hold
    pub fn depth(&self) -> usize {
        match self {
            TyExpr::Is(_) | TyExpr::Returned(_) => 1,
            TyExpr::Method(b, _)
            | TyExpr::Field(b, _)
            | TyExpr::Elem(b)
            | TyExpr::Index(b)
            | TyExpr::Payload(b)
            | TyExpr::Deref(b) => {
                1 + b.depth()
            }
        }
    }
}

impl fmt::Display for Ty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name)?;
        if !self.args.is_empty() {
            let args: Vec<String> = self.args.iter().map(|a| a.to_string()).collect();
            write!(f, "<{}>", args.join(", "))?;
        }
        Ok(())
    }
}

// `make()`, `fees.total()`, `self.client`, `xs[_]`, `res?` - the way the source would spell each step, and
// `xs[*]` for each of what `xs` holds
impl fmt::Display for TyExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TyExpr::Is(t) => write!(f, "{t}"),
            TyExpr::Returned(callee) => write!(f, "{callee}()"),
            TyExpr::Method(b, m) => write!(f, "{b}.{m}()"),
            TyExpr::Field(b, n) => write!(f, "{b}.{n}"),
            TyExpr::Elem(b) => write!(f, "{b}[*]"),
            TyExpr::Index(b) => write!(f, "{b}[_]"),
            TyExpr::Payload(b) => write!(f, "{b}?"),
            TyExpr::Deref(b) => write!(f, "(*{b})"),
        }
    }
}

// words that qualify a type without being one: `&mut`, `dyn`, `const`, c#'s `ref`, a c++ `struct` tag
const QUALIFIERS: &[&str] = &[
    "mut", "const", "dyn", "impl", "readonly", "static", "final", "volatile", "struct", "class", "enum", "union",
    "typename", "ref", "out", "in", "params", "unsigned", "signed", "constexpr", "mutable", "inline",
];

// go words that start a type rather than name a result
const GO_TYPE_WORDS: &[&str] = &["chan", "<-chan", "chan<-", "func", "map", "struct", "interface"];

// annotations that say something about a value but leave its type as it is
fn transparent(name: &str, lang: Language) -> bool {
    match lang {
        Language::TypeScript | Language::Tsx | Language::JavaScript => {
            matches!(name, "Readonly" | "Partial" | "Required" | "NonNullable" | "Awaited")
        }
        Language::Python => matches!(name, "Optional" | "Final" | "ClassVar" | "Annotated" | "Required" | "NotRequired"),
        Language::CSharp => name == "Nullable",
        _ => false,
    }
}

// what nothing a call is made on could be: no value of these types has methods the project defines
fn nothing_named(name: &str) -> bool {
    matches!(name, "null" | "undefined" | "void" | "None" | "never" | "nil" | "NoneType")
}

fn parse(raw: &str, lang: Language, depth: usize) -> Option<Ty> {
    if depth > 24 {
        return None;
    }
    let mut s = raw.trim();
    s = s.strip_prefix(':').unwrap_or(s).trim();
    s = s.strip_prefix("->").unwrap_or(s).trim();
    // python forward references are strings: `"Fees"`
    if lang == Language::Python {
        s = s.trim_matches(['"', '\'']).trim();
    }
    if s.is_empty() {
        return None;
    }
    // a union: what is left once null and its kin are set aside, where one type is
    if matches!(lang, Language::TypeScript | Language::Tsx | Language::JavaScript | Language::Python) {
        let parts = split_top(s, '|');
        if parts.len() > 1 {
            let kept: Vec<Ty> = parts
                .iter()
                .filter_map(|p| parse(p, lang, depth + 1))
                .filter(|t| !nothing_named(&t.name))
                .collect();
            return match &kept[..] {
                [one] => Some(one.clone()),
                _ => None,
            };
        }
        // an intersection is several types at once
        if matches!(lang, Language::TypeScript | Language::Tsx) && split_top(s, '&').len() > 1 {
            return None;
        }
    }
    // rust bounds: `Store + Send` is a `Store`, the first bound no lifetime is
    if lang == Language::Rust {
        let parts = split_top(s, '+');
        if parts.len() > 1 {
            return parts
                .iter()
                .map(|p| p.trim())
                .filter(|p| !p.starts_with('\'') && !p.starts_with('?'))
                .find_map(|p| parse(p, lang, depth + 1));
        }
    }
    // zig error unions `!Fees` / `Error!Fees` and optionals `?Fees`, odin pointers `^Fees`
    if lang == Language::Zig {
        if let Some(i) = top_level_find(s, '!') {
            return parse(&s[i + 1..], lang, depth + 1);
        }
        if let Some(rest) = s.strip_prefix('?') {
            return parse(rest, lang, depth + 1);
        }
    }
    if let Some(rest) = s.strip_prefix('^') {
        return parse(rest, lang, depth + 1);
    }
    // a reference or pointer is the value it points at
    if let Some(rest) = s.strip_prefix('&').or_else(|| s.strip_prefix('*')) {
        let rest = rest.trim_start();
        // a lifetime: `&'a Fees`
        let rest = match rest.strip_prefix('\'') {
            Some(r) => r.split_once(char::is_whitespace).map_or("", |(_, t)| t),
            None => rest,
        };
        return parse(rest, lang, depth + 1);
    }
    if s.starts_with('\'') {
        return None;
    }
    for q in QUALIFIERS {
        if let Some(rest) = s.strip_prefix(q).filter(|r| r.starts_with(char::is_whitespace)) {
            return parse(rest, lang, depth + 1);
        }
    }
    // c and c++ write what qualifies a type after it too: `Fees const&`, `Fees*`
    for suffix in ["const", "volatile"] {
        if let Some(rest) = s.strip_suffix(suffix).filter(|r| r.ends_with(char::is_whitespace)) {
            return parse(rest, lang, depth + 1);
        }
    }
    if let Some(rest) = s.strip_suffix("&&").or_else(|| s.strip_suffix('&')).or_else(|| s.strip_suffix('*')) {
        return parse(rest, lang, depth + 1);
    }
    // a nullable or optional mark: `Fees?`
    if let Some(rest) = s.strip_suffix('?') {
        return parse(rest, lang, depth + 1);
    }
    // `Fees[]`, `Fees[,]`: an array of them
    if s.ends_with(']') {
        if let Some(open) = matching_open(s) {
            let inside = &s[open + 1..s.len() - 1];
            if open > 0 && inside.chars().all(|c| c == ',' || c.is_whitespace() || c.is_ascii_digit()) {
                let inner = parse(&s[..open], lang, depth + 1)?;
                return Some(Ty::of("[]", vec![inner]));
            }
        }
    }
    // go and odin: `[]Fees`, `[4]Fees`, `map[string]Fees`, `chan Fees`; rust `[Fees]`, `[Fees; 4]`
    if let Some(rest) = s.strip_prefix('[') {
        let close = matching_close(s, 0)?;
        let inside = &s[1..close];
        let after = s[close + 1..].trim();
        if after.is_empty() {
            // rust: the element sits inside the brackets
            let elem = inside.split(';').next().unwrap_or(inside);
            return Some(Ty::of("[]", vec![parse(elem, lang, depth + 1)?]));
        }
        let _ = rest;
        // go, zig, odin: the element follows them
        return Some(Ty::of("[]", vec![parse(after, lang, depth + 1)?]));
    }
    if let Some(rest) = s.strip_prefix("map[") {
        let close = matching_close(s, 3)?;
        let key = parse(&rest[..close - 4], lang, depth + 1)?;
        let value = parse(&s[close + 1..], lang, depth + 1)?;
        return Some(Ty::of("map", vec![key, value]));
    }
    for chan in ["<-chan ", "chan<- ", "chan "] {
        if let Some(rest) = s.strip_prefix(chan) {
            return Some(Ty::of("chan", vec![parse(rest, lang, depth + 1)?]));
        }
    }
    // a tuple, or a type in parentheses
    if s.starts_with('(') && matching_close(s, 0) == Some(s.len() - 1) {
        let inside = &s[1..s.len() - 1];
        let parts = split_top(inside, ',');
        if parts.len() == 1 && !inside.trim_end().ends_with(',') && !inside.trim().is_empty() {
            return parse(inside, lang, depth + 1);
        }
        let elems: Vec<Ty> = parts
            .iter()
            .map(|p| p.trim())
            .filter(|p| !p.is_empty())
            .map(|p| {
                // go names its results: `(f *Fees, err error)`
                let p = match p.split_once(char::is_whitespace) {
                    Some((name, ty)) if lang == Language::Go && !GO_TYPE_WORDS.contains(&name) => ty,
                    _ => p,
                };
                parse(p, lang, depth + 1).unwrap_or_else(|| Ty::named("?"))
            })
            .collect();
        return Some(Ty::of("()", elems));
    }
    // a function type is a function, whatever it takes and returns
    let fn_type = ["fn(", "func(", "func ", "Fn(", "FnMut(", "FnOnce(", "std::function<", "function<", "Func<", "Action<"];
    if fn_type.iter().any(|f| s.starts_with(f)) || s == "Action" || top_level_find_str(s, "=>").is_some() {
        return Some(Ty::named("fn"));
    }
    // an anonymous object or struct says nothing a lookup could ask for
    if s.starts_with('{') || s.starts_with("struct{") || s.starts_with("struct {") || s.starts_with("interface{") {
        return None;
    }
    // `Name<args>` / `Name[args]` (python, go generics)
    let (head, args) = match generic_split(s, lang) {
        Some((head, inside)) => {
            let args = split_top(inside, ',')
                .iter()
                .filter_map(|a| {
                    // `Item = Fees`: an associated type is the type it is given
                    let a = a.rsplit_once('=').map_or(*a, |(_, t)| t);
                    let a = a.trim();
                    let typed = a.starts_with(|c: char| c.is_alphabetic() || matches!(c, '_' | '&' | '*' | '[' | '(' | '^'));
                    typed.then(|| parse(a, lang, depth + 1)).flatten()
                })
                .collect();
            (head, args)
        }
        None => (s, Vec::new()),
    };
    let name = last_segment(head.trim());
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$') {
        return None;
    }
    if transparent(name, lang) {
        return args.into_iter().next();
    }
    let name = match (lang, name) {
        (Language::Python, "List" | "Sequence" | "MutableSequence" | "Iterable" | "Iterator" | "Collection") => "list",
        (Language::Python, "Dict" | "Mapping" | "MutableMapping" | "DefaultDict" | "OrderedDict" | "defaultdict") => "dict",
        (Language::Python, "Set" | "FrozenSet" | "frozenset" | "AbstractSet") => "set",
        (Language::Python, "Tuple" | "tuple") => "()",
        (Language::TypeScript | Language::Tsx | Language::JavaScript, "ReadonlyArray" | "Array") => "[]",
        _ => name,
    };
    // python's `Union[Fees, None]` is a union written as a type
    if lang == Language::Python && name == "Union" {
        let kept: Vec<Ty> = args.into_iter().filter(|t| !nothing_named(&t.name)).collect();
        return match &kept[..] {
            [one] => Some(one.clone()),
            _ => None,
        };
    }
    Some(Ty::of(name, args))
}

// `Name<args>` -> (`Name`, `args`), the brackets the language writes type arguments with
fn generic_split(s: &str, lang: Language) -> Option<(&str, &str)> {
    let open_ch = if matches!(lang, Language::Python | Language::Go) { '[' } else { '<' };
    let open = top_level_find(s, open_ch)?;
    if open == 0 {
        return None;
    }
    let close = matching_close(s, open)?;
    // what follows the arguments must be nothing, or a further path (`Outer<T>::Inner`)
    let after = s[close + 1..].trim();
    if !after.is_empty() {
        return None;
    }
    Some((&s[..open], &s[open + 1..close]))
}

// what follows the last `::`, `.` or `->` outside any brackets
fn last_segment(path: &str) -> &str {
    let mut depth = 0i32;
    let mut cut = 0;
    let bytes = path.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'<' | b'[' | b'(' => depth += 1,
            b'>' | b']' | b')' => depth -= 1,
            b':' if depth == 0 && bytes.get(i + 1) == Some(&b':') => {
                cut = i + 2;
                i += 1;
            }
            b'.' if depth == 0 => cut = i + 1,
            b'-' if depth == 0 && bytes.get(i + 1) == Some(&b'>') => {
                cut = i + 2;
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }
    path[cut..].trim()
}

// `s` cut at `sep` wherever no bracket is open
fn split_top(s: &str, sep: char) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    for (i, c) in s.char_indices() {
        match c {
            '<' | '[' | '(' | '{' => depth += 1,
            '>' if !s[..i].ends_with('-') && !s[..i].ends_with('=') => depth -= 1,
            ']' | ')' | '}' => depth -= 1,
            c if c == sep && depth == 0 => {
                out.push(&s[start..i]);
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

fn top_level_find(s: &str, ch: char) -> Option<usize> {
    let mut depth = 0i32;
    for (i, c) in s.char_indices() {
        if c == ch && depth == 0 {
            return Some(i);
        }
        match c {
            '<' | '[' | '(' | '{' => depth += 1,
            '>' | ']' | ')' | '}' => depth -= 1,
            _ => {}
        }
    }
    None
}

fn top_level_find_str(s: &str, needle: &str) -> Option<usize> {
    let mut depth = 0i32;
    for (i, c) in s.char_indices() {
        if depth == 0 && s[i..].starts_with(needle) {
            return Some(i);
        }
        match c {
            '<' | '[' | '(' | '{' => depth += 1,
            '>' if !s[..i].ends_with('=') => depth -= 1,
            ']' | ')' | '}' => depth -= 1,
            _ => {}
        }
    }
    None
}

// the bracket closing the one opening at byte `open`
fn matching_close(s: &str, open: usize) -> Option<usize> {
    let mut depth = 0i32;
    for (i, c) in s[open..].char_indices() {
        match c {
            '<' | '[' | '(' | '{' => depth += 1,
            '>' if !s[..open + i].ends_with('-') && !s[..open + i].ends_with('=') => {
                depth -= 1;
                if depth == 0 {
                    return Some(open + i);
                }
            }
            ']' | ')' | '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(open + i);
                }
            }
            _ => {}
        }
    }
    None
}

// the bracket opening the one that closes `s`
fn matching_open(s: &str) -> Option<usize> {
    let mut depth = 0i32;
    for (i, c) in s.char_indices().rev() {
        match c {
            '>' | ']' | ')' | '}' => depth += 1,
            '<' | '[' | '(' | '{' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests;
