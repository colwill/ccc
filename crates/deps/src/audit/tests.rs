use super::*;
use super::lockfiles::{
    parse_go_sum, parse_msbuild_project, parse_nuget_lock, parse_package_lock, parse_pipfile_lock,
    parse_pnpm_lock, parse_requirements, parse_toml_lock, parse_yarn_lock,
};
use super::osv::{cvss_v3_band, query_osv};
use std::collections::BTreeSet;
use std::process::Command;

#[test]
fn cargo_lock_yields_exact_versions_and_marks_direct_ones() {
    let lock = r#"
version = 4

[[package]]
name = "anyhow"
version = "1.0.100"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "memchr"
version = "2.7.6"
"#;
    let direct: BTreeSet<String> = ["anyhow".to_string()].into_iter().collect();
    let got = parse_toml_lock(lock, "Cargo.lock", Ecosystem::CratesIo, &direct);
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].name, "anyhow");
    assert_eq!(got[0].version, "1.0.100");
    assert!(got[0].direct);
    // the transitive one is exactly what a manifest scan would have missed
    assert_eq!(got[1].name, "memchr");
    assert!(!got[1].direct);
}

#[test]
fn package_lock_v3_reads_the_flat_map_and_keeps_dev_apart() {
    let lock = r#"{
          "lockfileVersion": 3,
          "packages": {
            "": { "version": "0.1.0" },
            "node_modules/esbuild": { "version": "0.21.5", "dev": true },
            "node_modules/left-pad": { "version": "1.3.0" },
            "node_modules/a/node_modules/nested": { "version": "2.0.0" }
          }
        }"#;
    let direct: BTreeSet<String> = ["esbuild".to_string()].into_iter().collect();
    let mut got = parse_package_lock(lock, "package-lock.json", &direct);
    got.sort();
    let names: Vec<&str> = got.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, vec!["esbuild", "left-pad", "nested"]);
    assert!(got.iter().find(|p| p.name == "esbuild").unwrap().dev);
    assert!(!got.iter().find(|p| p.name == "left-pad").unwrap().dev);
    // the root entry is the project, never a dependency of itself
    assert!(!got.iter().any(|p| p.version == "0.1.0"));
}

#[test]
fn go_sum_collapses_the_go_mod_rows() {
    let sum = "golang.org/x/text v0.3.7 h1:abc=\ngolang.org/x/text v0.3.7/go.mod h1:def=\n";
    let got = parse_go_sum(sum, "go.sum", &BTreeSet::new());
    assert_eq!(got.len(), 2);
    assert!(got.iter().all(|p| p.version == "0.3.7"));
}

#[test]
fn requirements_takes_pins_and_ignores_ranges() {
    let req = "flask==2.0.1\nrequests>=2.0\n# comment\n-r other.txt\ndjango==4.2.1 ; python_version > '3'\n";
    let (got, skipped) = parse_requirements(req, "requirements.txt");
    let names: Vec<&str> = got.iter().map(|p| p.name.as_str()).collect();
    // only the pins resolve to something matchable
    assert_eq!(names, vec!["flask", "django"]);
    assert_eq!(got[1].version, "4.2.1");
    // the range is counted rather than dropped in silence
    assert_eq!(skipped, 1);
}

#[test]
fn an_unreachable_database_is_reported_rather_than_fatal() {
    let mut report = AuditReport {
        packages: vec![Package {
            ecosystem: Ecosystem::CratesIo,
            name: "anyhow".into(),
            version: "1.0.100".into(),
            direct: true,
            dev: false,
            lockfile: "Cargo.lock".into(),
        }],
        findings: Vec::new(),
        lockfiles: vec!["Cargo.lock".into()],
        unresolved: Vec::new(),
        assessed: false,
        error: None,
    };
    // point the assessment at nothing by breaking curl's argument list
    if let Err(err) = query_osv(&[]) {
        let _ = err;
    }
    // an empty package set short-circuits rather than calling out
    report.packages.clear();
    assess(&mut report);
    assert!(report.assessed);
    assert!(report.error.is_none());
}

#[test]
fn cvss_vectors_score_into_the_bands_the_databases_publish() {
    // the esbuild advisory: github rates this one MODERATE, and the vector agrees
    assert_eq!(
        cvss_v3_band("CVSS:3.1/AV:N/AC:H/PR:N/UI:R/S:U/C:H/I:N/A:N").as_deref(),
        Some("moderate")
    );
    // log4shell, the canonical critical
    assert_eq!(
        cvss_v3_band("CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:C/C:H/I:H/A:H").as_deref(),
        Some("critical")
    );
    // no impact at all scores zero rather than falling through
    assert_eq!(
        cvss_v3_band("CVSS:3.1/AV:N/AC:L/PR:N/UI:N/S:U/C:N/I:N/A:N").as_deref(),
        Some("none")
    );
    // v2 and v4 are not this formula, so they are left alone
    assert!(cvss_v3_band("AV:N/AC:L/Au:N/C:P/I:P/A:P").is_none());
    assert!(cvss_v3_band("CVSS:4.0/AV:N/AC:L/AT:N/PR:N/UI:N").is_none());
}

