use super::library::{self, Lib};
use super::*;

fn ty(raw: &str, lang: Language) -> String {
    Ty::parse(raw, lang).map_or_else(|| "-".to_string(), |t| t.to_string())
}

// A written type keeps what it is made of: the element a vector holds is not the vector
#[test]
fn a_written_type_keeps_its_arguments_and_drops_what_only_qualifies_it() {
    for (lang, raw, want) in [
        (Language::Rust, "&mut Option<billing::Client>", "Option<Client>"),
        (Language::Rust, "&'a Vec<Invoice>", "Vec<Invoice>"),
        (Language::Rust, "Box<dyn Store + Send>", "Box<Store>"),
        (Language::Rust, "impl Iterator<Item = Fees>", "Iterator<Fees>"),
        (Language::Rust, "std::collections::HashMap<String, Vec<Fees>>", "HashMap<String, Vec<Fees>>"),
        (Language::Rust, "&[Fees]", "[]<Fees>"),
        (Language::Rust, "[Fees; 4]", "[]<Fees>"),
        (Language::Rust, "(Fees, u8)", "()<Fees, u8>"),
        (Language::Rust, "-> Result<Self>", "Result<Self>"),
        (Language::Rust, "fn(u8) -> Fees", "fn"),
        (Language::Rust, "'a", "-"),
        (Language::Go, "*Ledger", "Ledger"),
        (Language::Go, "[]*Fees", "[]<Fees>"),
        (Language::Go, "map[string]*Fees", "map<string, Fees>"),
        (Language::Go, "<-chan Fees", "chan<Fees>"),
        (Language::Go, "(*Fees, error)", "()<Fees, error>"),
        (Language::Go, "(f *Fees, err error)", "()<Fees, error>"),
        (Language::Go, "billingv1.BillingClient", "BillingClient"),
        (Language::Go, "Box[Fees]", "Box<Fees>"),
        (Language::TypeScript, ": Fees | undefined", "Fees"),
        (Language::TypeScript, "Promise<Fees | null>", "Promise<Fees>"),
        (Language::TypeScript, "Fees[]", "[]<Fees>"),
        (Language::TypeScript, "ReadonlyArray<Fees>", "[]<Fees>"),
        (Language::TypeScript, "Readonly<Fees>", "Fees"),
        (Language::TypeScript, "Fees | Ledger", "-"),
        (Language::TypeScript, "(n: number) => Fees", "fn"),
        (Language::CSharp, "List<Fees>?", "List<Fees>"),
        (Language::CSharp, "Fees[]", "[]<Fees>"),
        (Language::CSharp, "global::Billing.Fees", "Fees"),
        (Language::Cpp, "const std::vector<Fees>&", "vector<Fees>"),
        (Language::Cpp, "std::shared_ptr<Fees>", "shared_ptr<Fees>"),
        (Language::Cpp, "Fees const*", "Fees"),
        (Language::Cpp, "std::array<Fees, 3>", "array<Fees>"),
        (Language::Python, "Optional[Fees]", "Fees"),
        (Language::Python, "list[Fees]", "list<Fees>"),
        (Language::Python, "Dict[str, Fees]", "dict<str, Fees>"),
        (Language::Python, "Fees | None", "Fees"),
        (Language::Python, "\"Fees\"", "Fees"),
        (Language::Zig, "!Fees", "Fees"),
        (Language::Zig, "[]const u8", "[]<u8>"),
    ] {
        assert_eq!(ty(raw, lang), want, "{} `{raw}`", lang.as_str());
    }
}

#[test]
fn a_type_parameter_is_replaced_by_what_stands_for_it() {
    let field = Ty::parse("Option<Vec<T>>", Language::Rust).unwrap();
    let got = field.substitute(&["T".into()], &[Ty::named("Fees")]);
    assert_eq!(got.to_string(), "Option<Vec<Fees>>");
    // a parameter nothing stands for stays what it is
    assert_eq!(field.substitute(&["T".into()], &[]).to_string(), "Option<Vec<T>>");
}

#[test]
fn an_expression_reads_the_way_the_source_spells_it() {
    let e = TyExpr::Is(Ty::named("Ledger")).field("store").method("get").payload().elem().index();
    assert_eq!(e.to_string(), "Ledger.store.get()?[*][_]");
    assert_eq!(TyExpr::Returned("billing::open".into()).to_string(), "billing::open()");
    assert_eq!(e.depth(), 6);
}

fn lib(fam: &str, raw: &str, lang: Language, method: &str) -> String {
    let t = Ty::parse(raw, lang).unwrap();
    match library::method(fam, &t, method) {
        Some(Lib::Returns(t)) => t.to_string(),
        Some(Lib::Opaque) => "opaque".into(),
        Some(Lib::Unknown) => "unknown".into(),
        None => "-".into(),
    }
}

