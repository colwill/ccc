// A call's receiver is typed the way the compiler would read it, from the definitions the map holds: through
// fields, the methods of generic types with their arguments in place, the standard library's containers,
// closures and loops over them, `?` and `.await`. What that settles is the only thing the call reaches.
use super::*;

fn covering<'a>(idx: &'a CoverageIndex, caches: &[FileCache], file: &str, name: &str) -> Vec<(&'a str, Evidence)> {
    idx.covering(def(caches, file, name)).iter().map(|r| (r.site.name.as_str(), r.evidence)).collect()
}

// what each call made in `file`'s `name` is known to reach, as `Owner::name` (or the bare name of a free function)
fn reached(caches: &[FileCache], file: &str, name: &str) -> Vec<String> {
    let g = crate::graph::build_graph(caches, &ContractIndex::default());
    let from = g.position(def(caches, file, name)).unwrap();
    let mut out: Vec<String> = g.out[from]
        .iter()
        .map(|&to| {
            let f = g.func(to);
            match &f.owner {
                Some(o) => format!("{o}::{}", f.name),
                None => f.name.clone(),
            }
        })
        .collect();
    out.sort();
    out
}

const FEES: &str = "pub struct Fees;\n\
    impl Fees {\n    pub fn total(&self) -> u32 { 3 }\n}\n\
    pub struct Store<T> { pub items: Vec<T> }\n\
    impl<T> Store<T> {\n    pub fn first(&self) -> Option<&T> { self.items.first() }\n}\n\
    pub struct Ledger { pub store: Store<Fees> }\n\
    pub fn ledger() -> Ledger { Ledger { store: Store { items: Vec::new() } } }\n";

const OTHER: &str = "pub struct Other;\nimpl Other {\n    pub fn total(&self) -> u32 { 4 }\n    pub fn first(&self) -> u32 { 1 }\n}\n";

// A field of what a function returns, a method of a generic type given `Fees`, the option it hands back; the items
// of a vector, by loop and by closure. Each is `Fees`, and `Other::total` - the same name - is reached by none.
#[test]
fn a_chain_a_loop_and_a_closure_are_typed_through_the_definitions() {
    let (_dir, caches) = caches("infer_chain", &[
        ("src/fees.rs", FEES),
        ("src/other.rs", OTHER),
        (
            "tests/fees.rs",
            "use fees::ledger;\n\
             #[test]\nfn chained() {\n    let n = ledger().store.first().unwrap().total();\n}\n\
             #[test]\nfn looped() {\n    let l = ledger();\n    for f in &l.store.items {\n        f.total();\n    }\n}\n\
             #[test]\nfn mapped() {\n    let l = ledger();\n    l.store.items.iter().map(|f| f.total()).count();\n}\n",
        ),
    ]);
    let idx = index(&caches);
    assert_eq!(
        covering(&idx, &caches, "src/fees.rs", "total"),
        [("chained", Evidence::ReceiverType), ("looped", Evidence::ReceiverType), ("mapped", Evidence::ReceiverType)]
    );
    assert_eq!(covering(&idx, &caches, "src/fees.rs", "first"), [("chained", Evidence::ReceiverType)]);
    assert!(!idx.is_covered(def(&caches, "src/other.rs", "total")));
    assert!(!idx.is_covered(def(&caches, "src/other.rs", "first")));
}

// `numbers().push(1)` is the vector's own `push`: a value from outside the project leaves it, whichever of the
// project's methods shares the name. The queue in the vector is the project's.
#[test]
fn a_method_of_a_library_value_reaches_nothing_in_the_project() {
    let (_dir, caches) = caches("infer_outside", &[
        (
            "src/queue.rs",
            "pub struct Queue;\nimpl Queue {\n    pub fn push(&self, n: u32) {}\n}\n\
             pub fn queues() -> Vec<Queue> { Vec::new() }\npub fn numbers() -> Vec<u32> { Vec::new() }\n",
        ),
        (
            "tests/queue.rs",
            "use queue::{numbers, queues};\n\
             #[test]\nfn pushes_a_queue() {\n    queues().first().unwrap().push(1);\n}\n\
             #[test]\nfn pushes_a_number() {\n    let mut ns = numbers();\n    ns.push(1);\n}\n",
        ),
    ]);
    let idx = index(&caches);
    assert_eq!(covering(&idx, &caches, "src/queue.rs", "push"), [("pushes_a_queue", Evidence::ReceiverType)]);
    let g = crate::graph::build_graph(&caches, &ContractIndex::default());
    let push = g.position(def(&caches, "src/queue.rs", "push")).unwrap();
    let number = g.position(def(&caches, "tests/queue.rs", "pushes_a_number")).unwrap();
    assert!(!g.into[push].contains(&number) && !g.maybe_into[push].contains(&number));
}