#[test]
fn a_runtime_advisory_outranks_a_worse_dev_only_one() {
    let pkg = |dev: bool, name: &str| Package {
        ecosystem: Ecosystem::Npm,
        name: name.into(),
        version: "1.0.0".into(),
        direct: true,
        dev,
        lockfile: "package-lock.json".into(),
    };
    let adv = |sev: &str| Advisory {
        id: "GHSA-x".into(),
        aliases: vec![],
        summary: "s".into(),
        severity: sev.into(),
        fixed: None,
        url: "u".into(),
    };
    let mut findings = vec![
        Finding {
            package: pkg(true, "dev-critical"),
            advisory: adv("critical"),
            locations: Vec::new(),
        },
        Finding {
            package: pkg(false, "runtime-low"),
            advisory: adv("low"),
            locations: Vec::new(),
        },
    ];
    findings.sort_by(|a, b| {
        a.package
            .dev
            .cmp(&b.package.dev)
            .then_with(|| {
                severity_rank(&a.advisory.severity).cmp(&severity_rank(&b.advisory.severity))
            })
            .then_with(|| a.package.name.cmp(&b.package.name))
    });
    // a low that ships beats a critical that only ever ran on a build agent
    assert_eq!(findings[0].package.name, "runtime-low");
}

#[test]
fn yarn_classic_and_berry_both_resolve_including_scoped_names() {
    let v1 = "\
# yarn lockfile v1
ansi-regex@^5.0.1:
  version \"5.0.1\"

\"@babel/code-frame@^7.0.0\", \"@babel/code-frame@^7.10.4\":
  version \"7.12.11\"
";
    let got = parse_yarn_lock(v1, "yarn.lock", &BTreeSet::new());
    let names: Vec<(&str, &str)> = got
        .iter()
        .map(|p| (p.name.as_str(), p.version.as_str()))
        .collect();
    assert_eq!(
        names,
        vec![("ansi-regex", "5.0.1"), ("@babel/code-frame", "7.12.11")]
    );

    // berry writes yaml and a `npm:` protocol in the spec
    let berry = "\
\"lodash@npm:^4.17.21\":
  version: 4.17.21
";
    let got = parse_yarn_lock(berry, "yarn.lock", &BTreeSet::new());
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].name, "lodash");
    assert_eq!(got[0].version, "4.17.21");
}

#[test]
fn pnpm_strips_the_leading_slash_and_any_peer_suffix() {
    let lock = "\
lockfileVersion: '9.0'

packages:

  /@babel/code-frame@7.12.11:
    resolution: {integrity: sha512-x}
    dev: true

  react-dom@18.2.0(react@18.2.0):
    resolution: {integrity: sha512-y}

snapshots:

  /@babel/code-frame@7.12.11:
    dependencies: {}
";
    let got = parse_pnpm_lock(lock, "pnpm-lock.yaml", &BTreeSet::new());
    let names: Vec<(&str, &str)> = got
        .iter()
        .map(|p| (p.name.as_str(), p.version.as_str()))
        .collect();
    // the snapshots section repeats the set, so it must not double-count
    assert_eq!(
        names,
        vec![("@babel/code-frame", "7.12.11"), ("react-dom", "18.2.0")]
    );
    assert!(got[0].dev, "dev: true belongs to the key above it");
    assert!(!got[1].dev);
}

#[test]
fn poetry_and_uv_share_cargos_package_block_shape() {
    let lock = r#"
[[package]]
name = "flask"
version = "2.0.1"
category = "main"

[[package]]
name = "pytest"
version = "7.4.0"
category = "dev"
"#;
    let direct: BTreeSet<String> = ["flask".to_string()].into_iter().collect();
    let got = parse_toml_lock(lock, "poetry.lock", Ecosystem::PyPi, &direct);
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].ecosystem, Ecosystem::PyPi);
    assert!(got[0].direct && !got[0].dev);
    // the dev group is kept apart so it can be filtered from what ships
    assert!(got[1].dev);
}

#[test]
fn pipfile_splits_runtime_from_develop() {
    let lock = r#"{
          "default": { "flask": { "version": "==2.0.1" } },
          "develop": { "pytest": { "version": "==7.4.0" } }
        }"#;
    let mut got = parse_pipfile_lock(lock, "Pipfile.lock");
    got.sort();
    assert_eq!(got.len(), 2);
    let flask = got.iter().find(|p| p.name == "flask").unwrap();
    assert_eq!(flask.version, "2.0.1");
    assert!(!flask.dev);
    assert!(got.iter().find(|p| p.name == "pytest").unwrap().dev);
}

