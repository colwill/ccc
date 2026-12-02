use super::*;
use crate::changes::init::init_config;
use crate::changes::manifests::{manifest_files, uncovered};
use crate::changes::services::{assign, build_matchers};
use crate::config::{ChangesConfig, CONFIG_NAME};
use std::path::PathBuf;

// a scratch tree of `files`, removed and rebuilt on every run
fn tree(tag: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ccc-detect-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    for (rel, text) in files {
        let p = dir.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }
    dir
}

fn services(plan: &Plan) -> Vec<(&str, Kind, Vec<&str>)> {
    plan.services
        .iter()
        .map(|u| (u.name.as_str(), u.kind, u.patterns.iter().map(String::as_str).collect()))
        .collect()
}

// every file in the tree belongs to one service at most: overlapping patterns
// would test a nested project on its parent's behalf
fn assert_disjoint(root: &Path, plan: &Plan) {
    let matchers = build_matchers(&plan.map()).unwrap();
    for f in walk(root).files() {
        let owners = assign(&matchers, f);
        assert!(owners.len() <= 1, "{f} is in {owners:?}");
    }
}

const SHOP: &[(&str, &str)] = &[
    ("pkg/money/money.go", "package money\n\nfunc Round(c int) int { return c }\n"),
    ("pkg/money/money_test.go", "package money\n"),
    ("services/billing/charge.go", "package billing\n"),
    ("services/gateway/checkout.go", "package gateway\n"),
    ("services/inventory/stock.go", "package inventory\n"),
    ("e2e/checkout_test.go", "package e2e\n"),
];

