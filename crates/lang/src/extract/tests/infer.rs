use super::*;

// how the receiver of each call to `name` is found, as the source would spell it, in source order
fn recv(lang: Language, src: &str, name: &str) -> Vec<String> {
    let ex = extract(lang, src).unwrap();
    ex.calls
        .iter()
        .filter(|c| c.name == name)
        .map(|c| c.recv_type.as_ref().map_or_else(|| "-".to_string(), ToString::to_string))
        .collect()
}

// A value's type follows from where it came from - a field, a method's result, what `?` unwraps - however
// many steps away what is written is
#[test]
fn rust_chains_fields_and_unwrapping_say_where_a_receivers_type_is_written() {
    let src = "impl Server {\n\
               \x20   fn run(&self, xs: Vec<Fees>, m: &HashMap<String, Fees>) {\n\
               \x20       self.store.get(1)?.total();\n\
               \x20       xs.first().unwrap().settle();\n\
               \x20       m[\"eu\"].audit();\n\
               \x20       let w = &xs[0];\n\
               \x20       w.check();\n\
               \x20       let c = s as Ledger;\n\
               \x20       c.post();\n\
               \x20       assert_eq!(make().fees.report(), 3);\n\
               \x20   }\n\
               }\n";
    assert_eq!(recv(Language::Rust, src, "total"), ["Server.store.get()?"]);
    assert_eq!(recv(Language::Rust, src, "settle"), ["Vec<Fees>.first().unwrap()"]);
    assert_eq!(recv(Language::Rust, src, "audit"), ["HashMap<String, Fees>[_]"]);
    assert_eq!(recv(Language::Rust, src, "check"), ["Vec<Fees>[_]"]);
    assert_eq!(recv(Language::Rust, src, "post"), ["Ledger"]);
    assert_eq!(recv(Language::Rust, src, "report"), ["make().fees"], "a chain inside a macro's tokens");
}

// a loop's variable, an `if let`'s and a match arm's pattern, a closure's parameter: each holds what the value it
// is bound from yields - and only inside its own body
#[test]
fn rust_loops_patterns_and_closures_bind_what_their_value_yields() {
    let src = "fn run(xs: Vec<Fees>, m: HashMap<String, Fees>, o: Option<Ledger>) {\n\
               \x20   for (k, v) in m.iter() { v.a(); }\n\
               \x20   if let Some(f) = xs.first() { f.b(); }\n\
               \x20   match o { Some(l) => l.c(), None => {} }\n\
               \x20   xs.iter().filter(|x| x.d()).for_each(|y| y.e());\n\
               \x20   xs.iter().map(|z: &Ledger| z.f());\n\
               \x20   let v = 1;\n\
               \x20   v.a();\n\
               }\n";
    // the second `a` is on a literal: a value of the library's own
    assert_eq!(recv(Language::Rust, src, "a"), ["HashMap<String, Fees>.iter()[*].1", "~lib"]);
    assert_eq!(recv(Language::Rust, src, "b"), ["Vec<Fees>.first()?"]);
    assert_eq!(recv(Language::Rust, src, "c"), ["Option<Ledger>?"]);
    assert_eq!(recv(Language::Rust, src, "d"), ["Vec<Fees>.iter()[*]"]);
    assert_eq!(recv(Language::Rust, src, "e"), ["Vec<Fees>.iter().filter()[*]"]);
    assert_eq!(recv(Language::Rust, src, "f"), ["Ledger"], "a closure parameter's own type wins");
}

// a generic parameter is the bound it is declared with, in the definition and the `impl` around it
#[test]
fn a_generic_parameter_is_typed_by_its_bound() {
    let src = "impl<S: Store> Server<S> {\n\
               \x20   fn run<L>(&self, s: S, l: L) where L: Clone + Ledger { s.get(); l.post(); self.flush(); }\n\
               }\n";
    assert_eq!(recv(Language::Rust, src, "get"), ["Store"]);
    assert_eq!(recv(Language::Rust, src, "post"), ["Ledger"], "the bound that names methods, not a marker");
    assert_eq!(recv(Language::Rust, src, "flush"), ["Server<Store>"]);
}

