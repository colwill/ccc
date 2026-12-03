// edit distance past which a diff is shown as one whole replacement
const MAX_DIFF_D: usize = 1000;
// unchanged lines shown either side of a change
const CONTEXT: usize = 1;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Line {
    Same(usize, usize),
    Gone(usize),
    Added(usize),
}

fn diff_lines(a: &[&str], b: &[&str]) -> Vec<Line> {
    // shared head and tail first - most edits touch a few lines of a long file
    let mut pre = 0;
    while pre < a.len() && pre < b.len() && a[pre] == b[pre] {
        pre += 1;
    }
    let mut suf = 0;
    while suf < a.len() - pre && suf < b.len() - pre && a[a.len() - 1 - suf] == b[b.len() - 1 - suf] {
        suf += 1;
    }
    let (am, bm) = (&a[pre..a.len() - suf], &b[pre..b.len() - suf]);
    let mut out: Vec<Line> = (0..pre).map(|i| Line::Same(i, i)).collect();
    match myers(am, bm) {
        Some(mid) => out.extend(mid.into_iter().map(|l| match l {
            Line::Same(i, j) => Line::Same(i + pre, j + pre),
            Line::Gone(i) => Line::Gone(i + pre),
            Line::Added(j) => Line::Added(j + pre),
        })),
        None => {
            out.extend((0..am.len()).map(|i| Line::Gone(pre + i)));
            out.extend((0..bm.len()).map(|j| Line::Added(pre + j)));
        }
    }
    out.extend((0..suf).map(|i| Line::Same(a.len() - suf + i, b.len() - suf + i)));
    out
}

// myers' shortest edit script, or none past MAX_DIFF_D
fn myers(a: &[&str], b: &[&str]) -> Option<Vec<Line>> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    let max = (n + m) as usize;
    let off = max as isize + 1;
    let mut v = vec![0isize; 2 * max + 3];
    let mut trace: Vec<Vec<isize>> = Vec::new();
    let mut found = None;
    'outer: for d in 0..=(max.min(MAX_DIFF_D) as isize) {
        trace.push(v[(off - d) as usize..=(off + d) as usize].to_vec());
        let mut k = -d;
        while k <= d {
            let i = (off + k) as usize;
            let mut x = if k == -d || (k != d && v[i - 1] < v[i + 1]) { v[i + 1] } else { v[i - 1] + 1 };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[i] = x;
            if x >= n && y >= m {
                found = Some(d);
                break 'outer;
            }
            k += 2;
        }
    }
    let last = found?;
    let (mut x, mut y) = (n, m);
    let mut rev = Vec::new();
    for d in (0..=last).rev() {
        let vd = &trace[d as usize];
        let at = |k: isize| vd[(k + d) as usize];
        let k = x - y;
        let prev_k = if k == -d || (k != d && at(k - 1) < at(k + 1)) { k + 1 } else { k - 1 };
        let prev_x = if d == 0 { 0 } else { at(prev_k) };
        let prev_y = prev_x - prev_k;
        while x > prev_x && y > prev_y {
            rev.push(Line::Same((x - 1) as usize, (y - 1) as usize));
            x -= 1;
            y -= 1;
        }
        if d > 0 {
            if x == prev_x {
                rev.push(Line::Added((y - 1) as usize));
            } else {
                rev.push(Line::Gone((x - 1) as usize));
            }
        }
        x = prev_x;
        y = prev_y;
    }
    rev.reverse();
    Some(rev)
}

fn split(t: Option<&str>) -> Vec<&str> {
    t.map(|t| t.lines().collect()).unwrap_or_default()
}

// lines added and lines removed
pub fn counts(before: Option<&str>, after: Option<&str>) -> (usize, usize) {
    let (a, b) = (split(before), split(after));
    diff_lines(&a, &b).iter().fold((0, 0), |(ad, de), l| match l {
        Line::Added(_) => (ad + 1, de),
        Line::Gone(_) => (ad, de + 1),
        Line::Same(..) => (ad, de),
    })
}