#[test]
fn one_go_module_splits_along_its_service_directories() {
    let mut files = SHOP.to_vec();
    files.push(("go.mod", "module example.com/shop\n\ngo 1.22\n"));
    let root = tree("gomono", &files);
    let plan = detect(&root).unwrap();
    assert_eq!(
        services(&plan),
        vec![
            ("billing", Kind::Service, vec!["services/billing"]),
            ("e2e", Kind::Tests, vec!["e2e"]),
            ("gateway", Kind::Service, vec!["services/gateway"]),
            ("inventory", Kind::Service, vec!["services/inventory"]),
            ("money", Kind::Library, vec!["pkg/money"]),
        ]
    );
    assert!(plan.layout.monorepo);
    assert_eq!(plan.layout.confidence, "medium");
    assert!(plan.left_out.iter().any(|l| l.starts_with("go.mod (`example.com/shop`)")), "{:?}", plan.left_out);
    assert_disjoint(&root, &plan);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_module_per_service_names_each_from_its_go_mod() {
    let mut files = SHOP.to_vec();
    files.extend([
        ("go.work", "go 1.22\n\nuse (\n\t./e2e\n\t./pkg/money\n\t./services/billing\n\t./services/gateway\n\t./services/inventory\n)\n"),
        ("e2e/go.mod", "module example.com/shop/e2e\n"),
        ("pkg/money/go.mod", "module example.com/shop/pkg/money\n"),
        // a major version is not the name
        ("services/billing/go.mod", "module example.com/shop/services/billing/v2\n"),
        ("services/gateway/go.mod", "module example.com/shop/services/gateway\n"),
        ("services/inventory/go.mod", "module example.com/shop/services/inventory\n"),
    ]);
    let root = tree("gomulti", &files);
    let plan = detect(&root).unwrap();
    let names: Vec<&str> = plan.services.iter().map(|u| u.name.as_str()).collect();
    assert_eq!(names, vec!["billing", "e2e", "gateway", "inventory", "money"]);
    assert_eq!(plan.map()["billing"], vec!["services/billing"]);
    assert_eq!(plan.layout.confidence, "high");
    assert!(plan.layout.reasons.contains(&"go.work uses 5 module(s)".to_string()), "{:?}", plan.layout.reasons);
    assert!(plan.left_out.iter().any(|l| l.starts_with("go.work:")));
    assert_disjoint(&root, &plan);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn one_project_keeps_its_directories_together() {
    let root = tree(
        "pyone",
        &[
            ("pyproject.toml", "[project]\nname = \"acme-tools\"\nversion = \"1\"\n"),
            ("acme_tools/__init__.py", ""),
            ("acme_tools/cli.py", "def main(): pass\n"),
            ("tests/test_cli.py", "def test_main(): pass\n"),
            ("scripts/release.py", "print('release')\n"),
        ],
    );
    let plan = detect(&root).unwrap();
    assert_eq!(
        services(&plan),
        vec![
            ("acme-tools", Kind::Library, vec!["acme_tools", "pyproject.toml", "tests"]),
            ("scripts", Kind::Tool, vec!["scripts"]),
        ]
    );
    assert!(!plan.layout.monorepo);
    assert_eq!(plan.layout.confidence, "low");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn nested_projects_are_cut_out_of_their_parents() {
    let root = tree(
        "nested",
        &[
            ("Cargo.toml", "[package]\nname = \"app\"\n\n[workspace]\nmembers = [\"crates/*\"]\n"),
            ("src/main.rs", "fn main() {}\n"),
            ("crates/core/Cargo.toml", "[package]\nname = \"app-core\"\n"),
            ("crates/core/src/lib.rs", "pub fn f() {}\n"),
            ("services/billing/go.mod", "module example.com/billing\n"),
            ("services/billing/main.go", "package main\n"),
            ("services/billing/internal/store.go", "package internal\n"),
            ("services/billing/sdk/go.mod", "module example.com/billing/sdk\n"),
            ("services/billing/sdk/client.go", "package sdk\n"),
        ],
    );
    let plan = detect(&root).unwrap();
    assert_eq!(
        services(&plan),
        vec![
            ("app", Kind::Tool, vec!["Cargo.toml", "src"]),
            ("app-core", Kind::Library, vec!["crates/core"]),
            (
                "billing",
                Kind::Service,
                vec!["services/billing/go.mod", "services/billing/internal", "services/billing/main.go"]
            ),
            ("sdk", Kind::Library, vec!["services/billing/sdk"]),
        ]
    );
    let billing = plan.services.iter().find(|u| u.name == "billing").unwrap();
    assert!(billing.why.iter().any(|w| w.contains("leaves out services/billing/sdk")), "{:?}", billing.why);
    assert_disjoint(&root, &plan);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn workspaces_and_compose_shape_services_and_suggest_relatives() {
    let root = tree(
        "jsws",
        &[
            ("package.json", r#"{"name": "acme", "private": true, "workspaces": ["apps/*", "packages/*"]}"#),
            ("apps/web/package.json", r#"{"name": "@acme/web", "scripts": {"start": "next start"}}"#),
            ("apps/web/src/index.ts", "export const x = 1;\n"),
            ("packages/ui/package.json", r#"{"name": "@acme/ui"}"#),
            ("packages/ui/index.ts", "export const y = 2;\n"),
            ("services/api/requirements.txt", "flask\n"),
            ("services/api/app.py", "app = None\n"),
            ("services/api/Dockerfile", "FROM python:3\n"),
            ("services/worker/requirements.txt", "celery\n"),
            ("services/worker/tasks.py", "def run(): pass\n"),
            (
                "docker-compose.yml",
                "services:\n  web:\n    build: ./apps/web\n    environment:\n      - API_URL=http://api:8000\n    depends_on:\n      - api\n  api:\n    build:\n      context: .\n      dockerfile: services/api/Dockerfile\n    depends_on:\n      db:\n        condition: service_healthy\n  worker:\n    build: services/worker\n    environment:\n      API_ADDR: api:8000\n      LOG_LEVEL: debug\n  db:\n    image: postgres:16\n",
            ),
        ],
    );
    let plan = detect(&root).unwrap();
    assert_eq!(
        services(&plan),
        vec![
            ("api", Kind::Service, vec!["services/api"]),
            ("ui", Kind::Library, vec!["packages/ui"]),
            ("web", Kind::Service, vec!["apps/web"]),
            ("worker", Kind::Service, vec!["services/worker"]),
        ]
    );
    let api = plan.services.iter().find(|u| u.name == "api").unwrap();
    assert!(api.why.contains(&"service: services/api/Dockerfile deploys it".to_string()), "{:?}", api.why);
    assert_eq!(
        plan.relatives,
        vec![
            Relative {
                from: "web".into(),
                to: "api".into(),
                why: "docker-compose.yml: `web` sets API_URL=http://api:8000".into()
            },
            Relative {
                from: "worker".into(),
                to: "api".into(),
                why: "docker-compose.yml: `worker` sets API_ADDR=api:8000".into()
            },
        ]
    );
    // suggested, never written
    assert!(plan.map_json().contains("\"relatives\": {}"));
    assert!(plan.left_out.iter().any(|l| l.starts_with("package.json: ties projects together")));
    assert_eq!(plan.layout.confidence, "high");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_name_two_projects_want_goes_to_their_paths() {
    let root = tree(
        "clash",
        &[
            ("apps/admin/package.json", r#"{"name": "web"}"#),
            ("apps/admin/index.js", "module.exports = 1;\n"),
            ("apps/shop/package.json", r#"{"name": "web"}"#),
            ("apps/shop/index.js", "module.exports = 2;\n"),
        ],
    );
    let plan = detect(&root).unwrap();
    let names: Vec<&str> = plan.services.iter().map(|u| u.name.as_str()).collect();
    assert_eq!(names, vec!["apps-admin", "apps-shop"]);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn test_data_manifests_are_not_projects() {
    let root = tree(
        "fixtures",
        &[
            ("go.mod", "module example.com/tool\n"),
            ("main.go", "package main\n"),
            ("internal/parse/parse.go", "package parse\n"),
            ("internal/parse/testdata/broken/go.mod", "module broken\n"),
        ],
    );
    let plan = detect(&root).unwrap();
    assert_eq!(
        services(&plan),
        vec![("tool", Kind::Tool, vec!["go.mod", "internal", "main.go"])]
    );
    assert!(plan.left_out.iter().any(|l| l.contains("internal/parse/testdata/broken/go.mod")), "{:?}", plan.left_out);
    assert!(!plan.layout.monorepo);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn without_manifests_each_top_level_directory_is_a_service() {
    let root = tree(
        "bare",
        &[("a/x.py", "x = 1\n"), ("b/y.py", "y = 2\n"), ("run.py", "print(1)\n")],
    );
    let plan = detect(&root).unwrap();
    assert_eq!(
        services(&plan),
        vec![
            ("a", Kind::Library, vec!["a"]),
            ("b", Kind::Library, vec!["b"]),
            ("root", Kind::Library, vec!["run.py"]),
        ]
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn compose_lists_maps_and_links_all_name_services() {
    let parsed = compose::parse(
        "version: '3'\nservices:\n  a:\n    build: .\n    depends_on: [b, \"c\"]\n    links:\n      - d:database\n  b:\n    image: x\nvolumes:\n  data:\n",
    );
    assert_eq!(parsed.len(), 2);
    let needs: Vec<&str> = parsed[0].needs.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(needs, vec!["b", "c", "d"]);
    assert_eq!(parsed[0].code_dir("deploy"), Some("deploy".to_string()));
    assert_eq!(parsed[1].code_dir(""), None);
}

#[test]
fn a_manifest_no_service_covers_is_reported() {
    let root = tree(
        "uncovered",
        &[
            ("go.mod", "module example.com/shop\n"),
            ("services/billing/go.mod", "module example.com/shop/billing\n"),
            ("services/search/go.mod", "module example.com/shop/search\n"),
            ("tools/gen/testdata/go.mod", "module fixture\n"),
        ],
    );
    let map: BTreeMap<String, Vec<String>> =
        [("billing".to_string(), vec!["services/billing".to_string()])].into();
    let found = uncovered(&manifest_files(&root), &build_matchers(&map).unwrap());
    let found: Vec<(&str, &str)> = found.iter().map(|u| (u.manifest.as_str(), u.identity.as_str())).collect();
    assert_eq!(found, vec![("services/search/go.mod", "example.com/shop/search")]);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn init_writes_the_detected_map_once() {
    let mut files = SHOP.to_vec();
    files.push(("go.mod", "module example.com/shop\n"));
    let root = tree("initwrite", &files);
    let (path, plan) = init_config(&root).unwrap();
    assert_eq!(path, root.join(".ccc").join(CONFIG_NAME));
    let written = ChangesConfig::load(&root).unwrap();
    assert_eq!(written.services, plan.map());
    assert!(written.relatives.is_empty());
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.find("\"services\"") < text.find("\"relatives\""), "{text}");
    assert!(init_config(&root).is_err());
    let _ = fs::remove_dir_all(&root);
}