// A trait of the project's, implemented for the library's `Vec`: `v.summary()` is that implementation, while
// `v.len()` stays the vector's own
#[test]
fn a_project_trait_on_a_library_type_is_reached_through_it() {
    let (_dir, caches) = caches("infer_ext_trait", &[
        ("src/summary.rs", "pub trait Summary {\n    fn summary(&self) -> String;\n}\n"),
        (
            "src/fees.rs",
            "pub struct Fees;\nimpl Summary for Vec<Fees> {\n    fn summary(&self) -> String { String::new() }\n}\n\
             pub fn len(n: u32) -> u32 { n }\n\
             pub fn report(v: Vec<Fees>) -> usize {\n    v.summary();\n    v.len()\n}\n",
        ),
    ]);
    assert_eq!(reached(&caches, "src/fees.rs", "report"), ["Vec::summary"]);
}

// An `async fn` hands back a future of what it writes: `.await` gives the option, `unwrap` the fees
#[test]
fn an_awaited_call_is_typed_by_what_the_future_holds() {
    let (_dir, caches) = caches("infer_async", &[
        ("src/fees.rs", "pub struct Fees;\nimpl Fees {\n    pub fn total(&self) -> u32 { 3 }\n}\n\
                         pub async fn open() -> Option<Fees> { None }\n"),
        ("src/other.rs", OTHER),
        ("src/run.rs", "use crate::fees::open;\npub async fn run() -> u32 {\n    open().await.unwrap().total()\n}\n"),
    ]);
    assert_eq!(reached(&caches, "src/run.rs", "run"), ["Fees::total", "open"]);
}

// `Shape::Circle(..)` is a `Shape`, not a type called `Circle`
#[test]
fn an_enum_variant_is_a_value_of_its_enum() {
    let (_dir, caches) = caches("infer_variant", &[(
        "src/shape.rs",
        "pub enum Shape {\n    Circle(f64),\n}\nimpl Shape {\n    pub fn area(&self) -> f64 { 0.0 }\n}\n\
         pub fn run() -> f64 {\n    Shape::Circle(1.0).area()\n}\n",
    )]);
    assert_eq!(reached(&caches, "src/shape.rs", "run"), ["Shape::area"]);
}

// c++ `->` reaches what a smart pointer points at; `.reset()` is the pointer's own
#[test]
fn a_cpp_arrow_reaches_through_the_pointer_and_a_dot_stays_on_it() {
    let (_dir, caches) = caches("infer_cpp", &[
        ("ledger.hpp", "class Ledger {\npublic:\n    void post(int n) {}\n    void reset() {}\n};\n"),
        (
            "run.cpp",
            "#include \"ledger.hpp\"\n#include <memory>\n\
             void run(std::shared_ptr<Ledger> l) {\n    l->post(1);\n    l.reset();\n}\n",
        ),
    ]);
    assert_eq!(reached(&caches, "run.cpp", "run"), ["Ledger::post"]);
}

// a typescript class's field, declared with the project's type
#[test]
fn a_typescript_field_is_typed_by_its_declaration() {
    let (_dir, caches) = caches("infer_ts", &[
        ("src/log.ts", "export class Log {\n  error(m: string) {}\n}\n"),
        ("src/other.ts", "export class Other {\n  error(m: string) {}\n}\n"),
        (
            "src/panel.ts",
            "import { Log } from './log';\n\
             export class Panel {\n  private log: Log;\n  constructor(log: Log) { this.log = log; }\n  \
             fail() {\n    this.log.error('x');\n  }\n}\n",
        ),
    ]);
    assert_eq!(reached(&caches, "src/panel.ts", "fail"), ["Log::error"]);
}

// go: ranging over what a function returns hands out its elements
#[test]
fn a_go_range_is_typed_by_the_slice_it_walks() {
    let (_dir, caches) = caches("infer_go", &[
        (
            "billing/ledger.go",
            "package billing\n\ntype Ledger struct{}\n\nfunc (l *Ledger) Post(n int) {}\n\n\
             func Ledgers() []*Ledger { return nil }\n\nfunc Run() {\n\tfor _, l := range Ledgers() {\n\t\tl.Post(1)\n\t}\n}\n",
        ),
        ("audit/log.go", "package audit\n\ntype Log struct{}\n\nfunc (g *Log) Post(n int) {}\n"),
    ]);
    assert_eq!(reached(&caches, "billing/ledger.go", "Run"), ["Ledger::Post", "Ledgers"]);
}