#[test]
fn go_ranges_switches_and_multiple_values_bind_what_their_value_yields() {
    let src = "package billing\n\
               func (s *Server) Run(xs []Fees, m map[string]*Fees) {\n\
               \tf, err := s.store.Get(1)\n\
               \tf.A()\n\
               \tfor _, x := range xs { x.B() }\n\
               \tif v, ok := m[\"k\"]; ok { v.C() }\n\
               \tswitch t := e.(type) { case *Ledger: t.D() }\n\
               \tg := e.(*Ledger)\n\
               \tg.E()\n\
               \th := make([]Fees, 0)\n\
               \th[0].F()\n\
               }\n";
    assert_eq!(recv(Language::Go, src, "A"), ["Server.store.Get()"]);
    assert_eq!(recv(Language::Go, src, "B"), ["[]<Fees>[_]"]);
    assert_eq!(recv(Language::Go, src, "C"), ["map<string, Fees>[_]"]);
    assert_eq!(recv(Language::Go, src, "D"), ["Ledger"]);
    assert_eq!(recv(Language::Go, src, "E"), ["Ledger"]);
    assert_eq!(recv(Language::Go, src, "F"), ["[]<Fees>[_]"]);
}

#[test]
fn typescript_members_loops_and_callbacks_bind_what_their_value_yields() {
    let src = "class Svc {\n\
               \x20 async run(xs: Fees[], m: Map<string, Fees>) {\n\
               \x20   const a = await this.store.get(1);\n\
               \x20   a.total();\n\
               \x20   for (const x of xs) { x.settle(); }\n\
               \x20   xs.filter((y) => y.ok()).forEach(z => z.post());\n\
               \x20   m.get(\"k\")!.audit();\n\
               \x20 }\n\
               }\n";
    assert_eq!(recv(Language::TypeScript, src, "total"), ["Svc.store.get()?"]);
    assert_eq!(recv(Language::TypeScript, src, "settle"), ["[]<Fees>[*]"]);
    assert_eq!(recv(Language::TypeScript, src, "ok"), ["[]<Fees>[*]"]);
    assert_eq!(recv(Language::TypeScript, src, "post"), ["[]<Fees>.filter()[*]"]);
    assert_eq!(recv(Language::TypeScript, src, "audit"), ["Map<string, Fees>.get()"]);
}

#[test]
fn csharp_cpp_and_python_loops_bind_what_their_value_yields() {
    let cs = "class Svc {\n\
              \x20 Store store;\n\
              \x20 async Task Run(List<Fees> xs) {\n\
              \x20   var a = await store.Get(1);\n\
              \x20   a.Total();\n\
              \x20   foreach (var x in xs) { x.Settle(); }\n\
              \x20   xs.Where(y => y.Ok()).First().Post();\n\
              \x20   this.store.Flush();\n\
              \x20 }\n\
              }\n";
    assert_eq!(recv(Language::CSharp, cs, "Total"), ["Store.Get()?"]);
    assert_eq!(recv(Language::CSharp, cs, "Settle"), ["List<Fees>[*]"]);
    assert_eq!(recv(Language::CSharp, cs, "Ok"), ["List<Fees>[*]"]);
    assert_eq!(recv(Language::CSharp, cs, "Post"), ["List<Fees>.Where().First()"]);
    assert_eq!(recv(Language::CSharp, cs, "Flush"), ["Svc.store"]);

    let cpp = "class Svc {\n\
               \x20 std::vector<Fees> xs;\n\
               \x20 void run(std::map<int, Fees>& m) {\n\
               \x20   for (auto& x : xs) { x.settle(); }\n\
               \x20   for (const auto& [k, v] : m) { v.audit(); }\n\
               \x20   this->store->get(2);\n\
               \x20 }\n\
               };\n";
    assert_eq!(recv(Language::Cpp, cpp, "settle"), ["vector<Fees>[*]"]);
    assert_eq!(recv(Language::Cpp, cpp, "audit"), ["map<int, Fees>[*].1"]);
    // `->` reads through the pointer the field holds; through `this` it is the object itself
    assert_eq!(recv(Language::Cpp, cpp, "get"), ["(*Svc.store)"]);

    let py = "class Svc:\n\
              \x20   def __init__(self, db: Db):\n\
              \x20       self.db = db\n\
              \x20   def run(self, xs: list[Fees]):\n\
              \x20       for x in xs:\n\
              \x20           x.total()\n\
              \x20       self.db.get(1)\n";
    assert_eq!(recv(Language::Python, py, "total"), ["list<Fees>[*]"]);
    assert_eq!(recv(Language::Python, py, "get"), ["Svc.db"]);
}

