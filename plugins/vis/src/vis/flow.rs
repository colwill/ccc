use super::{FnNode, Model, ARG_CHARS, LABEL_CHARS, MAX_ARGS, MAX_CALLERS, MAX_NESTING, MAX_STEPS, MAX_TREE_DEPTH, SCHEMA};
use crate::extract::{self, loop_label};
use crate::languages::Language;
use crate::model::FileCache;
use serde_json::{json, Value};
use std::path::Path;
use tree_sitter::{Node, Parser};

impl Model {
    // The logic of one function as a node graph, its file parsed again on request rather than held:
    // the outline is only wanted for the function somebody opened, and the map keeps no source.
    pub fn flow(
        &self,
        caches: &[FileCache],
        root: &Path,
        file: &str,
        line: usize,
        name: Option<&str>,
    ) -> Result<Value, String> {
        let path = file.trim().trim_start_matches("./");
        let ids = self
            .by_file
            .get(path)
            .ok_or_else(|| format!("no file `{path}` in the map"))?;
        let on_line: Vec<usize> = ids.iter().copied().filter(|&i| self.funcs[i].line == line).collect();
        let id = on_line
            .iter()
            .copied()
            .find(|&i| name.is_some_and(|n| self.funcs[i].name == n))
            .or_else(|| on_line.iter().copied().find(|&i| !self.funcs[i].module))
            .or_else(|| on_line.first().copied())
            // an address taken down before the file changed - the function
            // of that name nearest where it was
            .or_else(|| {
                let name = name?;
                ids.iter()
                    .copied()
                    .filter(|&i| !self.funcs[i].module && self.funcs[i].name == name)
                    .min_by_key(|&i| self.funcs[i].line.abs_diff(line))
            })
            .ok_or_else(|| format!("nothing is defined on line {line} of `{path}`"))?;
        let f = &self.funcs[id];
        let lang = caches
            .iter()
            .find(|c| crate::paths::path_str(&c.rel_path) == path)
            .map(|c| c.language)
            .ok_or_else(|| format!("no file `{path}` in the map"))?;
        let src = std::fs::read_to_string(root.join(path)).map_err(|e| format!("reading {path}: {e}"))?;
        self.draw(
            path,
            lang,
            &src,
            Target { id: Some(id), start: f.start, end: f.end, module: f.module, function: f.json(id) },
        )
    }

    // A function as one side of an edit step wrote it, drawn from the step's text rather than the disk.
    // Calls and callers come from the map's function of that name; a new one's calls stay unresolved.
    pub fn flow_text(
        &self,
        caches: &[FileCache],
        file: &str,
        src: &str,
        name: &str,
        owner: Option<&str>,
        span: (usize, usize),
    ) -> Result<Value, String> {
        let path = file.trim().trim_start_matches("./");
        let lang = caches
            .iter()
            .find(|c| crate::paths::path_str(&c.rel_path) == path)
            .map(|c| c.language)
            .or_else(|| Language::from_path(Path::new(path)))
            .ok_or_else(|| format!("`{path}` is in no language ccc reads"))?;
        let read = extract::extract(lang, src).ok_or_else(|| format!("`{path}` did not parse"))?;
        let func = read
            .funcs
            .iter()
            .find(|f| f.name == name && (f.start_line, f.end_line) == span)
            .ok_or_else(|| format!("`{name}` is not defined at lines {}-{} of that text", span.0, span.1))?;
        let id = self.by_file.get(path).and_then(|ids| {
            ids.iter()
                .copied()
                .filter(|&i| {
                    let f = &self.funcs[i];
                    !f.module && f.name == name && f.owner.as_deref() == owner
                })
                .min_by_key(|&i| self.funcs[i].start.abs_diff(span.0))
        });
        let mut node = FnNode::read(func, path, lang);
        node.entry = id.is_some_and(|i| self.funcs[i].entry);
        let mut function = node.json(id.unwrap_or_default());
        if id.is_none() {
            function["id"] = Value::Null;
        }
        self.draw(path, lang, src, Target { id, start: span.0, end: span.1, module: false, function })
    }

