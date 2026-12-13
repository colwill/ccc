use super::*;

#[test]
fn csharp_methods_are_owned_and_an_extension_binds_the_type_it_extends() {
    let src = "public class Client { public int Id; }\n\
               public static class Ext {\n\
               \x20   public static int Charge(this Client c, int amt) { return amt; }\n\
               }\n\
               public class Box<T> {\n\
               \x20   public T Get<U>(U key) { return default(T); }\n\
               }\n";
    let ex = extract(Language::CSharp, src).unwrap();
    let charge = ex.funcs.iter().find(|f| f.name == "Charge").unwrap();
    // declared inside `Ext`, but it extends `Client` - and `Client` is the
    // type a call through a receiver will name
    assert_eq!(charge.owner.as_deref(), Some("Client"));
    // a generic method is an ordinary method with an ordinary return type
    let get = ex.funcs.iter().find(|f| f.name == "Get").unwrap();
    assert_eq!(get.owner.as_deref(), Some("Box"));
    assert_eq!(get.ret.as_deref(), Some("T"));
}

// the type layer `changes` resolves calls through: definitions, method
// owners, parameter types, module identities, and receiver types
#[test]
fn typed_languages_expose_types_owners_and_receivers() {
    let rust = "pub struct Client { id: u64 }\n\
                pub trait Pay { fn pay(&self); }\n\
                impl Client {\n\
                \x20   pub fn charge(&self, cents: u64) -> u64 { cents }\n\
                }\n\
                fn run(c: &Client) -> u64 {\n\
                \x20   let other = Client::new();\n\
                \x20   other.charge(1) + c.charge(2)\n\
                }\n";
    let ex = extract(Language::Rust, rust).unwrap();
    let kinds: Vec<(&str, &str)> = ex
        .types
        .iter()
        .map(|t| (t.name.as_str(), t.kind.as_str()))
        .collect();
    assert_eq!(kinds, vec![("Client", "struct"), ("Pay", "trait")]);
    let charge = ex.funcs.iter().find(|f| f.name == "charge").unwrap();
    assert_eq!(charge.owner.as_deref(), Some("Client"));
    assert_eq!(charge.param_types, vec!["Client", "u64"]);
    // both receivers resolve: one from a parameter, one from a constructor
    let calls: Vec<(&str, Option<String>)> = ex
        .calls
        .iter()
        .filter(|c| c.name == "charge")
        .map(|c| (c.name.as_str(), shown(&c.recv_type)))
        .collect();
    assert_eq!(calls, vec![("charge", Some("Client".into())), ("charge", Some("Client".into()))]);

    let go = "package billing\n\
              type Ledger struct { n int }\n\
              func (l *Ledger) Charge(c int) int { return c }\n\
              func run() int {\n\
              \tvar led Ledger\n\
              \treturn led.Charge(1)\n\
              }\n";
    let ex = extract(Language::Go, go).unwrap();
    assert_eq!(ex.modules, vec!["billing"]);
    assert!(ex.types.iter().any(|t| t.name == "Ledger"));
    let m = ex.funcs.iter().find(|f| f.name == "Charge").unwrap();
    assert_eq!(m.owner.as_deref(), Some("Ledger"));
    let call = ex.calls.iter().find(|c| c.name == "Charge").unwrap();
    assert_eq!(shown(&call.recv_type).as_deref(), Some("Ledger"));

    let ts = "export class Gateway { send(n: number): void {} }\n\
              export interface Wire { id: string }\n\
              function go(): void {\n\
              \x20 const g = new Gateway();\n\
              \x20 g.send(1);\n\
              }\n";
    let ex = extract(Language::TypeScript, ts).unwrap();
    assert!(ex.types.iter().any(|t| t.name == "Gateway" && t.kind == "class"));
    assert!(ex.types.iter().any(|t| t.name == "Wire" && t.kind == "interface"));
    let call = ex.calls.iter().find(|c| c.name == "send").unwrap();
    assert_eq!(shown(&call.recv_type).as_deref(), Some("Gateway"));

    let cpp = "namespace billing {\n\
               class Account { public: double debit(double a); };\n\
               double run() { Account acct; return acct.debit(1.0); }\n\
               }\n";
    let ex = extract(Language::Cpp, cpp).unwrap();
    assert_eq!(ex.modules, vec!["billing"]);
    assert!(ex.types.iter().any(|t| t.name == "Account"));
    let call = ex.calls.iter().find(|c| c.name == "debit").unwrap();
    assert_eq!(shown(&call.recv_type).as_deref(), Some("Account"));
}