fn shape(lang: Language, src: &str, name: &str) -> (Vec<String>, Vec<String>, Option<String>) {
    let ex = extract(lang, src).unwrap();
    let t = ex.types.iter().find(|t| t.name == name).unwrap_or_else(|| panic!("no type {name}"));
    let fields = t.fields.iter().map(|f| format!("{}: {}", f.name, f.ty)).collect();
    (t.params.clone(), fields, t.alias_of.as_ref().map(ToString::to_string))
}

// what a value of a type holds, read off its definition - or, where the language declares no fields, what its
// methods assign
#[test]
fn a_type_definition_says_its_parameters_fields_and_what_it_aliases() {
    let rust = "struct Server<'a, S> { store: S, ledger: &'a Ledger }\n\
                struct Pair(Fees, Ledger);\n\
                type Result<T> = std::result::Result<T, Error>;\n";
    assert_eq!(shape(Language::Rust, rust, "Server"), (vec!["S".into()], vec!["store: S".into(), "ledger: Ledger".into()], None));
    assert_eq!(shape(Language::Rust, rust, "Pair").1, ["0: Fees", "1: Ledger"]);
    assert_eq!(shape(Language::Rust, rust, "Result"), (vec!["T".into()], vec![], Some("Result<T, Error>".into())));

    let go = "package b\ntype Server[T any] struct { store *Store; Ledger; items []T }\n";
    assert_eq!(shape(Language::Go, go, "Server"), (vec!["T".into()], vec!["store: Store".into(), "Ledger: Ledger".into(), "items: []<T>".into()], None));

    let ts = "class Svc { private store: Store; ready = new Ledger(); constructor(private readonly db: Db, n: number) { this.cache = make(); } }\n";
    assert_eq!(shape(Language::TypeScript, ts, "Svc").1, ["store: Store", "ready: Ledger", "db: Db", "cache: make()"]);

    let cs = "public class Svc<T> { private Store store; public Ledger Ledger { get; set; } }\n";
    assert_eq!(shape(Language::CSharp, cs, "Svc"), (vec!["T".into()], vec!["store: Store".into(), "Ledger: Ledger".into()], None));

    let py = "class Svc:\n    store: Store\n    def __init__(self):\n        self.ledger = Ledger()\n";
    assert_eq!(shape(Language::Python, py, "Svc").1, ["store: Store", "ledger: Ledger"]);
}

// a name bound inside a block is not in scope after it
#[test]
fn a_binding_holds_in_its_own_scope_alone() {
    let src = "fn run(o: Option<Ledger>, l: Fees) {\n\
               \x20   if let Some(l) = o { l.post(); }\n\
               \x20   l.post();\n\
               \x20   { let l = Ledger::new(); }\n\
               \x20   l.post();\n\
               \x20   let l = l.total();\n\
               }\n";
    assert_eq!(recv(Language::Rust, src, "post"), ["Option<Ledger>?", "Fees", "Fees"]);
    assert_eq!(recv(Language::Rust, src, "total"), ["Fees"], "an initialiser reads the name as it stood before");
}