// Each answer is the library's own signature: what `first` on a vector of fees is, a map's `get`, a lock's guard
#[test]
fn the_library_hands_back_what_its_signatures_say() {
    use Language::*;
    for (fam, lang, raw, method, want) in [
        ("rust", Rust, "Vec<Fees>", "first", "Option<Fees>"),
        ("rust", Rust, "Vec<Fees>", "iter", "~iter<Fees>"),
        ("rust", Rust, "Vec<Fees>", "len", "opaque"),
        ("rust", Rust, "Vec<Fees>", "map", "unknown"),
        ("rust", Rust, "Vec<Fees>", "total", "-"),
        ("rust", Rust, "HashMap<String, Fees>", "get", "Option<Fees>"),
        ("rust", Rust, "HashMap<String, Fees>", "values", "~iter<Fees>"),
        ("rust", Rust, "HashMap<String, Fees>", "iter", "~iter<()<String, Fees>>"),
        ("rust", Rust, "HashMap<String, Fees>", "entry", "~entry<String, Fees>"),
        ("rust", Rust, "Option<Fees>", "unwrap", "Fees"),
        ("rust", Rust, "Option<Fees>", "ok_or", "Result<Fees>"),
        ("rust", Rust, "Result<Fees, Error>", "unwrap_err", "Error"),
        ("rust", Rust, "Mutex<Ledger>", "lock", "Result<~guard<Ledger>>"),
        ("rust", Rust, "RefCell<Ledger>", "borrow_mut", "~guard<Ledger>"),
        ("rust", Rust, "Arc<Ledger>", "post", "-"),
        ("c", Cpp, "std::vector<Fees>", "front", "Fees"),
        ("c", Cpp, "std::map<int, Fees>", "at", "Fees"),
        ("c", Cpp, "std::weak_ptr<Fees>", "lock", "shared_ptr<Fees>"),
        ("csharp", CSharp, "List<Fees>", "First", "Fees"),
        ("csharp", CSharp, "List<Fees>", "Where", "IEnumerable<Fees>"),
        ("csharp", CSharp, "List<Fees>", "Select", "unknown"),
        ("js", TypeScript, "Fees[]", "find", "Fees"),
        ("js", TypeScript, "Map<string, Fees>", "get", "Fees"),
        ("python", Python, "dict[str, Fees]", "values", "list<Fees>"),
    ] {
        assert_eq!(lib(fam, raw, lang, method), want, "{fam} {raw}.{method}()");
    }
}

#[test]
fn iterating_indexing_and_awaiting_reach_what_a_value_holds() {
    let t = |raw: &str, lang| Ty::parse(raw, lang).unwrap();
    let show = |x: Option<Ty>| x.map_or("-".to_string(), |t| t.to_string());
    // a map is iterated as key and value pairs in rust, by key in python, and indexed by value everywhere
    assert_eq!(show(library::elem("rust", &t("HashMap<String, Fees>", Language::Rust))), "()<String, Fees>");
    assert_eq!(show(library::elem("python", &t("dict[str, Fees]", Language::Python))), "str");
    assert_eq!(show(library::index("go", &t("map[string]Fees", Language::Go))), "Fees");
    assert_eq!(show(library::elem("go", &t("chan Fees", Language::Go))), "Fees");
    assert_eq!(show(library::elem("csharp", &t("Dictionary<string, Fees>", Language::CSharp))), "KeyValuePair<string, Fees>");
    assert_eq!(show(library::payload("js", &t("Promise<Fees>", Language::TypeScript))), "Fees");
    assert_eq!(show(library::payload("rust", &t("JoinHandle<Fees>", Language::Rust))), "Result<Fees>");
    assert_eq!(show(library::payload("rust", &t("Vec<Fees>", Language::Rust))), "-");
    // pointers stand for what they point at; a vector does not
    assert_eq!(show(library::deref("rust", &t("Arc<Mutex<Ledger>>", Language::Rust))), "Mutex<Ledger>");
    assert_eq!(show(library::deref("c", &t("std::unique_ptr<Fees>", Language::Cpp))), "Fees");
    assert_eq!(show(library::deref("rust", &t("Vec<Fees>", Language::Rust))), "-");
    // a tuple's fields are its items in order
    assert_eq!(show(library::field("rust", &t("(Fees, Ledger)", Language::Rust), "1")), "Ledger");
    assert_eq!(show(library::field("csharp", &t("KeyValuePair<string, Fees>", Language::CSharp), "Value")), "Fees");
}
