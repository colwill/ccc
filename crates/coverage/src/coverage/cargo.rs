// What cargo builds each crate against, and what a definition lets other code name: two facts that rule a call
// out before any evidence is weighed. A call never lands in a crate its caller's crate is not built against, nor
// on a definition its caller could not name.
use super::{Crates, DefId, Reach};
use crate::languages::Language;
use crate::model::{FileCache, Visibility};
use std::collections::{BTreeMap, BTreeSet};

// One crate's manifest dependencies, each by the name its code calls it: `ccc-core` is `ccc_core`, and a renamed
// dependency is the crate it stands for
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CrateDeps {
    // `[dependencies]`: what its library and binaries are built against
    pub normal: BTreeSet<String>,
    // `[dev-dependencies]`: its tests, benches and examples alone
    pub dev: BTreeSet<String>,
    // `[build-dependencies]`: its build script alone
    pub build: BTreeSet<String>,
}

// Every crate one crate's code is built against: what its manifest names, and what those name in turn - a type
// can come to a crate through another. Its tests add its dev-dependencies; its build script has its own alone.
pub(super) struct Reachable {
    lib: BTreeSet<String>,
    test: BTreeSet<String>,
    build: BTreeSet<String>,
}

// `start`, and every crate it depends on, transitively
fn closure(deps: &BTreeMap<String, CrateDeps>, start: &BTreeSet<String>) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut todo: Vec<&String> = start.iter().collect();
    while let Some(k) = todo.pop() {
        if seen.insert(k.clone()) {
            todo.extend(deps.get(k).into_iter().flat_map(|d| d.normal.iter()));
        }
    }
    seen
}

impl Crates {
    // Read in each crate's dependencies: from here on a file reaches another crate's only where cargo builds the
    // one against the other
    pub fn with_deps(&mut self, deps: &BTreeMap<String, CrateDeps>) {
        self.reaches = deps
            .iter()
            .map(|(name, d)| {
                let test: BTreeSet<String> = d.normal.union(&d.dev).cloned().collect();
                let reach = Reachable { lib: closure(deps, &d.normal), test: closure(deps, &test), build: closure(deps, &d.build) };
                (name.clone(), reach)
            })
            .collect();
    }

    // Can code in file `from` - test code or not - be built against file `to`? Within one crate it always is.
    // Across two, where the caller's crate depends on the other, directly or through what it depends on: its
    // test code - by its place or its `cfg` - on its dev-dependencies too, its build script on its
    // build-dependencies alone.
    // Where either file is in no crate whose manifest was read, nothing is ruled out - a guess would drop a call
    // that runs.
    pub fn may_reach(&self, from: usize, to: usize, test: bool) -> bool {
        let (Some(a), Some(b)) = (self.crate_of(from), self.crate_of(to)) else { return true };
        if a == b {
            return true;
        }
        let Some(r) = self.reaches.get(a) else { return true };
        let built = if self.script.get(from).copied().unwrap_or(false) {
            &r.build
        } else if test || self.dev.get(from).copied().unwrap_or(false) || self.tested.get(from).copied().unwrap_or(false) {
            &r.test
        } else {
            &r.lib
        };
        built.contains(b)
    }

    fn crate_of(&self, file: usize) -> Option<&str> {
        self.of.get(file).and_then(|k| k.as_deref())
    }

    // Are two files built into different crates? Two crates' files are, and so are a crate's own and one of its
    // tests, benches or examples - each a crate of its own that sees only what the library exports. `None` where
    // either is in no crate whose manifest was read.
    fn apart(&self, from: usize, to: usize) -> Option<bool> {
        let (a, b) = (self.crate_of(from)?, self.crate_of(to)?);
        Some(a != b || self.dev.get(from) != self.dev.get(to))
    }
}

impl Reach {
    // `Reach::of`, with what each rust crate depends on read in - see `Crates::with_deps`
    pub fn with_deps(mut self, deps: &BTreeMap<String, CrateDeps>) -> Reach {
        self.crates.with_deps(deps);
        self
    }

    // May code in file `from` - test code or not - name the definition `def`? Not where cargo does not build it
    // against the definition's crate (`Crates::may_reach`), nor past what the definition lets be named
    // (`Visibility`): another crate's private function, an unexported go name in another package, a C `static`
    // in another source file. Rust test code - by its `cfg` or its place - is built into its own crate's tests
    // alone. What nothing says is not ruled out.
    pub fn may_name(&self, caches: &[FileCache], from: usize, (to, k): DefId, test: bool) -> bool {
        if from == to {
            return true;
        }
        let Some(f) = caches[to].funcs.get(k) else { return true };
        let apart = self.crates.apart(from, to);
        let visible = match f.visibility {
            Visibility::Open => true,
            Visibility::Crate => apart != Some(true),
            Visibility::Package => caches[from].rel_path.parent() == caches[to].rel_path.parent(),
            // a header's `static` is compiled into every file including it
            Visibility::File => is_header(&caches[to]),
        };
        // test code - by its `cfg`, or by its place: a `tests.rs` a `#[cfg(test)] mod tests;` pulls in
        let test_only = (f.test_ctx || self.crates.tested.get(to).copied().unwrap_or(false))
            && caches[to].language == Language::Rust
            && apart == Some(true);
        visible && !test_only && self.crates.may_reach(from, to, test)
    }
}

fn is_header(c: &FileCache) -> bool {
    c.rel_path
        .extension()
        .and_then(|e| e.to_str())
        .map_or(true, |e| matches!(e, "h" | "hh" | "hpp" | "hxx" | "inl" | "ipp" | "tpp" | "inc"))
}