// A C# extension method is owned by the type it extends, as it is called: `services.AddApp()` reaches it, and the
// library's own `AddSingleton` reaches nothing of the project's
#[test]
fn a_csharp_extension_method_is_reached_through_the_type_it_extends() {
    let (_dir, caches) = caches("infer_cs_ext", &[
        (
            "Ext.cs",
            "namespace App;\npublic static class Ext {\n    \
             public static IServiceCollection AddApp(this IServiceCollection s) { return s; }\n}\n",
        ),
        (
            "Startup.cs",
            "namespace App;\npublic class Startup {\n    public void Configure(IServiceCollection services) {\n        \
             services.AddApp();\n        services.AddSingleton();\n    }\n    public void AddSingleton() {}\n}\n",
        ),
    ]);
    assert_eq!(reached(&caches, "Startup.cs", "Configure"), ["IServiceCollection::AddApp"]);
}


// A call through a trait reaches its declaration, and each implementation is one it may reach - which runs is the
// value's to say. A call on the implementing type reaches the trait's default where the type does not define it.
#[test]
fn a_call_through_a_trait_may_reach_each_implementation() {
    let (_dir, caches) = caches("infer_dispatch", &[
        (
            "src/store.rs",
            "pub trait Store {\n    fn get(&self) -> u32;\n    fn describe(&self) -> String { String::new() }\n}\n\
             pub struct Mem;\nimpl Store for Mem {\n    fn get(&self) -> u32 { 1 }\n}\n\
             pub struct Disk;\nimpl Store for Disk {\n    fn get(&self) -> u32 { 2 }\n    fn describe(&self) -> String { String::new() }\n}\n\
             pub fn read(s: &dyn Store) -> u32 {\n    s.get()\n}\n\
             pub fn name(m: &Mem) -> String {\n    m.describe()\n}\n",
        ),
        (
            "tests/store.rs",
            "use store::{read, Mem};\n#[test]\nfn reads() {\n    let m = Mem;\n    m.get();\n}\n",
        ),
    ]);
    let g = crate::graph::build_graph(&caches, &ContractIndex::default());
    let named = |file: &str, owner: &str, name: &str| -> usize {
        let fi = caches.iter().position(|c| path_str(&c.rel_path) == file).unwrap();
        let ki = caches[fi].funcs.iter().position(|f| f.name == name && f.owner.as_deref() == Some(owner)).unwrap();
        g.position((fi, ki)).unwrap()
    };
    let read = g.position(def(&caches, "src/store.rs", "read")).unwrap();
    let get = |owner: &str| named("src/store.rs", owner, "get");
    assert!(g.out[read].contains(&get("Store")), "the trait's declaration is what the call names");
    for imp in ["Mem", "Disk"] {
        assert!(!g.out[read].contains(&get(imp)), "{imp}::get is not known to run");
        assert!(g.maybe_into[get(imp)].contains(&read), "{imp}::get may run");
    }
    // `Mem` has no `describe` of its own: the trait's default is what runs, and `Disk`'s is nothing to it
    let name = g.position(def(&caches, "src/store.rs", "name")).unwrap();
    let describe = |owner: &str| named("src/store.rs", owner, "describe");
    assert!(g.out[name].contains(&describe("Store")));
    assert!(!g.out[name].contains(&describe("Disk")) && !g.maybe_into[describe("Disk")].contains(&name));
    // the test calls `Mem`'s own `get`, and covers nothing else
    let idx = index(&caches);
    let fi = caches.iter().position(|c| path_str(&c.rel_path) == "src/store.rs").unwrap();
    let covered: Vec<&str> = caches[fi]
        .funcs
        .iter()
        .enumerate()
        .filter(|&(k, _)| idx.is_covered((fi, k)))
        .map(|(_, f)| f.owner.as_deref().unwrap_or(&f.name))
        .collect();
    assert_eq!(covered, ["Mem"]);
}

// A TypeScript class inherits its base's method, and a subclass's override is one a call on the base may reach
#[test]
fn a_typescript_subclass_inherits_and_overrides() {
    let (_dir, caches) = caches("infer_ts_dispatch", &[(
        "src/shapes.ts",
        "export class Shape {\n  area(): number { return 0; }\n  name(): string { return ''; }\n}\n\
         export class Square extends Shape {\n  area(): number { return 1; }\n}\n\
         export function size(s: Shape): number {\n  return s.area();\n}\n\
         export function label(q: Square): string {\n  return q.name();\n}\n",
    )]);
    assert_eq!(reached(&caches, "src/shapes.ts", "size"), ["Shape::area"]);
    assert_eq!(reached(&caches, "src/shapes.ts", "label"), ["Shape::name"]);
    let g = crate::graph::build_graph(&caches, &ContractIndex::default());
    let size = g.position(def(&caches, "src/shapes.ts", "size")).unwrap();
    let square_area = caches[0].funcs.iter().position(|f| f.name == "area" && f.owner.as_deref() == Some("Square")).unwrap();
    assert!(g.maybe_into[g.position((0, square_area)).unwrap()].contains(&size));
}


