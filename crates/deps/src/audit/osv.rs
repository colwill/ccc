use super::{Advisory, AuditReport, Finding, Package};
use anyhow::Result;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;

const OSV_BATCH_URL: &str = "https://api.osv.dev/v1/querybatch";
const OSV_VULN_URL: &str = "https://api.osv.dev/v1/vulns";
const FETCH_TIMEOUT_SECS: u64 = 20;
// osv caps a querybatch; stay well under it
const BATCH_SIZE: usize = 500;

#[derive(Deserialize)]
struct BatchResponse {
    results: Vec<BatchResult>,
}

#[derive(Deserialize)]
struct BatchResult {
    #[serde(default)]
    vulns: Vec<BatchVuln>,
}

#[derive(Deserialize)]
struct BatchVuln {
    id: String,
}

// ask osv which of the resolved packages are affected, and fill in the advisories
pub fn assess(report: &mut AuditReport) {
    if report.packages.is_empty() {
        report.assessed = true;
        return;
    }
    match query_osv(&report.packages) {
        Ok(findings) => {
            report.findings = findings;
            report.assessed = true;
        }
        Err(err) => {
            report.error = Some(format!("{err:#}"));
            report.assessed = false;
        }
    }
}

pub(super) fn query_osv(packages: &[Package]) -> Result<Vec<Finding>> {
    // package index -> advisory ids affecting it
    let mut hits: Vec<(usize, Vec<String>)> = Vec::new();

    for (chunk_no, chunk) in packages.chunks(BATCH_SIZE).enumerate() {
        let queries: Vec<serde_json::Value> = chunk
            .iter()
            .map(|p| {
                serde_json::json!({
                    "package": { "name": p.name, "ecosystem": p.ecosystem.osv() },
                    "version": p.version,
                })
            })
            .collect();
        let body = serde_json::json!({ "queries": queries }).to_string();
        let raw = post(OSV_BATCH_URL, &body)?;
        let parsed: BatchResponse = serde_json::from_str(&raw)
            .map_err(|e| anyhow::anyhow!("osv returned an unreadable batch response: {e}"))?;
        for (i, result) in parsed.results.into_iter().enumerate() {
            if result.vulns.is_empty() {
                continue;
            }
            let index = chunk_no * BATCH_SIZE + i;
            hits.push((index, result.vulns.into_iter().map(|v| v.id).collect()));
        }
    }

    // one detail fetch per distinct advisory, however many packages it touches
    let mut details: BTreeMap<String, Advisory> = BTreeMap::new();
    for id in hits.iter().flat_map(|(_, ids)| ids).collect::<BTreeSet<_>>() {
        if let Ok(raw) = get(&format!("{OSV_VULN_URL}/{id}")) {
            if let Ok(doc) = serde_json::from_str::<serde_json::Value>(&raw) {
                details.insert(id.clone(), advisory_from(id, &doc));
            }
        }
    }

    let mut findings = Vec::new();
    for (index, ids) in hits {
        let Some(package) = packages.get(index) else {
            continue;
        };
        for id in ids {
            let advisory = details.get(&id).cloned().unwrap_or_else(|| Advisory {
                id: id.clone(),
                aliases: Vec::new(),
                summary: "advisory details could not be fetched".into(),
                severity: "unknown".into(),
                fixed: None,
                url: format!("https://osv.dev/vulnerability/{id}"),
            });
            findings.push(Finding {
                package: package.clone(),
                advisory,
                locations: Vec::new(),
            });
        }
    }

    // what reaches production first, then worst first, then stable by name
    findings.sort_by(|a, b| {
        a.package
            .dev
            .cmp(&b.package.dev)
            .then_with(|| {
                severity_rank(&a.advisory.severity).cmp(&severity_rank(&b.advisory.severity))
            })
            .then_with(|| a.package.name.cmp(&b.package.name))
            .then_with(|| a.advisory.id.cmp(&b.advisory.id))
    });
    Ok(findings)
}