    // a function's steps, walked from `src` - its calls resolved through the
    // map when the map holds it
    fn draw(&self, path: &str, lang: Language, src: &str, t: Target) -> Result<Value, String> {
        let siblings: &[usize] = self.by_file.get(path).map_or(&[], Vec::as_slice);
        let mut parser = Parser::new();
        parser.set_language(&lang.ts_language()).map_err(|e| e.to_string())?;
        let tree = parser.parse(src, None).ok_or_else(|| format!("`{path}` did not parse"))?;
        // a module frame is the file's own top level
        let node = if t.module {
            Some(tree.root_node())
        } else {
            definition(tree.root_node(), lang, t.start, t.end)
        }
        .ok_or_else(|| {
            format!(
                "`{}` has moved since the map was built - the map refreshes within \
                 seconds, so try again",
                t.function["name"].as_str().unwrap_or_default()
            )
        })?;

        let mut w = Walker {
            lang,
            src,
            steps: 0,
            truncated: false,
            breaks_case: Vec::new(),
            calls: t.id.map_or(&[], |i| self.out[i].as_slice()),
            funcs: &self.funcs,
            siblings,
        };
        let mut steps = Vec::new();
        match node.child_by_field_name("body").filter(|_| !t.module) {
            Some(body) => w.visit(body, 0, 0, &mut steps),
            None => w.children(node, 0, 0, &mut steps),
        }
        let callers: &[usize] = t.id.map_or(&[], |i| self.into[i].as_slice());
        Ok(json!({
            "schema": SCHEMA,
            "function": t.function,
            "language": lang.as_str(),
            "params": if t.module { Vec::new() } else { params(node, lang, src) },
            "callers": callers
                .iter()
                .take(MAX_CALLERS)
                .map(|&c| self.funcs[c].brief(c))
                .collect::<Vec<_>>(),
            "callers_total": callers.len(),
            "steps": steps,
            "step_count": w.steps,
            "truncated": w.truncated,
        }))
    }
}

// which function `Model::draw` walks, and where it sits in the text
struct Target {
    id: Option<usize>,
    start: usize,
    end: usize,
    module: bool,
    function: Value,
}

// The node a map entry was read from: the outermost function whose span is
// exactly the one recorded. Subtrees that cannot hold it are never entered.
fn definition<'t>(root: Node<'t>, lang: Language, start: usize, end: usize) -> Option<Node<'t>> {
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        let (s, e) = (line(n), n.end_position().row + 1);
        if s > end || e < start {
            continue;
        }
        if s == start && e == end && lang.func_kinds().contains(&n.kind()) {
            return Some(n);
        }
        let mut c = n.walk();
        let kids: Vec<Node<'t>> = n.named_children(&mut c).collect();
        stack.extend(kids.into_iter().rev());
    }
    None
}

// the parameter list as written, one entry per parameter
fn params(def: Node, lang: Language, src: &str) -> Vec<String> {
    let kinds = lang.param_list_kinds();
    let list = def
        .child_by_field_name("parameters")
        .filter(|n| kinds.contains(&n.kind()))
        .or_else(|| {
            // the first list in source order, never one inside the body
            let body = def.child_by_field_name("body");
            let mut stack = vec![def];
            while let Some(n) = stack.pop() {
                if kinds.contains(&n.kind()) {
                    return Some(n);
                }
                if Some(n) == body {
                    continue;
                }
                let mut c = n.walk();
                let kids: Vec<Node> = n.named_children(&mut c).collect();
                stack.extend(kids.into_iter().rev());
            }
            None
        });
    let Some(list) = list else { return Vec::new() };
    let mut c = list.walk();
    list.named_children(&mut c)
        .filter(|k| !lang.comment_kinds().contains(&k.kind()))
        .map(|k| clip(&oneline(&src[k.byte_range()]), ARG_CHARS + 12))
        .collect()
}

// Walks one function body into the steps a node graph draws: a call, a
// branch with an arm per way through it, a loop with its body, an exit, a
// closure. Anything else contributes the steps inside it, so an assignment
// shows as the calls on its right-hand side - which is all of it that runs.
struct Walker<'a> {
    lang: Language,
    src: &'a str,
    steps: usize,
    truncated: bool,
    // per enclosing construct: does a `break` inside it end a case rather than a loop
    breaks_case: Vec<bool>,
    // what the function calls, with the line of the first call - how a call
    // step finds the definition it reaches
    calls: &'a [(usize, usize)],
    funcs: &'a [FnNode],
    // the functions defined in this file, so a nested one links to itself
    siblings: &'a [usize],
}

