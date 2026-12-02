use serde::Serialize;

mod attribution;
mod lockfiles;
mod osv;
mod resolution;
mod source;

pub use attribution::{locate, locate_with, Location, Locator};
pub use osv::{assess, severity_rank};
pub use resolution::{resolve, resolve_with};
pub(crate) use source::{base_name, join_rel, rel_dir_of};
pub use source::{is_input_name, Cached, DiskSource, GitSource, Source};

// the ecosystems we resolve, spelled the way the osv api expects
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum Ecosystem {
    CratesIo,
    Npm,
    Go,
    PyPi,
    NuGet,
}

impl Ecosystem {
    pub fn osv(&self) -> &'static str {
        match self {
            Ecosystem::CratesIo => "crates.io",
            Ecosystem::Npm => "npm",
            Ecosystem::Go => "Go",
            Ecosystem::PyPi => "PyPI",
            Ecosystem::NuGet => "NuGet",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Ecosystem::CratesIo => "cargo",
            Ecosystem::Npm => "npm",
            Ecosystem::Go => "go",
            Ecosystem::PyPi => "pypi",
            Ecosystem::NuGet => "nuget",
        }
    }
}

// one resolved package at an exact version
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Package {
    pub ecosystem: Ecosystem,
    pub name: String,
    pub version: String,
    // named by a manifest rather than pulled in by something else
    pub direct: bool,
    // build/test only - a finding here does not reach production
    pub dev: bool,
    pub lockfile: String,
}

impl Package {
    fn key(&self) -> (Ecosystem, String, String) {
        (self.ecosystem, self.name.clone(), self.version.clone())
    }
}

// one advisory, as much of it as is worth carrying
#[derive(Debug, Clone, Serialize)]
pub struct Advisory {
    pub id: String,
    pub aliases: Vec<String>,
    pub summary: String,
    pub severity: String,
    // first version that is not affected, when the advisory names one
    pub fixed: Option<String>,
    pub url: String,
}

// an advisory matched to a package we actually depend on
#[derive(Debug, Clone, Serialize)]
pub struct Finding {
    pub package: Package,
    pub advisory: Advisory,
    // manifest lines an editor should draw this on; empty when nothing declared it
    #[serde(default)]
    pub locations: Vec<Location>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AuditReport {
    pub packages: Vec<Package>,
    pub findings: Vec<Finding>,
    // lockfiles the resolution came from, relative to the root
    pub lockfiles: Vec<String>,
    // manifests found but not pinned by any lockfile - coverage gaps, reported
    // so a clean result cannot be mistaken for a resolved one
    pub unresolved: Vec<Unresolved>,
    // whether the advisory database was actually consulted
    pub assessed: bool,
    // why it was not, when it was not - never fatal
    pub error: Option<String>,
}

impl AuditReport {
    pub fn direct_count(&self) -> usize {
        self.packages.iter().filter(|p| p.direct).count()
    }

    // findings that reach production, which is the set worth acting on first
    pub fn runtime_findings(&self) -> Vec<&Finding> {
        self.findings.iter().filter(|f| !f.package.dev).collect()
    }
}

// a manifest that names dependencies but that no lockfile pinned, so nothing
// here could be matched against an advisory range. Reported rather than skipped
// silently - a count of "0 findings" means nothing if the packages never resolved.
#[derive(Debug, Clone, Serialize)]
pub struct Unresolved {
    pub manifest: String,
    pub reason: String,
}

#[cfg(test)]
mod tests;