// what each call made in `file`'s `name` may reach - a definition that runs when the value is of one type of
// several - as `Owner::name`
fn may_reach(caches: &[FileCache], file: &str, name: &str) -> Vec<String> {
    let g = crate::graph::build_graph(caches, &ContractIndex::default());
    let from = g.position(def(caches, file, name)).unwrap();
    let mut out: Vec<String> = (0..g.nodes.len())
        .filter(|&to| g.maybe_into[to].contains(&from))
        .map(|to| format!("{}::{}", g.func(to).owner.as_deref().unwrap_or("-"), g.func(to).name))
        .collect();
    out.sort();
    out
}

const GO_STORE: &str = "package store\n\n\
    type Store interface {\n\tPut(key string, val []byte) error\n\tGet(key string) ([]byte, error)\n}\n\n\
    func Save(s Store) error {\n\treturn s.Put(\"k\", nil)\n}\n\n\
    func Load(s Store) {\n\ts.Get(\"k\")\n}\n\n\
    func Describe(err error) string {\n\treturn err.Error()\n}\n";

const GO_TYPES: &str = "package store\n\n\
    type Mem struct{}\n\n\
    func (m *Mem) Put(key string, val []byte) error { return nil }\n\
    func (m *Mem) Get(key string) ([]byte, error) { return nil, nil }\n\n\
    type Logged struct {\n\t*Mem\n}\n\n\
    func (l *Logged) Put(k string, v []byte) error { return nil }\n\n\
    type Disk struct{}\n\n\
    func (d Disk) Put(key string, val string) error { return nil }\n\
    func (d Disk) Get(key string) ([]byte, error) { return nil, nil }\n\n\
    type Half struct{}\n\n\
    func (h Half) Put(key string, val []byte) error { return nil }\n\n\
    type Fault struct{}\n\n\
    func (f *Fault) Error() string { return \"\" }\n\n\
    type Code int\n\n\
    func (c Code) Error() int { return 0 }\n";

// Go says nothing of which interfaces a type implements. A type with every method an interface asks for - by name
// and signature, its own or one an embedded field gives it - is one a value of the interface may be, and a call
// through it may reach that type's method. `Disk` has the names but not `Put`'s signature, `Half` not every
// method: neither is reached. Go's own `error` is no different: `Fault` is one, `Code`'s `Error` returns an int.
#[test]
fn a_go_type_satisfies_an_interface_by_the_methods_it_has() {
    let (_dir, caches) = caches("infer_go_iface", &[("store/store.go", GO_STORE), ("store/types.go", GO_TYPES)]);
    assert_eq!(reached(&caches, "store/store.go", "Save"), Vec::<String>::new(), "the interface runs nothing itself");
    assert_eq!(may_reach(&caches, "store/store.go", "Save"), ["Logged::Put", "Mem::Put"]);
    // `Logged` has `Get` through the `Mem` it embeds: a `Logged` behind a `Store` runs `Mem`'s
    assert_eq!(may_reach(&caches, "store/store.go", "Load"), ["Mem::Get"]);
    assert_eq!(may_reach(&caches, "store/store.go", "Describe"), ["Fault::Error"]);
}

// A test that calls through a go interface may cover each implementation - and covers none of them for certain
#[test]
fn a_test_through_a_go_interface_may_cover_each_implementation() {
    let (_dir, caches) = caches("infer_go_iface_cover", &[
        ("store/store.go", GO_STORE),
        ("store/types.go", GO_TYPES),
        (
            "store/store_test.go",
            "package store\n\nimport \"testing\"\n\nfunc TestPut(t *testing.T) {\n\tvar s Store = &Mem{}\n\ts.Put(\"k\", nil)\n}\n",
        ),
    ]);
    let idx = index(&caches);
    let fi = caches.iter().position(|c| path_str(&c.rel_path) == "store/types.go").unwrap();
    let put = |owner: &str| (fi, caches[fi].funcs.iter().position(|f| f.name == "Put" && f.owner.as_deref() == Some(owner)).unwrap());
    for owner in ["Mem", "Logged"] {
        assert!(!idx.is_covered(put(owner)), "{owner}::Put is not known to run");
        assert!(idx.maybe(put(owner)).iter().any(|r| r.site.name == "TestPut"), "{owner}::Put may run");
    }
    for owner in ["Disk", "Half"] {
        assert!(idx.maybe(put(owner)).is_empty(), "{owner} is no Store");
    }
}