impl<'a> Walker<'a> {
    fn text(&self, n: Node) -> &'a str {
        let src: &'a str = self.src;
        &src[n.byte_range()]
    }

    fn label(&self, n: Node) -> String {
        clip(&oneline(self.text(n)), LABEL_CHARS)
    }

    fn visit<'t>(&mut self, n: Node<'t>, nest: usize, depth: usize, out: &mut Vec<Value>) {
        if self.steps >= MAX_STEPS || nest > MAX_NESTING || depth > MAX_TREE_DEPTH {
            self.truncated = true;
            return;
        }
        let kind = n.kind();
        let lang = self.lang;
        if !n.is_named() || lang.comment_kinds().contains(&kind) {
            return;
        }
        if lang.func_kinds().contains(&kind) || lang.closure_kinds().contains(&kind) {
            self.closure(n, nest, depth, out);
        } else if lang.loop_kinds().contains(&kind) {
            self.looped(n, nest, depth, out);
        } else if self.is_if(kind) {
            self.branch(n, nest, depth, out);
        } else if lang.exit_kinds().contains(&kind) {
            self.exit(n, nest, depth, out);
        } else if self.is_call(kind) {
            self.call(n, nest, depth, out);
        } else {
            self.children(n, nest, depth + 1, out);
        }
    }

    // A node's children in order - unless some of them are the arms of a
    // many-way choice, which sit together under the statement choosing.
    fn children<'t>(&mut self, n: Node<'t>, nest: usize, depth: usize, out: &mut Vec<Value>) {
        let mut c = n.walk();
        let kids: Vec<Node<'t>> = n.named_children(&mut c).collect();
        if kids.iter().any(|k| self.is_arm(k.kind())) {
            self.cases(n, &kids, nest, depth, out);
            return;
        }
        for k in kids {
            self.visit(k, nest, depth, out);
        }
    }

    // a two-way choice: an `if`, a ternary, an `if` expression
    fn is_if(&self, kind: &str) -> bool {
        self.lang.branch_kinds().contains(&kind)
            && (kind.starts_with("if") || kind.contains("ternary") || kind == "conditional_expression")
    }

    // one arm of a many-way choice: a match arm, a case, a catch
    fn is_arm(&self, kind: &str) -> bool {
        // a default arm is no decision point, so the branch tables leave it out
        matches!(kind, "switch_default" | "default_case")
            || (self.lang.branch_kinds().contains(&kind) && !self.is_if(kind) && kind != "elif_clause")
    }

    // a call, a constructor call (js, ts, c++), or a rust macro - which runs
    // code just as a call does
    fn is_call(&self, kind: &str) -> bool {
        self.lang.call_kinds().contains(&kind)
            || kind == "new_expression"
            || (self.lang == Language::Rust && kind == "macro_invocation")
    }

    fn branch<'t>(&mut self, n: Node<'t>, nest: usize, depth: usize, out: &mut Vec<Value>) {
        let cond = n.child_by_field_name("condition");
        // the condition is evaluated before either side runs
        if let Some(c) = cond {
            self.visit(c, nest, depth + 1, out);
        }
        let (then, rest) = self.if_parts(n, cond);
        let mut yes = Vec::new();
        if let Some(t) = then {
            self.visit(t, nest + 1, depth + 1, &mut yes);
        }
        let no = self.else_steps(&rest, nest + 1, depth + 1);
        let kind = if n.kind().starts_with("if") { "if" } else { "ternary" };
        let label = cond.map(|c| self.label(c)).unwrap_or_else(|| kind.to_string());
        self.push_branch(out, kind, label, line(n), yes, no, rest.is_empty());
    }

    // the side taken when the condition holds, then whatever else follows
    fn if_parts<'t>(&self, n: Node<'t>, cond: Option<Node<'t>>) -> (Option<Node<'t>>, Vec<Node<'t>>) {
        let then = n
            .child_by_field_name("consequence")
            .or_else(|| n.child_by_field_name("body"));
        let mut rest = Vec::new();
        let mut unlabelled = Vec::new();
        let mut c = n.walk();
        for (i, k) in n.children(&mut c).enumerate() {
            if !k.is_named() || Some(k) == cond || Some(k) == then || self.lang.comment_kinds().contains(&k.kind()) {
                continue;
            }
            let field = n.field_name_for_child(i as u32);
            if field == Some("alternative") || matches!(k.kind(), "else_clause" | "elif_clause" | "else_if_clause") {
                rest.push(k);
            } else if field.is_none() {
                unlabelled.push(k);
            }
        }
        // zig's `if` expression labels nothing but its condition: the two
        // unlabelled children are the branches, in order
        if then.is_none() && !unlabelled.is_empty() {
            let then = unlabelled.remove(0);
            if rest.is_empty() {
                rest = unlabelled;
            }
            return (Some(then), rest);
        }
        (then, rest)
    }

    fn else_steps<'t>(&mut self, rest: &[Node<'t>], nest: usize, depth: usize) -> Vec<Value> {
        let mut out = Vec::new();
        let Some((&first, tail)) = rest.split_first() else {
            return out;
        };
        match first.kind() {
            // python's `elif` and odin's `else if` sit beside the `if`: each is
            // a branch of its own, with the rest of the chain as its else
            "elif_clause" | "else_if_clause" => {
                let cond = first.child_by_field_name("condition");
                if let Some(c) = cond {
                    self.visit(c, nest, depth, &mut out);
                }
                let mut yes = Vec::new();
                if let Some(t) = first.child_by_field_name("consequence") {
                    self.visit(t, nest + 1, depth + 1, &mut yes);
                }
                let no = self.else_steps(tail, nest + 1, depth + 1);
                let label = cond.map(|c| self.label(c)).unwrap_or_else(|| "elif".into());
                self.push_branch(&mut out, "if", label, line(first), yes, no, tail.is_empty());
            }
            // a wrapper around the else body, which may itself be an `if`
            "else_clause" => {
                let inner = ["alternative", "body", "consequence"]
                    .iter()
                    .find_map(|f| first.child_by_field_name(f))
                    .or_else(|| {
                        let mut c = first.walk();
                        let kids: Vec<Node<'t>> = first.named_children(&mut c).collect();
                        kids.into_iter().find(|k| !self.lang.comment_kinds().contains(&k.kind()))
                    });
                if let Some(i) = inner {
                    self.visit(i, nest, depth, &mut out);
                }
            }
            // go and c# put the else body, or the next `if`, there directly
            _ => self.visit(first, nest, depth, &mut out),
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn push_branch(
        &mut self,
        out: &mut Vec<Value>,
        kind: &str,
        label: String,
        at: usize,
        yes: Vec<Value>,
        no: Vec<Value>,
        implicit_else: bool,
    ) {
        self.steps += 1;
        out.push(json!({
            "t": "branch",
            "kind": kind,
            "label": label,
            "line": at,
            "arms": [
                {"label": "true", "steps": yes},
                // no `else` written: the false side carries straight on
                {"label": "false", "steps": no, "implicit": implicit_else},
            ],
        }));
    }

    // A many-way choice - a match, a switch, a select, a try with its catches - whose arms `n` holds.
    // The chooser is `n` itself (go, zig, odin, try) or its parent statement (rust, js, c, c#, python's match).
    fn cases<'t>(&mut self, n: Node<'t>, kids: &[Node<'t>], nest: usize, depth: usize, out: &mut Vec<Value>) {
        let subject_of = |s: Node<'t>| {
            ["value", "subject", "condition"]
                .iter()
                .find_map(|f| s.child_by_field_name(f))
        };
        let is_try = |s: Node<'t>| s.kind().contains("try");
        let (stmt, own) = if subject_of(n).is_some() || is_try(n) {
            (n, true)
        } else {
            match n.parent().filter(|p| subject_of(*p).is_some() || is_try(*p)) {
                Some(p) => (p, false),
                None => (n, true),
            }
        };
        let tried = is_try(stmt);
        let mut subject = subject_of(stmt);
        if own && subject.is_none() && !tried {
            // zig and c# switch expressions name their subject first, unlabelled
            subject = kids.iter().copied().find(|k| !self.is_arm(k.kind()));
        }
        // the subject is read once, before any arm; when the arms sit in a
        // block, the walk over the statement has already passed it
        if own {
            if let Some(s) = subject {
                self.visit(s, nest, depth + 1, out);
            }
        }
        let body = stmt.child_by_field_name("body").filter(|_| tried);
        let mut arms = Vec::new();
        if let Some(b) = body {
            let mut steps = Vec::new();
            self.visit(b, nest + 1, depth + 1, &mut steps);
            arms.push(json!({"label": "try", "line": line(b), "steps": steps}));
        }
        let ends_case = !tried && self.lang.break_ends_case();
        let mut after = Vec::new();
        for &k in kids {
            if self.is_arm(k.kind()) {
                self.breaks_case.push(ends_case);
                let steps = self.arm_steps(k, nest + 1, depth + 1);
                self.breaks_case.pop();
                arms.push(json!({"label": self.arm_label(k), "line": line(k), "steps": steps}));
            } else if Some(k) != subject && Some(k) != body {
                // `finally`, python's `try ... else`: they run once the arms are done
                after.push(k);
            }
        }
        let kind = if tried {
            "try"
        } else if stmt.kind().contains("match") {
            "match"
        } else if stmt.kind().contains("select") {
            "select"
        } else {
            "switch"
        };
        let label = subject.map(|s| self.label(s)).unwrap_or_else(|| kind.to_string());
        self.steps += 1;
        out.push(json!({"t": "branch", "kind": kind, "label": label, "line": line(stmt), "arms": arms}));
        for k in after {
            self.visit(k, nest, depth + 1, out);
        }
    }

    // What an arm matches on - its pattern, case value or caught exception.
    // Rust calls an arm's result `value`, so a pattern always wins.
    fn arm_head<'t>(&self, arm: Node<'t>) -> Option<Node<'t>> {
        ["pattern", "value", "type", "communication", "parameter", "parameters", "condition"]
            .iter()
            .find_map(|f| arm.child_by_field_name(f))
            .or_else(|| {
                arm.named_child(0).filter(|c| {
                    let k = c.kind();
                    k.ends_with("pattern") || k == "catch_declaration" || k == "discard"
                })
            })
    }

    fn arm_label(&self, arm: Node) -> String {
        let kind = arm.kind();
        let head = self.arm_head(arm).map(|h| self.label(h));
        if kind.contains("catch") {
            return match head {
                Some(h) if h.starts_with('(') => format!("catch {h}"),
                Some(h) => format!("catch ({h})"),
                None => "catch".into(),
            };
        }
        if kind.contains("except") {
            return head.map_or_else(|| "except".into(), |h| format!("except {h}"));
        }
        let text = head.unwrap_or_else(|| arm_text(self.text(arm)));
        if text.is_empty() || kind.contains("default") {
            "default".into()
        } else {
            text
        }
    }

    fn arm_steps<'t>(&mut self, arm: Node<'t>, nest: usize, depth: usize) -> Vec<Value> {
        let head = self.arm_head(arm);
        let mut out = Vec::new();
        let mut c = arm.walk();
        let kids: Vec<Node<'t>> = arm.named_children(&mut c).collect();
        for k in kids {
            if Some(k) != head {
                self.visit(k, nest, depth, &mut out);
            }
        }
        out
    }

    fn looped<'t>(&mut self, n: Node<'t>, nest: usize, depth: usize, out: &mut Vec<Value>) {
        // odin keeps a loop's body under `consequence`
        let body = n
            .child_by_field_name("body")
            .or_else(|| n.child_by_field_name("consequence"));
        let label = match body {
            Some(b) => {
                let head = format!(
                    "{} {}",
                    &self.src[n.start_byte()..b.start_byte()],
                    &self.src[b.end_byte()..n.end_byte()]
                );
                clip(oneline(&head).trim_end_matches([';', ':', '{', ' ']), LABEL_CHARS)
            }
            None => self.label(n),
        };
        let mut inner = Vec::new();
        let mut c = n.walk();
        let kids: Vec<Node<'t>> = n.named_children(&mut c).collect();
        self.breaks_case.push(false);
        match body {
            // a `do ... while` tests its condition after each pass, not before
            Some(b) if n.kind().starts_with("do") => {
                self.visit(b, nest + 1, depth + 1, &mut inner);
                for k in kids.into_iter().filter(|k| *k != b) {
                    self.visit(k, nest + 1, depth + 1, &mut inner);
                }
            }
            Some(b) => {
                // the header - the iterable, the condition - is read before the first pass
                for k in kids.into_iter().filter(|k| *k != b) {
                    self.visit(k, nest, depth + 1, out);
                }
                self.visit(b, nest + 1, depth + 1, &mut inner);
            }
            // a comprehension is all body
            None => {
                for k in kids {
                    self.visit(k, nest + 1, depth + 1, &mut inner);
                }
            }
        }
        self.breaks_case.pop();
        self.steps += 1;
        out.push(json!({
            "t": "loop",
            "kind": loop_label(n.kind()),
            "label": label,
            "line": line(n),
            "body": inner,
        }));
    }

    fn exit<'t>(&mut self, n: Node<'t>, nest: usize, depth: usize, out: &mut Vec<Value>) {
        let kind = n.kind();
        let what = ["return", "throw", "raise", "break", "continue"]
            .into_iter()
            .find(|w| kind.starts_with(w))
            .unwrap_or("return");
        // in a c-family or go switch `break` ends the case, which the end of
        // the arm already draws
        if what == "break" && self.breaks_case.last() == Some(&true) {
            return;
        }
        // the value returned or thrown is computed first
        let mut c = n.walk();
        let kids: Vec<Node<'t>> = n.named_children(&mut c).collect();
        for k in kids {
            self.visit(k, nest, depth + 1, out);
        }
        self.steps += 1;
        out.push(json!({"t": "exit", "kind": what, "label": self.label(n), "line": line(n)}));
    }

    fn call<'t>(&mut self, n: Node<'t>, nest: usize, depth: usize, out: &mut Vec<Value>) {
        let callee = ["function", "constructor", "type", "macro"]
            .iter()
            .find_map(|f| n.child_by_field_name(f));
        // the callee expression runs first - `a().b()` calls `a` before `b` -
        // then each argument, in order
        if let Some(c) = callee {
            self.visit(c, nest, depth + 1, out);
        }
        let mut c = n.walk();
        let rest: Vec<Node<'t>> = n.named_children(&mut c).filter(|k| Some(*k) != callee).collect();
        for &k in &rest {
            self.visit(k, nest, depth + 1, out);
        }

        let macro_call = n.kind() == "macro_invocation";
        let args: Vec<String> = match n.child_by_field_name("arguments") {
            Some(a) => {
                let mut c = a.walk();
                let list: Vec<Node> = a
                    .named_children(&mut c)
                    .filter(|k| !self.lang.comment_kinds().contains(&k.kind()))
                    .collect();
                list.iter()
                    .take(MAX_ARGS)
                    .map(|k| clip(&oneline(self.text(*k)), ARG_CHARS))
                    .collect()
            }
            // a macro's tokens are not parsed, so they are shown as written
            None if macro_call => rest
                .iter()
                .map(|k| {
                    let t = oneline(self.text(*k));
                    clip(t.trim_start_matches(['(', '[', '{']).trim_end_matches([')', ']', '}']), ARG_CHARS * 2)
                })
                .filter(|t| !t.is_empty())
                .collect(),
            None => Vec::new(),
        };
        // a function written and called on the spot - `go func() { .. }()`, an
        // iife - has no name, and its text is already drawn as the closure
        let inline = callee.is_some_and(|c| {
            self.lang.func_kinds().contains(&c.kind()) || self.lang.closure_kinds().contains(&c.kind())
        });
        let text = match callee {
            Some(_) if inline => "(closure)".to_string(),
            Some(c) => oneline(self.text(c)),
            None => String::new(),
        };
        let (qual, name) = split_callee(&text);
        let mut name = clip(&name, LABEL_CHARS);
        let target = self.resolve(&name, line(n));
        if macro_call {
            name.push('!');
        }
        let mode = match n.parent().map(|p| p.kind()) {
            Some("await_expression" | "await") => Some("await"),
            Some("defer_statement") => Some("defer"),
            Some("go_statement") => Some("go"),
            Some("try_expression") => Some("try"),
            _ if matches!(n.kind(), "new_expression" | "object_creation_expression") => Some("new"),
            _ => None,
        };
        self.steps += 1;
        out.push(json!({
            "t": "call",
            "name": name,
            "qual": qual,
            "line": line(n),
            "args": args,
            "mode": mode,
            "target": target,
        }));
    }

    // The definition a call reaches, if the resolver found one: the same name, nearest the call's line.
    // An rpc stub's spelling can differ from its handler's by case and underscores alone.
    fn resolve(&self, name: &str, at: usize) -> Value {
        let norm = |s: &str| s.replace('_', "").to_ascii_lowercase();
        let want = norm(name);
        let named: Vec<(usize, usize)> = self
            .calls
            .iter()
            .copied()
            .filter(|&(t, _)| norm(&self.funcs[t].name) == want)
            .collect();
        named
            .iter()
            .find(|&&(_, l)| l == at)
            .or(named.first())
            .map_or(Value::Null, |&(t, _)| self.funcs[t].brief(t))
    }

    // A function inside this one: a named one is linked to its own node in the map rather than drawn twice;
    // an anonymous closure has no other home, so its body is drawn here.
    fn closure<'t>(&mut self, n: Node<'t>, nest: usize, depth: usize, out: &mut Vec<Value>) {
        let (s, e) = (line(n), n.end_position().row + 1);
        let own = self
            .siblings
            .iter()
            .copied()
            .find(|&i| self.funcs[i].start == s && self.funcs[i].end == e && !self.funcs[i].module);
        if let Some(id) = own {
            self.steps += 1;
            out.push(json!({
                "t": "def",
                "label": self.funcs[id].name,
                "line": s,
                "target": self.funcs[id].brief(id),
            }));
            return;
        }
        let params = n.child_by_field_name("parameters");
        let label = params.map_or_else(|| "closure".to_string(), |p| format!("closure {}", oneline(self.text(p))));
        let mut inner = Vec::new();
        self.breaks_case.push(false);
        match n.child_by_field_name("body") {
            Some(b) => self.visit(b, nest + 1, depth + 1, &mut inner),
            None => {
                let mut c = n.walk();
                let kids: Vec<Node<'t>> = n.named_children(&mut c).filter(|k| Some(*k) != params).collect();
                for k in kids {
                    self.visit(k, nest + 1, depth + 1, &mut inner);
                }
            }
        }
        self.breaks_case.pop();
        self.steps += 1;
        out.push(json!({"t": "closure", "label": clip(&label, LABEL_CHARS), "line": s, "body": inner}));
    }
}