// the lines an edit wrote, joined - what `prompts` looks for again later
pub fn added_lines(before: Option<&str>, after: Option<&str>) -> String {
    let (a, b) = (split(before), split(after));
    diff_lines(&a, &b)
        .iter()
        .filter_map(|l| match l {
            Line::Added(j) => Some(b[*j]),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

// One run of change, as `(start, len)` on each side, 1-based. An empty side
// starts at the line the run sits before, so a pure insertion still names
// where in `before` it lands.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hunk {
    pub before: (usize, usize),
    pub after: (usize, usize),
}

impl Hunk {
    // the lines one side spans, inclusive - an empty side is its one anchor line
    pub fn span(side: (usize, usize)) -> (usize, usize) {
        (side.0, side.0 + side.1.max(1) - 1)
    }
}

// every run of lines a change touched, in order
pub fn hunks(before: Option<&str>, after: Option<&str>) -> Vec<Hunk> {
    let (a, b) = (split(before), split(after));
    let mut out: Vec<Hunk> = Vec::new();
    let mut open: Option<Hunk> = None;
    // the next line on each side, 0-based
    let (mut ni, mut nj) = (0, 0);
    for l in diff_lines(&a, &b) {
        match l {
            Line::Same(i, j) => {
                out.extend(open.take());
                (ni, nj) = (i + 1, j + 1);
            }
            Line::Gone(i) => {
                open.get_or_insert(Hunk { before: (i + 1, 0), after: (nj + 1, 0) }).before.1 += 1;
                ni = i + 1;
            }
            Line::Added(j) => {
                open.get_or_insert(Hunk { before: (ni + 1, 0), after: (j + 1, 0) }).after.1 += 1;
                nj = j + 1;
            }
        }
    }
    out.extend(open);
    out
}

// one file as a unified diff
pub fn unified(rel: &str, before: Option<&str>, after: Option<&str>) -> Vec<String> {
    let (a, b) = (split(before), split(after));
    let ops = diff_lines(&a, &b);
    let mut out = vec![
        format!("--- {}", if before.is_some() { format!("a/{rel}") } else { "/dev/null".into() }),
        format!("+++ {}", if after.is_some() { format!("b/{rel}") } else { "/dev/null".into() }),
    ];
    // where each op starts on either side
    let mut pos = Vec::with_capacity(ops.len());
    let (mut ai, mut bi) = (0, 0);
    for l in &ops {
        pos.push((ai, bi));
        match l {
            Line::Same(..) => {
                ai += 1;
                bi += 1;
            }
            Line::Gone(_) => ai += 1,
            Line::Added(_) => bi += 1,
        }
    }
    let changed: Vec<usize> = (0..ops.len()).filter(|&i| !matches!(ops[i], Line::Same(..))).collect();
    let mut i = 0;
    while i < changed.len() {
        let mut j = i;
        while j + 1 < changed.len() && changed[j + 1] - changed[j] <= 2 * CONTEXT + 1 {
            j += 1;
        }
        let from = changed[i].saturating_sub(CONTEXT);
        let to = (changed[j] + CONTEXT).min(ops.len() - 1);
        let (a0, b0) = pos[from];
        let (mut al, mut bl) = (0, 0);
        let mut body = Vec::new();
        for l in &ops[from..=to] {
            match *l {
                Line::Same(x, _) => {
                    al += 1;
                    bl += 1;
                    body.push(format!(" {}", a[x]));
                }
                Line::Gone(x) => {
                    al += 1;
                    body.push(format!("-{}", a[x]));
                }
                Line::Added(y) => {
                    bl += 1;
                    body.push(format!("+{}", b[y]));
                }
            }
        }
        let start = |s: usize, len: usize| if len == 0 { s } else { s + 1 };
        out.push(format!("@@ -{},{al} +{},{bl} @@", start(a0, al), start(b0, bl)));
        out.extend(body);
        i = j + 1;
    }
    out
}
