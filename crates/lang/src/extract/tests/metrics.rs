use super::*;

// `defer` and `using` both promise the release happens when exiting scope but
// function slightly differently
#[test]
fn defer_guards_the_release_and_using_guards_the_acquire() {
    let deferred: &[(Language, &str)] = &[
        (
            Language::Zig,
            "pub fn run() void {\n\
             \x20   const f = openFile();\n\
             \x20   defer f.close();\n\
             }\n",
        ),
        (
            Language::Odin,
            "package p\n\
             run :: proc() {\n\
             \x20   h := open(\"x\")\n\
             \x20   defer close(h)\n\
             }\n",
        ),
    ];
    for (lang, src) in deferred {
        let ex = extract(*lang, src).unwrap();
        let f = &ex.funcs[0];
        assert!(
            f.metrics.resources.iter().any(|r| r.acquire),
            "{}: no acquire recorded", lang.as_str()
        );
        let release = f
            .metrics
            .resources
            .iter()
            .find(|r| !r.acquire)
            .unwrap_or_else(|| panic!("{}: no release recorded", lang.as_str()));
        assert!(release.guarded, "{}: release not seen as deferred", lang.as_str());
    }

    // C# `using` wraps the acquisition itself
    let cs = "class C { void Run(string p) { using (var f = File.OpenRead(p)) { } } }\n";
    let ex = extract(Language::CSharp, cs).unwrap();
    let f = ex.funcs.iter().find(|x| x.name == "Run").unwrap();
    let acquire = f.metrics.resources.iter().find(|r| r.acquire).expect("no acquire");
    assert!(acquire.guarded, "csharp: `using` did not guard the acquire");
}

#[test]
fn func_metrics_count_shape_and_literal_trips() {
    let rust = "fn work(a: usize, b: usize) -> usize {\n\
                \x20   let mut t = 0;\n\
                \x20   for i in 0..4 { for j in 0..=b { t += i * j; } }\n\
                \x20   if t > 3 { t -= 1; }\n\
                \x20   t\n\
                }\n";
    let f = &extract(Language::Rust, rust).unwrap().funcs[0];
    assert_eq!(f.metrics.params, 2);
    assert_eq!(f.metrics.branches, 1);
    assert_eq!(f.metrics.loops.len(), 2);
    assert_eq!(f.metrics.max_loop_depth(), 2);
    // `0..4` is countable; `0..=b` depends on a value
    assert_eq!(f.metrics.loops[0].trip, Some(4));
    assert_eq!(f.metrics.loops[1].trip, None);
    assert_eq!(f.metrics.complexity(), 4);
    assert!(!f.metrics.recursive);

    // C-style headers and python ranges resolve the same way
    let go = "package m\nfunc loop() { for i := 0; i <= 7; i++ { use(i) } }\n";
    let g = &extract(Language::Go, go).unwrap().funcs[0];
    assert_eq!(g.metrics.loops[0].trip, Some(8));
    let py = "def loop():\n    for i in range(2, 6):\n        use(i)\n";
    let p = &extract(Language::Python, py).unwrap().funcs[0];
    assert_eq!(p.metrics.loops[0].trip, Some(4));

    // recursion is detected by self-name
    let rec = "fn fact(n: u64) -> u64 { if n < 2 { 1 } else { n * fact(n - 1) } }\n";
    assert!(extract(Language::Rust, rec).unwrap().funcs[0].metrics.recursive);
}

#[test]
fn resource_ops_pair_by_language() {
    let c = "void f() { char* p = (char*)malloc(10); use(p); }\n\
             void g() { char* p = (char*)malloc(10); free(p); }\n";
    let ex = extract(Language::Cpp, c).unwrap();
    let leaky = ex.funcs.iter().find(|f| f.name == "f").unwrap();
    assert_eq!(leaky.metrics.resources.len(), 1);
    assert!(leaky.metrics.resources[0].acquire);
    let paired = ex.funcs.iter().find(|f| f.name == "g").unwrap();
    assert_eq!(paired.metrics.resources.len(), 2);
    assert!(!paired.metrics.resources[1].acquire);

    // python `with` marks the acquire as automatically released
    let py = "def read(p):\n    with open(p) as fh:\n        return fh.read()\n";
    let f = &extract(Language::Python, py).unwrap().funcs[0];
    assert!(f.metrics.resources[0].guarded);
}
