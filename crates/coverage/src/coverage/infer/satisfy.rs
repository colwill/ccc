// Go never says which interfaces a type implements: a type that has every method an interface asks for - by name
// and signature, its own or one an embedded field promotes - is one, wherever either is declared. This reads that
// off what the map holds and nothing past it. An interface whose methods are not all known (it embeds one the map
// does not hold) is matched to no type, since a type with the known ones may lack the rest; a type whose methods
// are not all known (it embeds a library type) is matched only on those that are.
use crate::languages::Language;
use crate::model::FileCache;
use crate::ty::library;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

// a type of the project's by its package - its directory - and its name, or an interface of the library's
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Project(PathBuf, String),
    Library(&'static str),
}

#[derive(Default)]
struct Def {
    interface: bool,
    // a constraint, which lists types (`~int | ~string`): no value is of it, so no call goes through it
    constraint: bool,
    // each method by name, with its signature - `None` where two definitions give it different ones
    methods: BTreeMap<String, Option<String>>,
    embeds: Vec<String>,
}

// a method's signature, unless another definition of it gave a different one
fn add(methods: &mut BTreeMap<String, Option<String>>, name: &str, sig: Option<&str>) {
    let sig = sig.map(str::to_string);
    methods.entry(name.to_string()).and_modify(|s| if *s != sig { *s = None }).or_insert(sig);
}

// Each go type of the project's and an interface it satisfies, by name - `(Mem, Store)`, `(Fault, error)`
pub(super) fn satisfied(caches: &[FileCache]) -> Vec<(String, String)> {
    let mut defs: BTreeMap<(PathBuf, String), Def> = BTreeMap::new();
    for c in caches.iter().filter(|c| c.language == Language::Go) {
        let dir = c.rel_path.parent().unwrap_or(Path::new("")).to_path_buf();
        for t in &c.types {
            let def = defs.entry((dir.clone(), t.name.clone())).or_default();
            if matches!(t.kind.as_str(), "interface" | "constraint") {
                def.interface = true;
                def.constraint |= t.kind == "constraint";
                for m in &t.methods {
                    add(&mut def.methods, &m.name, Some(&m.sig));
                }
            }
        }
        for f in &c.funcs {
            if let Some(owner) = &f.owner {
                add(&mut defs.entry((dir.clone(), owner.clone())).or_default().methods, &f.name, f.sig.as_deref());
            }
        }
        for s in &c.supers {
            defs.entry((dir.clone(), s.ty.clone())).or_default().embeds.push(s.of.clone());
        }
    }
    let mut dirs_of: BTreeMap<&str, Vec<&PathBuf>> = BTreeMap::new();
    for (dir, name) in defs.keys() {
        dirs_of.entry(name.as_str()).or_default().push(dir);
    }
    // what an embedded name from `dir` means: the package's own type, else the one type the project has of the
    // name, else the library's interface. `None`: nothing the map holds, or several it cannot tell apart.
    let resolve = |dir: &Path, name: &str| -> Option<Key> {
        if defs.contains_key(&(dir.to_path_buf(), name.to_string())) {
            return Some(Key::Project(dir.to_path_buf(), name.to_string()));
        }
        match dirs_of.get(name).map(Vec::as_slice) {
            Some([one]) => Some(Key::Project((*one).clone(), name.to_string())),
            Some(_) => None,
            None => library::interfaces("go").find(|n| *n == name).map(Key::Library),
        }
    };
    // Every method `key` has, by name: its own, then each depth of what it embeds, nearest first. A name two give
    // at the same depth is neither's - go rejects the call - unless both are interfaces asking for the same one.
    // `complete`: every embedded name was one the map holds.
    let method_set = |key: &(PathBuf, String)| -> (BTreeMap<String, Option<String>>, bool) {
        let def = &defs[key];
        let mut set = def.methods.clone();
        let mut complete = true;
        let mut seen = BTreeSet::from([Key::Project(key.0.clone(), key.1.clone())]);
        let mut level: Vec<Key> = Vec::new();
        for e in &def.embeds {
            match resolve(&key.0, e) {
                Some(k) => level.push(k),
                None => complete = false,
            }
        }
        for _ in 0..16 {
            if level.is_empty() {
                break;
            }
            let mut found: BTreeMap<String, Vec<Option<String>>> = BTreeMap::new();
            let mut next = Vec::new();
            for k in level {
                if !seen.insert(k.clone()) {
                    continue;
                }
                match &k {
                    Key::Project(dir, name) => {
                        let d = &defs[&(dir.clone(), name.clone())];
                        for (m, s) in &d.methods {
                            found.entry(m.clone()).or_default().push(s.clone());
                        }
                        for e in &d.embeds {
                            match resolve(dir, e) {
                                Some(k) => next.push(k),
                                None => complete = false,
                            }
                        }
                    }
                    Key::Library(name) => {
                        for (m, s) in library::interface("go", name).unwrap_or_default() {
                            found.entry(m.to_string()).or_default().push(Some(s.to_string()));
                        }
                    }
                }
            }
            for (m, sigs) in found {
                if set.contains_key(&m) {
                    continue;
                }
                let one = sigs.windows(2).all(|w| w[0] == w[1]) && (def.interface || sigs.len() == 1);
                set.insert(m, if one { sigs[0].clone() } else { None });
            }
            level = next;
        }
        (set, complete)
    };

    // what each interface asks for, where all of it is known and a value may be of it
    let mut wants: Vec<(String, BTreeMap<String, String>)> = Vec::new();
    for key in defs.iter().filter(|(_, d)| d.interface && !d.constraint).map(|(k, _)| k) {
        let (set, complete) = method_set(key);
        let known: Option<BTreeMap<String, String>> = set.into_iter().map(|(m, s)| Some((m, s?))).collect();
        if let Some(known) = known.filter(|k| complete && !k.is_empty()) {
            wants.push((key.1.clone(), known));
        }
    }
    for name in library::interfaces("go") {
        let methods = library::interface("go", name).unwrap_or_default();
        wants.push((name.to_string(), methods.iter().map(|(m, s)| (m.to_string(), s.to_string())).collect()));
    }
    let mut out = BTreeSet::new();
    for (key, _) in defs.iter().filter(|(_, d)| !d.interface) {
        let (has, _) = method_set(key);
        if has.is_empty() {
            continue;
        }
        for (iface, want) in &wants {
            if want.iter().all(|(m, s)| has.get(m).is_some_and(|h| h.as_deref() == Some(s.as_str()))) {
                out.insert((key.1.clone(), iface.clone()));
            }
        }
    }
    out.into_iter().collect()
}