// What each language writes a type to extend or implement: the outer type an impl is for, never what it holds;
// a base's name without its arguments or path
#[test]
fn a_definition_says_what_its_type_extends_or_implements() {
    let supers = |lang: Language, src: &str| -> Vec<(String, String)> {
        extract(lang, src).unwrap().supers.into_iter().map(|s| (s.ty, s.of)).collect()
    };
    let pairs = |p: &[(&str, &str)]| -> Vec<(String, String)> { p.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect() };
    assert_eq!(
        supers(Language::Rust, "impl<T> Store for Mem<T> {}\nimpl fmt::Display for Fees {}\nimpl Summary for Vec<Fee> {}\nimpl Fees {}\n"),
        pairs(&[("Mem", "Store"), ("Fees", "Display"), ("Vec", "Summary")])
    );
    assert_eq!(
        supers(Language::TypeScript, "class Mem extends Base<T> implements Store, ns.Other<X> {}\ninterface A extends B, C<D> {}\n"),
        pairs(&[("Mem", "Base"), ("Mem", "Store"), ("Mem", "Other"), ("A", "B"), ("A", "C")])
    );
    assert_eq!(supers(Language::JavaScript, "class Mem extends Base {}\n"), pairs(&[("Mem", "Base")]));
    assert_eq!(
        supers(Language::CSharp, "class Mem : Base<T>, IStore, Ns.IOther {}\nrecord R(int X) : Base;\n"),
        pairs(&[("Mem", "Base"), ("Mem", "IStore"), ("Mem", "IOther"), ("R", "Base")])
    );
    assert_eq!(
        supers(Language::Cpp, "class Mem : public Base<int>, private ns::Store {};\n"),
        pairs(&[("Mem", "Base"), ("Mem", "Store")])
    );
    assert_eq!(
        supers(Language::Python, "class Mem(Base, store.Store, metaclass=M):\n    pass\n"),
        pairs(&[("Mem", "Base"), ("Mem", "Store")])
    );
    assert_eq!(
        supers(Language::Go, "package p\ntype Outer struct {\n\tInner\n\t*pkg.Base\n\tname string\n}\ntype RW interface {\n\tReader\n\tWrite()\n}\n"),
        pairs(&[("Outer", "Inner"), ("Outer", "Base"), ("RW", "Reader")])
    );
}

// A go interface lists the methods it asks for, each by what it takes and hands back - names and package
// qualifiers dropped, the type parameters by their place - and a method is written the same way, so the two match
// where Go would match them. An interface that lists types is a constraint, and asks for nothing.
#[test]
fn a_go_interface_and_a_method_say_what_they_take_and_hand_back() {
    let src = "package p\n\
               type Store[V any] interface {\n\tPut(k, v V) error\n\tGet(key string) (val V, ok bool)\n\tAll(f func(string) bool, opts ...billing.Opt)\n\tLog(x interface{})\n}\n\
               type Number interface {\n\t~int | ~float64\n\tString() string\n}\n\
               type Mem[T any] struct{}\n\
               func (m *Mem[T]) Put(key, val T) error { return nil }\n\
               func (m Mem[K]) Get(k string) (K, bool) { var z K; return z, false }\n\
               func Free(n int) {}\n";
    let ex = extract(Language::Go, src).unwrap();
    let ty = |name: &str| ex.types.iter().find(|t| t.name == name).unwrap();
    assert_eq!(ty("Store").kind, "interface");
    let asks: Vec<(&str, &str)> = ty("Store").methods.iter().map(|m| (m.name.as_str(), m.sig.as_str())).collect();
    assert_eq!(
        asks,
        [("Put", "($0,$0)(error)"), ("Get", "(string)($0,bool)"), ("All", "(func(string)bool,...Opt)()"), ("Log", "(any)()")]
    );
    assert_eq!((ty("Number").kind.as_str(), ty("Number").methods.len()), ("constraint", 0));
    assert_eq!(ty("Mem").kind, "struct");
    let sig = |name: &str| ex.funcs.iter().find(|f| f.name == name).unwrap().sig.clone();
    assert_eq!(sig("Put").as_deref(), Some("($0,$0)(error)"));
    assert_eq!(sig("Get").as_deref(), Some("(string)($0,bool)"));
    assert_eq!(sig("Free"), None, "a free function has no type to give it");
    // a constraint's types are no interfaces it embeds
    assert!(ex.supers.iter().all(|s| s.ty != "Number"));
}