// a receiver as the source would spell how its type is found
fn shown(t: &Option<TyExpr>) -> Option<String> {
    t.as_ref().map(ToString::to_string)
}

// the receiver type each call to `name` was given, in source order
fn receivers(lang: Language, src: &str, name: &str) -> Vec<Option<String>> {
    let ex = extract(lang, src).unwrap();
    ex.calls.iter().filter(|c| c.name == name).map(|c| shown(&c.recv_type)).collect()
}

// Go spells a struct with braces and a constructor as a call: `NewLedger()` is a `Ledger`, never a type
// called `NewLedger`. A call's result binds a marker `coverage` resolves once it knows every return type.
#[test]
fn go_constructors_and_call_results_type_their_locals() {
    let src = "package billing\n\
               func run() {\n\
               \tl := NewLedger()\n\
               \tl.Post(1)\n\
               \tq := billing.NewQueue(4)\n\
               \tq.Push(1)\n\
               \tf, err := store.Open()\n\
               \tf.Close()\n\
               \tm := makeFees()\n\
               \tm.Total()\n\
               \to, _ := Open()\n\
               \to.Close()\n\
               \ts := Ledger{}\n\
               \ts.Post(2)\n\
               }\n";
    assert_eq!(receivers(Language::Go, src, "Post"), vec![Some("Ledger".into()), Some("Ledger".into())]);
    assert_eq!(receivers(Language::Go, src, "Push"), vec![Some("Queue".into())]);
    // `(value, error)`: the first name holds the value
    assert_eq!(receivers(Language::Go, src, "Close"), vec![Some("store.Open()".into()), Some("Open()".into())]);
    assert_eq!(receivers(Language::Go, src, "Total"), vec![Some("makeFees()".into())]);
}

#[test]
fn rust_call_results_and_macro_arguments_type_their_receivers() {
    let src = "fn run() -> Result<(), E> {\n\
               \x20   let q = make_fees()?;\n\
               \x20   q.total();\n\
               \x20   let fees = Fees::new();\n\
               \x20   assert_eq!(fees.total(), 3);\n\
               \x20   let (a, b) = pair();\n\
               \x20   a.total();\n\
               \x20   Ok(())\n\
               }\n";
    assert_eq!(
        receivers(Language::Rust, src, "total"),
        vec![Some("make_fees()?".into()), Some("Fees".into()), Some("pair().0".into())],
        "what a call's result carries, a call inside `assert_eq!`, and the first of what a call returns"
    );
}

#[test]
fn python_assignments_and_annotated_parameters_type_receivers() {
    let src = "def run(ledger: Ledger, n):\n\
               \x20   f = Fees()\n\
               \x20   f.total()\n\
               \x20   ledger.post(n)\n\
               \x20   g = make_fees()\n\
               \x20   g.total()\n";
    assert_eq!(receivers(Language::Python, src, "total"), vec![Some("Fees".into()), Some("make_fees()".into())]);
    assert_eq!(receivers(Language::Python, src, "post"), vec![Some("Ledger".into())]);
}

#[test]
fn csharp_locals_and_fields_type_receivers() {
    let src = "public class Billing {\n\
               \x20   private Ledger ledger;\n\
               \x20   public void Run() {\n\
               \x20       var f = new Fees();\n\
               \x20       f.Total();\n\
               \x20       Fees g = new();\n\
               \x20       g.Total();\n\
               \x20       ledger.Post(1);\n\
               \x20   }\n\
               }\n";
    assert_eq!(receivers(Language::CSharp, src, "Total"), vec![Some("Fees".into()), Some("Fees".into())]);
    assert_eq!(receivers(Language::CSharp, src, "Post"), vec![Some("Ledger".into())]);
}

#[test]
fn cpp_auto_reads_the_initialiser() {
    let src = "void run() {\n\
               \x20 auto f = Fees{};\n\
               \x20 f.total();\n\
               \x20 auto g = make_fees();\n\
               \x20 g.total();\n\
               }\n";
    assert_eq!(receivers(Language::Cpp, src, "total"), vec![Some("Fees".into()), Some("make_fees()".into())]);
}

#[test]
fn type_names_normalise_to_their_definition() {
    for (raw, want) in [
        ("&mut Option<billing::Client>", "Client"),
        ("Vec<Invoice>", "Invoice"),
        ("std::shared_ptr<Account>", "Account"),
        ("Promise<Gateway>", "Gateway"),
        ("[]Ledger", "Ledger"),
        ("Ledger[]", "Ledger"),
        (": Wire", "Wire"),
        ("*const Client", "Client"),
        ("u64", "u64"),
    ] {
        assert_eq!(normalize_type(raw), want, "normalising {raw}");
    }
}
