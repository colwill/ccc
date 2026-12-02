use super::*;

#[test]
fn rust_imports_are_captured() {
    let src = "use crate::model::{CallSite, Const};\n\
               use crate::{extract, naming};\n\
               use std::path::PathBuf;\n\
               use crate::render as r;\n\
               use crate::languages::*;\n";
    let ex = extract(Language::Rust, src).unwrap();
    let by_module: Vec<(&str, Vec<&str>)> = ex
        .imports
        .iter()
        .map(|i| {
            (
                i.module.as_str(),
                i.names.iter().map(String::as_str).collect(),
            )
        })
        .collect();
    assert_eq!(
        by_module,
        vec![
            ("crate::model", vec!["CallSite", "Const"]),
            ("crate", vec!["extract", "naming"]),
            ("std::path", vec!["PathBuf"]),
            ("crate", vec!["render", "r"]),
            ("crate::languages", vec![]),
        ]
    );
}

#[test]
fn a_crate_root_is_module_declarations_and_re_exports_not_an_empty_file() {
    let src = "//! crate docs\n\
               pub mod scan;\n\
               pub mod serve;\n\
               mod internal;\n\
               pub use scan::{scan, ScanReport};\n\
               pub(crate) use serve::helper;\n\
               pub use internal::*;\n\
               use std::path::PathBuf;\n";
    let ex = extract(Language::Rust, src).unwrap();
    assert_eq!(ex.modules, vec!["scan", "serve", "internal"]);

    let flags: Vec<(&str, bool)> = ex
        .imports
        .iter()
        .map(|i| (i.module.as_str(), i.reexport))
        .collect();
    assert_eq!(
        flags,
        vec![
            ("scan", true),
            ("serve", true),
            ("internal", true),
            ("std::path", false),
        ],
        "`pub use` republishes, a plain `use` only consumes"
    );

    // a glob binds no names but is still a re-export of internal module
    let glob = ex.imports.iter().find(|i| i.module == "internal").unwrap();
    assert!(glob.names.is_empty() && glob.reexport);
}

#[test]
fn python_and_js_imports_are_captured() {
    let py = "import os.path\n\
              from mypkg.util import shrink, grow as g\n";
    let ex = extract(Language::Python, py).unwrap();
    assert_eq!(ex.imports[0].module, "os.path");
    assert_eq!(ex.imports[0].names, vec!["path"]);
    assert_eq!(ex.imports[1].module, "mypkg.util");
    assert_eq!(ex.imports[1].names, vec!["shrink", "grow", "g"]);

    let js = "import def, { a, b as c } from './util/helper';\n";
    let ex = extract(Language::JavaScript, js).unwrap();
    assert_eq!(ex.imports[0].module, "./util/helper");
    assert_eq!(ex.imports[0].names, vec!["def", "a", "b", "c"]);
}

#[test]
fn go_and_cpp_imports_are_captured() {
    let go = "package main\n\
              import (\n\
                  \"fmt\"\n\
                  alias \"path/to/pkg\"\n\
              )\n";
    let ex = extract(Language::Go, go).unwrap();
    assert_eq!(ex.imports[0].module, "fmt");
    assert_eq!(ex.imports[0].names, vec!["fmt"]);
    assert_eq!(ex.imports[1].module, "path/to/pkg");
    assert_eq!(ex.imports[1].names, vec!["alias"]);

    let cpp = "#include \"scan.h\"\n\
               #include <vector>\n\
               using ns::helper;\n";
    let ex = extract(Language::Cpp, cpp).unwrap();
    assert_eq!(ex.imports[0].module, "scan.h");
    assert!(ex.imports[0].names.is_empty());
    assert_eq!(ex.imports[1].module, "vector");
    assert_eq!(ex.imports[2].module, "ns");
    assert_eq!(ex.imports[2].names, vec!["helper"]);
}