fn advisory_from(id: &str, doc: &serde_json::Value) -> Advisory {
    let summary = doc
        .get("summary")
        .and_then(|v| v.as_str())
        .or_else(|| doc.get("details").and_then(|v| v.as_str()))
        .unwrap_or("no summary")
        .lines()
        .next()
        .unwrap_or("no summary")
        .trim()
        .to_string();

    let severity = doc
        .get("database_specific")
        .and_then(|d| d.get("severity"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_ascii_lowercase())
        .or_else(|| {
            // rustsec and friends often ship only a vector; score it rather than shrug
            doc.get("severity")
                .and_then(|v| v.as_array())
                .and_then(|a| {
                    a.iter()
                        .filter_map(|s| s.get("score").and_then(|v| v.as_str()))
                        .find_map(cvss_v3_band)
                })
        })
        .unwrap_or_else(|| "unknown".to_string());

    let aliases = doc
        .get("aliases")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    // the first `fixed` event in any affected range is the version to move to
    let fixed = doc
        .get("affected")
        .and_then(|v| v.as_array())
        .and_then(|affected| {
            affected.iter().find_map(|a| {
                a.get("ranges")?.as_array()?.iter().find_map(|r| {
                    r.get("events")?.as_array()?.iter().find_map(|e| {
                        e.get("fixed").and_then(|v| v.as_str()).map(str::to_string)
                    })
                })
            })
        });

    Advisory {
        id: id.to_string(),
        aliases,
        summary,
        severity,
        fixed,
        url: format!("https://osv.dev/vulnerability/{id}"),
    }
}

// CVSS v3.x base score from its vector, so an advisory carrying only a vector still
// gets a band. v2 and v4 use different formulas and are left to read as unknown.
pub(super) fn cvss_v3_band(vector: &str) -> Option<String> {
    if !vector.starts_with("CVSS:3") {
        return None;
    }
    let mut m: BTreeMap<&str, &str> = BTreeMap::new();
    for part in vector.split('/').skip(1) {
        if let Some((k, v)) = part.split_once(':') {
            m.insert(k, v);
        }
    }
    let changed = m.get("S") == Some(&"C");
    let av = match *m.get("AV")? {
        "N" => 0.85,
        "A" => 0.62,
        "L" => 0.55,
        "P" => 0.2,
        _ => return None,
    };
    let ac = match *m.get("AC")? {
        "L" => 0.77,
        "H" => 0.44,
        _ => return None,
    };
    // privileges required is scored differently once scope changes
    let pr = match (*m.get("PR")?, changed) {
        ("N", _) => 0.85,
        ("L", false) => 0.62,
        ("L", true) => 0.68,
        ("H", false) => 0.27,
        ("H", true) => 0.5,
        _ => return None,
    };
    let ui = match *m.get("UI")? {
        "N" => 0.85,
        "R" => 0.62,
        _ => return None,
    };
    let impact_of = |k: &str| -> Option<f64> {
        Some(match *m.get(k)? {
            "H" => 0.56,
            "L" => 0.22,
            "N" => 0.0,
            _ => return None,
        })
    };
    let (c, i, a) = (impact_of("C")?, impact_of("I")?, impact_of("A")?);

    let iss = 1.0 - ((1.0 - c) * (1.0 - i) * (1.0 - a));
    let impact = if changed {
        7.52 * (iss - 0.029) - 3.25 * (iss - 0.02).powi(15)
    } else {
        6.42 * iss
    };
    if impact <= 0.0 {
        return Some("none".to_string());
    }
    let exploitability = 8.22 * av * ac * pr * ui;
    let raw = if changed {
        (1.08 * (impact + exploitability)).min(10.0)
    } else {
        (impact + exploitability).min(10.0)
    };
    let score = roundup(raw);
    Some(
        match score {
            s if s >= 9.0 => "critical",
            s if s >= 7.0 => "high",
            s if s >= 4.0 => "moderate",
            s if s > 0.0 => "low",
            _ => "none",
        }
        .to_string(),
    )
}

// the spec's own rounding, which is not the same as rounding to one decimal
fn roundup(input: f64) -> f64 {
    let scaled = (input * 100_000.0).round() as i64;
    if scaled % 10_000 == 0 {
        scaled as f64 / 100_000.0
    } else {
        ((scaled as f64 / 10_000.0).floor() + 1.0) / 10.0
    }
}

pub fn severity_rank(severity: &str) -> u8 {
    match severity {
        "critical" => 0,
        "high" => 1,
        "moderate" | "medium" => 2,
        "low" => 3,
        "rated" => 4,
        _ => 5,
    }
}

// post json by shelling out to curl, for the same reason `fetch` does
fn post(url: &str, body: &str) -> Result<String> {
    run_curl(&[
        "--silent",
        "--show-error",
        "--location",
        "--fail",
        "--max-time",
        &FETCH_TIMEOUT_SECS.to_string(),
        "--header",
        "Content-Type: application/json",
        "--data-binary",
        body,
        url,
    ])
}

fn get(url: &str) -> Result<String> {
    run_curl(&[
        "--silent",
        "--show-error",
        "--location",
        "--fail",
        "--max-time",
        &FETCH_TIMEOUT_SECS.to_string(),
        url,
    ])
}

fn run_curl(args: &[&str]) -> Result<String> {
    let output = Command::new("curl")
        .args(args)
        .output()
        .map_err(|e| anyhow::anyhow!("running curl failed (is curl installed?): {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        anyhow::bail!("the advisory database is unreachable: {}", stderr.trim());
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}
