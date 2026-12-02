use super::{Instrument, Metric, MetricChange, MetricChangeKind};
use std::collections::BTreeMap;

pub(super) fn diff(base: &BTreeMap<String, Metric>, head: &BTreeMap<String, Metric>) -> Vec<MetricChange> {
    let mut changes = Vec::new();
    let mut added: Vec<&Metric> = Vec::new();
    let mut removed: Vec<&Metric> = Vec::new();

    for (name, h) in head {
        match base.get(name) {
            None => added.push(h),
            Some(b) => {
                let moved = compare(b, h);
                if moved.is_empty() {
                    continue;
                }
                let kind = moved
                    .iter()
                    .map(|(k, _)| *k)
                    .min_by_key(|k| k.rank())
                    .unwrap_or(MetricChangeKind::DescriptionChanged);
                changes.push(MetricChange {
                    kind,
                    name: name.clone(),
                    was: String::new(),
                    from: Some(b.clone()),
                    to: Some(h.clone()),
                    detail: moved.into_iter().map(|(_, d)| d).collect(),
                    breaking: kind.breaking(),
                });
            }
        }
    }
    for (name, b) in base {
        if !head.contains_key(name) {
            removed.push(b);
        }
    }

    changes.extend(pair_renames(&mut added, &mut removed));
    for h in added {
        changes.push(MetricChange {
            kind: MetricChangeKind::Added,
            name: h.name.clone(),
            was: String::new(),
            from: None,
            to: Some(h.clone()),
            detail: Vec::new(),
            breaking: false,
        });
    }
    for b in removed {
        changes.push(MetricChange {
            kind: MetricChangeKind::Removed,
            name: b.name.clone(),
            was: String::new(),
            from: Some(b.clone()),
            to: None,
            detail: Vec::new(),
            breaking: true,
        });
    }

    changes.sort_by(|a, b| {
        b.breaking
            .cmp(&a.breaking)
            .then_with(|| a.kind.rank().cmp(&b.kind.rank()))
            .then_with(|| a.name.cmp(&b.name))
    });
    changes
}

// What moved between two definitions of the same name, one clause per property.
fn compare(b: &Metric, h: &Metric) -> Vec<(MetricChangeKind, String)> {
    let mut out = Vec::new();
    if b.instrument != h.instrument {
        out.push((
            MetricChangeKind::InstrumentChanged,
            format!(
                "instrument {} -> {}",
                b.instrument.label(),
                h.instrument.label()
            ),
        ));
    }
    if b.value_type != h.value_type {
        out.push((
            MetricChangeKind::TypeChanged,
            format!("type {} -> {}", shown(&b.value_type), shown(&h.value_type)),
        ));
    }
    if b.unit != h.unit {
        out.push((
            MetricChangeKind::UnitChanged,
            format!("unit {} -> {}", shown(&b.unit), shown(&h.unit)),
        ));
    }
    if b.description != h.description {
        out.push((
            MetricChangeKind::DescriptionChanged,
            "description reworded".to_string(),
        ));
    }
    out
}

fn shown(s: &str) -> &str {
    if s.is_empty() {
        "(none)"
    } else {
        s
    }
}

// A rename is a removal and an addition that are the same instrument created in
// the same function
fn pair_renames<'a>(
    added: &mut Vec<&'a Metric>,
    removed: &mut Vec<&'a Metric>,
) -> Vec<MetricChange> {
    type Key = (String, String, Instrument, String);
    fn key(m: &Metric) -> Option<Key> {
        let site = m.sites.first()?;
        Some((
            site.file.clone(),
            site.function.clone(),
            m.instrument,
            m.value_type.clone(),
        ))
    }

    let mut groups: BTreeMap<Key, (Vec<&Metric>, Vec<&Metric>)> = BTreeMap::new();
    for m in added.iter() {
        if let Some(k) = key(m) {
            groups.entry(k).or_default().0.push(m);
        }
    }
    for m in removed.iter() {
        if let Some(k) = key(m) {
            groups.entry(k).or_default().1.push(m);
        }
    }

    let mut out = Vec::new();
    let mut paired: Vec<(String, String)> = Vec::new();
    for (ins, del) in groups.into_values() {
        let ([h], [b]) = (&ins[..], &del[..]) else {
            continue;
        };
        let mut detail = vec![format!("name {} -> {}", b.name, h.name)];
        detail.extend(compare(b, h).into_iter().map(|(_, d)| d));
        out.push(MetricChange {
            kind: MetricChangeKind::Renamed,
            name: h.name.clone(),
            was: b.name.clone(),
            from: Some((*b).clone()),
            to: Some((*h).clone()),
            detail,
            breaking: true,
        });
        paired.push((h.name.clone(), b.name.clone()));
    }
    added.retain(|m| !paired.iter().any(|(a, _)| a == &m.name));
    removed.retain(|m| !paired.iter().any(|(_, r)| r == &m.name));
    out
}
