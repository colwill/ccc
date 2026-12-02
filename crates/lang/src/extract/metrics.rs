use super::*;
use crate::model::{LoopInfo, ResourceOp};

// count one node toward every enclosing function, nested closures included - depths relative to each
pub(super) fn measure(node: Node, kind: &str, role: u16, ctx: &mut Ctx) {
    if ctx.measuring.is_empty() {
        return;
    }
    // what the node is, worked out once however many functions it counts toward
    let looped = (role & LOOP != 0).then(|| (pos(node).0, loop_label(kind), literal_trip(node, ctx)));
    let callee = if role & CALL != 0 { callee_name(node, ctx) } else { None };
    let op = resource_op(node, kind, callee.as_deref(), ctx);
    let branch = role & BRANCH != 0;
    let (loops, guards) = (ctx.loop_depth, ctx.guard_depth);
    for m in &mut ctx.measuring {
        m.metrics.nodes += 1;
        if let Some((line, label, trip)) = &looped {
            m.metrics.loops.push(LoopInfo {
                line: *line,
                kind: label.clone(),
                depth: loops - m.loops_above + 1,
                trip: *trip,
            });
        }
        if branch {
            m.metrics.branches += 1;
        }
        if let Some(op) = &op {
            m.metrics.resources.push(ResourceOp {
                guarded: guards > m.guards_above,
                ..op.clone()
            });
        }
        if callee.as_deref() == Some(m.name.as_str()) {
            m.metrics.recursive = true;
        }
    }
}

// rightmost name of a call's callee (`billing::charge(1)` -> `charge`)
fn callee_name(call: Node, ctx: &Ctx) -> Option<String> {
    let callee = callee_node(call)?;
    loose_name(callee, ctx).map(|(_, name)| name).filter(|n| !n.is_empty())
}

pub fn loop_label(kind: &str) -> String {
    if kind.contains("comprehension") || kind.contains("generator") {
        "comprehension".into()
    } else if kind.starts_with("do_") {
        "do".into()
    } else if kind.starts_with("while") {
        "while".into()
    } else if kind.starts_with("loop") {
        "loop".into()
    } else {
        "for".into()
    }
}

// a resource acquire/release by the callee's rightmost name, or c++ `new`/`delete` by kind - `measure` sets `guarded`
fn resource_op(node: Node, kind: &str, callee: Option<&str>, ctx: &Ctx) -> Option<ResourceOp> {
    let pairs = ctx.lang.resource_pairs();
    let guarded = false;
    if ctx.lang == Language::Cpp {
        let line = pos(node).0;
        match kind {
            "new_expression" => {
                return Some(ResourceOp {
                    line,
                    name: "new".into(),
                    pair: "new",
                    acquire: true,
                    guarded,
                })
            }
            "delete_expression" => {
                return Some(ResourceOp {
                    line,
                    name: "delete".into(),
                    pair: "new",
                    acquire: false,
                    guarded,
                })
            }
            _ => {}
        }
    }
    let name = callee?;
    for (acq, rel) in pairs {
        if name == *acq || name == *rel {
            let (line, acquire) = (pos(node).0, name == *acq);
            return Some(ResourceOp { line, name: name.to_string(), pair: acq, acquire, guarded });
        }
    }
    None
}

// Trip count of a counted loop when every bound is an integer literal, read from the header text so one
// routine covers all six languages; anything it cannot prove returns `None`.
fn literal_trip(node: Node, ctx: &Ctx) -> Option<usize> {
    // everything before the body: `for i := 0; i < 8` etc. Taken from the
    // grammar because the delimiter differs per language (`{`, `:`, newline)
    let header = match node.child_by_field_name("body") {
        Some(b) => ctx.src.get(node.start_byte()..b.start_byte())?,
        None => text(node, ctx.src),
    };
    let int = |s: &str| s.trim().parse::<usize>().ok();

    // `for i in 0..8` / `0..=8`
    if let Some(range) = header.split(" in ").nth(1) {
        if let Some((lo, hi)) = range.split_once("..") {
            let (hi, inclusive) = match hi.strip_prefix('=') {
                Some(rest) => (rest, true),
                None => (hi, false),
            };
            let hi = hi.split(|c: char| !c.is_ascii_digit()).find(|s| !s.is_empty())?;
            let (lo, hi) = (int(lo)?, int(hi)?);
            return hi.checked_sub(lo).map(|n| n + usize::from(inclusive));
        }
        // `for i in range(8)` / `range(2, 8)`
        if let Some(args) = range.split_once("range(").map(|(_, a)| a) {
            let args = args.split(')').next()?;
            let nums: Vec<usize> = args.split(',').filter_map(int).collect();
            return match (nums.len(), args.matches(',').count()) {
                (1, 0) => Some(nums[0]),
                (2, 1) => nums[1].checked_sub(nums[0]),
                _ => None,
            };
        }
        return None;
    }

    // C-style `for (i = 0; i < 8; i++)` - init, condition, step
    let parts: Vec<&str> = header.split(';').collect();
    if parts.len() < 2 {
        return None;
    }
    let start = int(parts[0].rsplit(['=', ':']).next()?)?;
    let cond = parts[1];
    let (op_inclusive, bound) = if let Some((_, b)) = cond.split_once("<=") {
        (true, b)
    } else if let Some((_, b)) = cond.split_once('<') {
        (false, b)
    } else {
        return None;
    };
    let end = int(bound)?;
    end.checked_sub(start).map(|n| n + usize::from(op_inclusive))
}