fn line(n: Node) -> usize {
    n.start_position().row + 1
}

fn oneline(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn clip(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

// An arm's head when the grammar labels none of it: the text up to `=>`, or
// to a `:` that is not part of `::`, with a leading `case` dropped.
pub(super) fn arm_text(arm: &str) -> String {
    let first = arm.lines().next().unwrap_or_default();
    let bytes = first.as_bytes();
    let mut end = first.len();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'=' if bytes.get(i + 1) == Some(&b'>') => {
                end = i;
                break;
            }
            b':' if bytes.get(i + 1) == Some(&b':') => i += 1,
            b':' | b'{' => {
                end = i;
                break;
            }
            _ => {}
        }
        i += 1;
    }
    let head = first[..end].trim();
    let head = head.strip_prefix("case ").unwrap_or(if head == "case" { "" } else { head });
    clip(head.trim(), LABEL_CHARS)
}

// `billing::charge` -> (Some("billing"), "charge"); generic arguments name no
// part of the callee, so `Vec::<u8>::new` reads as `Vec::new`
pub(super) fn split_callee(text: &str) -> (Option<String>, String) {
    let mut plain = String::new();
    let mut depth = 0usize;
    for ch in text.chars() {
        match ch {
            '<' => depth += 1,
            '>' if depth > 0 => depth -= 1,
            _ if depth == 0 => plain.push(ch),
            _ => {}
        }
    }
    let plain = plain.replace("::::", "::");
    let cut = ["::", "->", "."]
        .iter()
        .filter_map(|sep| plain.rfind(sep).map(|i| (i, sep.len())))
        .max_by_key(|&(i, _)| i);
    match cut {
        Some((i, len)) if i > 0 => (
            Some(clip(plain[..i].trim_end_matches('?'), 32)),
            plain[i + len..].trim().to_string(),
        ),
        _ => (None, plain.trim().to_string()),
    }
}