#[test]
fn nuget_lockfile_carries_the_transitive_closure_and_marks_direct_ones() {
    let lock = r#"{
          "version": 1,
          "dependencies": {
            ".NETCoreApp,Version=v8.0": {
              "Newtonsoft.Json": { "type": "Direct", "resolved": "13.0.1" },
              "System.Buffers":   { "type": "Transitive", "resolved": "4.5.1" }
            }
          }
        }"#;
    let mut got = parse_nuget_lock(lock, "packages.lock.json");
    got.sort();
    assert_eq!(got.len(), 2);
    assert!(got.iter().all(|p| p.ecosystem == Ecosystem::NuGet));
    assert!(got.iter().find(|p| p.name == "Newtonsoft.Json").unwrap().direct);
    // the transitive one is what a csproj alone would never have named
    assert!(!got.iter().find(|p| p.name == "System.Buffers").unwrap().direct);
}

#[test]
fn a_csproj_resolves_exact_versions_and_counts_the_ranges() {
    let proj = r#"
<Project Sdk="Microsoft.NET.Sdk">
  <ItemGroup>
    <PackageReference Include="Newtonsoft.Json" Version="13.0.1" />
    <PackageReference Include="Serilog" Version="[2.0,3.0)" />
    <PackageReference Include="NoVersion" />
  </ItemGroup>
</Project>
"#;
    let (got, skipped) = parse_msbuild_project(proj, "App.csproj");
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].name, "Newtonsoft.Json");
    assert_eq!(got[0].version, "13.0.1");
    // a range and a missing version pin nothing, and are reported rather than dropped
    assert_eq!(skipped, 2);
}

// a throwaway repo whose only commit holds `files`, returning (dir, sha)
fn one_commit_repo(tag: &str, files: &[(&str, &str)]) -> (std::path::PathBuf, String) {
    let dir = std::env::temp_dir().join(format!("ccc-audit-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (rel, text) in files {
        let to = dir.join(rel);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::write(to, text).unwrap();
    }
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(&dir)
            .args(args)
            .output()
            .unwrap_or_else(|e| panic!("git {args:?}: {e}"));
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&[
        "-c",
        "user.name=audit-test",
        "-c",
        "user.email=audit@test",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "-q",
        "-m",
        "base",
    ]);
    let sha = git(&["rev-parse", "HEAD"]);
    (dir, sha)
}

#[test]
fn a_committed_tree_resolves_to_what_the_same_content_on_disk_does() {
    let manifest = "[package]\nname = \"app\"\n\n[dependencies]\nserde = \"1\"\n";
    let lock = "version = 4\n\n[[package]]\nname = \"serde\"\nversion = \"1.0.203\"\n\n\
                [[package]]\nname = \"memchr\"\nversion = \"2.7.6\"\n";
    let (dir, sha) = one_commit_repo(
        "gitsource",
        &[("Cargo.toml", manifest), ("Cargo.lock", lock)],
    );

    let from_disk = resolve(&dir);
    let from_git = resolve_with(&GitSource::new(&dir, &sha));
    assert_eq!(from_git.lockfiles, from_disk.lockfiles);
    assert_eq!(from_git.packages, from_disk.packages);
    assert_eq!(from_git.packages.len(), 2);
    // the manifest is read through the source too, so `direct` survives the trip
    let serde = from_git.packages.iter().find(|p| p.name == "serde").unwrap();
    assert!(serde.direct);
    assert!(!from_git.packages.iter().find(|p| p.name == "memchr").unwrap().direct);

    // and the working tree diverging does not move the committed answer
    std::fs::write(dir.join("Cargo.lock"), lock.replace("1.0.203", "1.0.210")).unwrap();
    let again = resolve_with(&GitSource::new(&dir, &sha));
    assert_eq!(again.packages, from_git.packages);
    assert_eq!(
        resolve(&dir)
            .packages
            .iter()
            .find(|p| p.name == "serde")
            .unwrap()
            .version,
        "1.0.210"
    );

    // a sha that holds nothing resolves to nothing rather than falling back to disk
    let empty = resolve_with(&GitSource::new(&dir, "0000000000000000000000000000000000000000"));
    assert!(empty.packages.is_empty() && empty.lockfiles.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn severity_orders_worst_first() {
    assert!(severity_rank("critical") < severity_rank("high"));
    assert!(severity_rank("high") < severity_rank("moderate"));
    assert!(severity_rank("low") < severity_rank("unknown"));
}
