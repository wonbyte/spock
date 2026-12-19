//! `// spock: unreachable`: a comment that claims an arm of a decision, or an action, is never
//! taken by design (RFD0027). `spock lint` checks the claim instead of trusting it: the arm's
//! or the action's `dead-arm` / `dead-action` finding goes quiet, and a model whose search
//! takes it gets an `unreachable-taken` error.
//!
//! A directive is a line comment whose text starts with `spock:`. It marks
//!
//! - the arm, or the action, that starts the line right below it: the comment sits in the run
//!   of comment lines directly above a `match` arm's pattern or an `action`; above a
//!   `require let`, it marks the arm that refuses the step, when the pattern doesn't match;
//! - the arm whose `{ }` block it opens: the comment follows the block's `{`, on the same line
//!   or in the run of comment lines right after it (an `if`'s `then` block, an `else` block,
//!   a `match` arm's block).
//!
//! Anything after `--` is the reason, for the reader. Directives are read from the source text,
//! so they need no change to the language, its parser, its formatter or its editors.

use spock_ir::{Program, Span};
use spock_syntax::ast::{self, Block, Expr, ExprKind, FnKind, Item, Stmt};

/// What a directive marks.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Target {
    /// Arm `index` of the `of` arms of the decision at `lo..hi`: an `if`'s condition or a
    /// `match`'s scrutinee, as the engine names it.
    Arm { lo: u32, hi: u32, index: u32, of: u32 },
    /// The action whose item starts on `line` (1-based).
    Action { line: usize },
    /// Arm `index` of a `match` (scrutinee at `lo..hi`) that has a guard. The engine lowers a
    /// guarded `match` into other decisions, so lint can't name its arms: a directive here is
    /// checked by nothing (`directive-unchecked`).
    GuardedArm { lo: u32, hi: u32, index: u32 },
}

/// What a directive says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Claim {
    /// `spock: unreachable`.
    Unreachable,
    /// `spock: <word>` for any other word.
    Unknown(String),
}

/// One `// spock:` comment.
#[derive(Clone, Debug)]
pub(crate) struct Directive {
    /// The file it's in, as `Program::files` names it.
    pub(crate) path: String,
    /// The comment, from `//` to the end of its line, in the program's spans.
    pub(crate) span: Span,
    pub(crate) claim: Claim,
    pub(crate) target: Option<Target>,
    /// Its place names more than one target (the line after an arm block's `{` that is also
    /// directly above a `require let`), so it marks none of them.
    pub(crate) ambiguous: bool,
}

/// The directives of every file of a program.
#[derive(Default)]
pub(crate) struct Directives {
    pub(crate) all: Vec<Directive>,
    /// Each file's text, by path, read once.
    texts: std::collections::HashMap<String, String>,
}

impl Directives {
    /// The directives of `program`'s files: `source` for `spec`, the others read from disk.
    pub(crate) fn of(spec: &str, source: &str, program: &Program) -> Directives {
        let mut all = Vec::new();
        let mut texts = std::collections::HashMap::new();
        for (index, path) in program.files.iter().enumerate() {
            let text = if path == spec {
                source.to_string()
            } else {
                match std::fs::read_to_string(path) {
                    Ok(text) => text,
                    Err(_) => continue,
                }
            };
            all.extend(scan(path, index as u32, &text));
            texts.insert(path.clone(), text);
        }
        Directives { all, texts }
    }

    /// The `unreachable` directive on arm `index` of the decision at `decision`, if any.
    pub(crate) fn arm(
        &self,
        program: &Program,
        decision: Span,
        index: u32,
        of: u32,
    ) -> Option<&Directive> {
        let path = program.files.get(decision.file as usize)?;
        let want = Target::Arm { lo: decision.lo, hi: decision.hi, index, of };
        self.all.iter().find(|d| {
            d.claim == Claim::Unreachable && &d.path == path && d.target.as_ref() == Some(&want)
        })
    }

    /// The `unreachable` directive on the action that starts at `at`, if any.
    pub(crate) fn action(&self, program: &Program, at: Span) -> Option<&Directive> {
        let path = program.files.get(at.file as usize)?;
        let want = self.action_target(path, at)?;
        self.all.iter().find(|d| {
            d.claim == Claim::Unreachable && &d.path == path && d.target.as_ref() == Some(&want)
        })
    }

    /// The target an action starting at `at` in `path` has.
    fn action_target(&self, path: &str, at: Span) -> Option<Target> {
        let text = self.texts.get(path)?;
        Some(Target::Action { line: spock_syntax::line_col(text, at.lo).0 })
    }

    /// The `unreachable` directives on arms that the search of `program` can't check: those
    /// whose decision isn't among `arms`, which `check_arms` gives for every decision of the
    /// code it compiles, taken or not. An arm of `init`, of an invariant's or a property's
    /// helper, or of a `fn` the actions never call, is never searched.
    pub(crate) fn unchecked_arms(
        &self,
        program: &Program,
        arms: &[spock_engine::Arm],
    ) -> Vec<&Directive> {
        let known: std::collections::HashSet<(&str, Target)> = arms
            .iter()
            .filter_map(|a| {
                let path = program.files.get(a.decision.file as usize)?;
                let (lo, hi, index, of) = (a.decision.lo, a.decision.hi, a.index, a.of);
                Some((path.as_str(), Target::Arm { lo, hi, index, of }))
            })
            .collect();
        self.unchecked(|t| matches!(t, Target::Arm { .. }), &known)
    }

    /// The `unreachable` directives on actions that the coverage search of `program` can't
    /// check: those that aren't among `actions`, the actions `next` takes (`init` and `next`
    /// themselves aren't). With no `actions`, the search gave no coverage, so none is checked.
    pub(crate) fn unchecked_actions(
        &self,
        program: &Program,
        actions: Option<&[spock_ir::ActionId]>,
    ) -> Vec<&Directive> {
        let known: std::collections::HashSet<(&str, Target)> = actions
            .unwrap_or_default()
            .iter()
            .filter_map(|&id| {
                let span = program.actions[id.index()].span;
                let path = program.files.get(span.file as usize)?;
                Some((path.as_str(), self.action_target(path, span)?))
            })
            .collect();
        self.unchecked(|t| matches!(t, Target::Action { .. }), &known)
    }

    fn unchecked(
        &self,
        kind: impl Fn(&Target) -> bool,
        known: &std::collections::HashSet<(&str, Target)>,
    ) -> Vec<&Directive> {
        self.all
            .iter()
            .filter(|d| d.claim == Claim::Unreachable)
            .filter(|d| {
                d.target
                    .as_ref()
                    .is_some_and(|t| kind(t) && !known.contains(&(d.path.as_str(), t.clone())))
            })
            .collect()
    }
}

/// The directives in one file, each with the target its place gives it.
pub(crate) fn scan(path: &str, file: u32, text: &str) -> Vec<Directive> {
    let lines = Lines::of(text);
    let blocks = block_comments(text);
    let in_block = |at: u32| blocks.iter().any(|&(lo, hi)| lo <= at && at < hi);
    let comments: Vec<(u32, u32, Claim)> = (0..lines.starts.len())
        .filter_map(|line| {
            let (lo, hi) = lines.range(line);
            let body = &text[lo as usize..hi as usize];
            let at = comment_start(body)?;
            // A `//` inside a `/* */` comment (code commented out) is no directive.
            if in_block(lo + at as u32) {
                return None;
            }
            // `/// spock:` too: spock has no doc comments, so it is the same comment.
            let rest = body[at + 2..].trim_start_matches('/').trim_start();
            let words = rest.strip_prefix("spock:")?;
            let head = words.split("--").next().unwrap_or("").trim();
            let claim = if head == "unreachable" {
                Claim::Unreachable
            } else {
                Claim::Unknown(head.to_string())
            };
            Some((lo + at as u32, hi, claim))
        })
        .collect();
    if comments.is_empty() {
        return Vec::new();
    }
    let places = spock_syntax::parse(text).map(|f| places(&f, text, &lines)).unwrap_or_default();
    comments
        .into_iter()
        .map(|(lo, hi, claim)| {
            let line = lines.line_of(lo);
            // On a line with several blocks' `{`, the comment marks the nearest before it.
            let here: Vec<&Place> =
                places.iter().filter(|p| p.line == line && lo >= p.after).collect();
            let nearest = here.iter().map(|p| p.after).max();
            let mut targets: Vec<&Target> =
                here.iter().filter(|p| Some(p.after) == nearest).map(|p| &p.target).collect();
            targets.dedup();
            // A place that names two targets marks neither: guessing would check a claim the
            // author didn't make, and quiet the finding they meant to quiet.
            let ambiguous = targets.len() > 1;
            let target = if ambiguous { None } else { targets.first().map(|&t| t.clone()) };
            Directive {
                path: path.to_string(),
                span: Span { file, lo, hi },
                claim,
                target,
                ambiguous,
            }
        })
        .collect()
}

/// The byte ranges of `text`'s `/* */` comments, which nest as the lexer's do, outside string
/// and character literals and `//` comments.
fn block_comments(text: &str) -> Vec<(u32, u32)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let (mut i, mut depth, mut start) = (0, 0usize, 0);
    while i < bytes.len() {
        let next = bytes.get(i + 1).copied();
        if depth > 0 {
            match (bytes[i], next) {
                (b'/', Some(b'*')) => {
                    depth += 1;
                    i += 2;
                }
                (b'*', Some(b'/')) => {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        out.push((start as u32, i as u32));
                    }
                }
                _ => i += 1,
            }
            continue;
        }
        match (bytes[i], next) {
            (b'/', Some(b'*')) => {
                (depth, start) = (1, i);
                i += 2;
            }
            // A line comment: skip to its line's end.
            (b'/', Some(b'/')) => {
                i = text[i..].find('\n').map_or(bytes.len(), |n| i + n);
            }
            (b'"', _) => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
            }
            // A character literal (`'"'`, `'\\''`): skip it whole, or just the `'`.
            (b'\'', _) => {
                let line_end = text[i..].find('\n').map_or(bytes.len(), |n| i + n);
                i += 1 + char_literal_width(&text[i..line_end]).unwrap_or(0);
            }
            _ => i += 1,
        }
    }
    if depth > 0 {
        out.push((start as u32, bytes.len() as u32));
    }
    out
}

/// The width after a `'` that starts `line` of the character literal it opens, through its
/// closing `'`, or `None` when it opens none.
fn char_literal_width(line: &str) -> Option<usize> {
    let rest = line.get(1..)?;
    let width = if let Some(escaped) = rest.strip_prefix('\\') {
        escaped.chars().next().map_or(1, |c| 1 + c.len_utf8())
    } else {
        rest.chars().next().map_or(0, char::len_utf8)
    };
    (line.as_bytes().get(1 + width) == Some(&b'\'')).then_some(width + 1)
}

/// Where `//` starts a comment in `line`, outside a string literal.
fn comment_start(line: &str) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut in_string = false;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if in_string => i += 1,
            b'"' => in_string = !in_string,
            // A character literal, so its `"` opens no string: `'"'`, `'\\''`, `'é'`.
            b'\'' if !in_string => {
                if let Some(width) = char_literal_width(&line[i..]) {
                    i += width;
                }
            }
            b'/' if !in_string && bytes.get(i + 1) == Some(&b'/') => return Some(i),
            _ => {}
        }
        i += 1;
    }
    None
}

/// The byte offset each line of a text starts at.
struct Lines<'a> {
    text: &'a str,
    starts: Vec<u32>,
}

impl<'a> Lines<'a> {
    fn of(text: &'a str) -> Lines<'a> {
        let mut starts = vec![0];
        starts.extend(text.match_indices('\n').map(|(i, _)| i as u32 + 1));
        if starts.last() == Some(&(text.len() as u32)) && !text.is_empty() {
            starts.pop();
        }
        Lines { text, starts }
    }

    /// The 0-based line `offset` is on.
    fn line_of(&self, offset: u32) -> usize {
        self.starts.partition_point(|&s| s <= offset) - 1
    }

    /// The line's bytes, without its newline.
    fn range(&self, line: usize) -> (u32, u32) {
        let lo = self.starts[line];
        let hi = self.starts.get(line + 1).map_or(self.text.len() as u32, |&next| next - 1);
        (lo, hi)
    }

    fn content(&self, line: usize) -> &'a str {
        let (lo, hi) = self.range(line);
        &self.text[lo as usize..hi as usize]
    }

    fn is_comment(&self, line: usize) -> bool {
        self.content(line).trim_start().starts_with("//")
    }
}

/// A line a directive may sit on to mark `target`: from byte `after` on, so a comment after
/// a block's `{` on the `{` line counts and one before it doesn't.
struct Place {
    line: usize,
    after: u32,
    target: Target,
}

/// Every place a directive may sit, for every arm and action of `file`.
fn places(file: &ast::File, text: &str, lines: &Lines) -> Vec<Place> {
    let mut walk = Walk { text, lines, out: Vec::new() };
    for item in &file.items {
        match item {
            Item::Fn(function) => walk.function(function),
            Item::Impl(impl_) => impl_.items.iter().for_each(|f| walk.function(f)),
            Item::Const(constant) => {
                if let Some(value) = &constant.value {
                    walk.expr(value);
                }
            }
            Item::Actor(actor) => {
                for hook in [&actor.init, &actor.done, &actor.loop_body].into_iter().flatten() {
                    walk.block(&hook.body);
                }
                actor.methods.iter().for_each(|f| walk.function(f));
            }
            Item::Use(_)
            | Item::Type(_)
            | Item::Struct(_)
            | Item::Trait(_)
            | Item::Spec(_)
            | Item::Model(_)
            | Item::Test(_) => {}
        }
    }
    walk.out
}

struct Walk<'a, 'l> {
    text: &'a str,
    lines: &'l Lines<'a>,
    out: Vec<Place>,
}

impl Walk<'_, '_> {
    /// The comment lines directly above the line `lo` starts, if nothing precedes `lo` on it.
    fn above(&mut self, lo: u32, target: &Target) {
        let line = self.lines.line_of(lo);
        let start = self.lines.starts[line];
        if !self.text[start as usize..lo as usize].trim().is_empty() {
            return;
        }
        for above in (0..line).rev() {
            if !self.lines.is_comment(above) {
                break;
            }
            self.out.push(Place { line: above, after: 0, target: target.clone() });
        }
    }

    /// The rest of the line of the `{` at `lo`, and the comment lines right after it.
    fn inside(&mut self, lo: u32, target: &Target) {
        let line = self.lines.line_of(lo);
        self.out.push(Place { line, after: lo + 1, target: target.clone() });
        for below in line + 1..self.lines.starts.len() {
            if !self.lines.is_comment(below) {
                break;
            }
            self.out.push(Place { line: below, after: 0, target: target.clone() });
        }
    }

    /// `body` as an arm: the place inside its block, when it is one.
    fn arm_body(&mut self, body: &Expr, target: &Target) {
        if let ExprKind::Block(block) = &body.kind {
            self.inside(block.span.lo, target);
        }
    }

    fn function(&mut self, function: &ast::FnItem) {
        if function.kind == FnKind::Action {
            let line = self.lines.line_of(function.span.lo) + 1;
            self.above(function.span.lo, &Target::Action { line });
        }
        self.block(&function.body);
    }

    fn block(&mut self, block: &Block) {
        for stmt in &block.stmts {
            match stmt {
                Stmt::Let { value, .. } => self.expr(value),
                // `require let p = e;` is a match of `e` with two arms: `p`'s, and the one
                // that refuses the step. A directive above it marks the refusal.
                Stmt::RequireLet { value, span, .. } => {
                    let refusal =
                        Target::Arm { lo: value.span.lo, hi: value.span.hi, index: 1, of: 2 };
                    self.above(span.lo, &refusal);
                    // And one at the end of its line, after the value: the place that marks
                    // the refusal however `spock fmt` lays out the lines above it.
                    let line = self.lines.line_of(value.span.hi);
                    self.out.push(Place { line, after: value.span.hi, target: refusal.clone() });
                    self.expr(value);
                }
                Stmt::Require { cond, .. } => self.expr(cond),
                Stmt::Send { target, msg, .. } => {
                    self.expr(target);
                    self.expr(msg);
                }
                Stmt::SendAll { targets, msg, .. } => {
                    self.expr(targets);
                    self.expr(msg);
                }
            }
        }
        self.expr(&block.tail);
    }

    fn exprs<'e>(&mut self, exprs: impl IntoIterator<Item = &'e Expr>) {
        for e in exprs {
            self.expr(e);
        }
    }

    fn binders(&mut self, binders: &[ast::Binder]) {
        for binder in binders {
            if let ast::Domain::In(set) = &binder.domain {
                self.expr(set);
            }
        }
    }

    fn expr(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::If { cond, then, otherwise } => {
                let arm = |index| Target::Arm { lo: cond.span.lo, hi: cond.span.hi, index, of: 2 };
                self.expr(cond);
                self.inside(then.span.lo, &arm(0));
                self.block(then);
                if let Some(otherwise) = otherwise {
                    // An `else if`'s arm is the inner `if`, whose own arms take directives.
                    self.arm_body(otherwise, &arm(1));
                    self.expr(otherwise);
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                self.expr(scrutinee);
                let of = arms.len() as u32;
                // The engine lowers a `match` with a guard into other decisions, whose arms
                // aren't the source's: its arms' directives can't be checked.
                let guarded = arms.iter().any(|arm| arm.guard.is_some());
                for (index, arm) in arms.iter().enumerate() {
                    let (lo, hi, index) = (scrutinee.span.lo, scrutinee.span.hi, index as u32);
                    let target = if guarded {
                        Target::GuardedArm { lo, hi, index }
                    } else {
                        Target::Arm { lo, hi, index, of }
                    };
                    self.above(arm.span.lo, &target);
                    self.arm_body(&arm.body, &target);
                    if let Some(guard) = &arm.guard {
                        self.expr(guard);
                    }
                    self.expr(&arm.body);
                }
            }
            ExprKind::Tuple(items) | ExprKind::Set(items) | ExprKind::Seq(items) => {
                self.exprs(items)
            }
            ExprKind::SetOf { value, binders, filter } => {
                self.binders(binders);
                self.expr(value);
                self.exprs(filter.as_deref());
            }
            ExprKind::Map(pairs) => {
                for (key, value) in pairs {
                    self.expr(key);
                    self.expr(value);
                }
            }
            ExprKind::MapOf { key, value, binders } => {
                self.binders(binders);
                self.expr(key);
                self.expr(value);
            }
            ExprKind::Struct { fields, base, .. } => {
                self.exprs(fields.iter().filter_map(|(_, v)| v.as_ref()));
                self.exprs(base.as_deref());
            }
            ExprKind::Call { callee: base, args }
            | ExprKind::Method { receiver: base, args, .. } => {
                self.expr(base);
                self.exprs(args.iter().map(|a| &a.value));
            }
            ExprKind::Field { base, .. }
            | ExprKind::Component { base, .. }
            | ExprKind::Unary { operand: base, .. }
            | ExprKind::Try(base) => self.expr(base),
            ExprKind::Index { base: a, index: b }
            | ExprKind::Binary { lhs: a, rhs: b, .. }
            | ExprKind::Range { lo: a, hi: b, .. } => {
                self.expr(a);
                self.expr(b);
            }
            ExprKind::Block(block) | ExprKind::Within { body: block, .. } => self.block(block),
            ExprKind::Quant { binders, body, .. }
            | ExprKind::Any { binders, body: ast::AnyBody::Block(body) } => {
                self.binders(binders);
                self.block(body);
            }
            ExprKind::Any { binders, body: ast::AnyBody::Arms(arms) } => {
                self.binders(binders);
                self.exprs(arms);
            }
            ExprKind::Random { set, outcome, .. } => {
                self.expr(set);
                self.block(outcome);
            }
            ExprKind::Closure { body, .. } => self.expr(body),
            ExprKind::Receive { arms } => {
                for arm in arms {
                    self.exprs(arm.guard.as_ref());
                    self.expr(&arm.body);
                }
            }
            ExprKind::Bool(_)
            | ExprKind::Int(_)
            | ExprKind::BitVec(_)
            | ExprKind::Float(_)
            | ExprKind::Char(_)
            | ExprKind::Str(_)
            | ExprKind::Path(_)
            | ExprKind::GenericPath { .. }
            | ExprKind::SelfValue
            | ExprKind::SelfPid
            | ExprKind::Hole => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn targets(text: &str) -> Vec<(usize, Option<Target>, Claim)> {
        let lines = Lines::of(text);
        scan("t.spock", 0, text)
            .into_iter()
            .map(|d| (lines.line_of(d.span.lo) + 1, d.target, d.claim))
            .collect()
    }

    const SPEC: &str = "\
struct S { x: 0..=2, o: Option<0..=2> }

impl S {
    // spock: unreachable -- never enabled
    action stop(self) -> S {
        self
    }

    action step(self) -> S {
        // spock: unreachable -- o is always set
        require let Some(z) = self.o;
        let y = match self.o {
            Some(v) => v,
            // spock: unreachable -- o is always set
            None => 0,
        };
        if self.x == 1 { // spock: unreachable
            self
        } else if self.x == 2 {
            self
        } else {
            // spock: unreachable -- the last one
            S { x: y, o: self.o }
        }
    }
}
";

    #[test]
    fn a_directive_marks_the_arm_or_action_its_place_names() {
        let found = targets(SPEC);
        let lines: Vec<usize> = found.iter().map(|(l, _, _)| *l).collect();
        assert_eq!(lines, [4, 10, 14, 17, 22]);
        assert_eq!(found[0].1, Some(Target::Action { line: 5 }));
        let arm = |i: usize| match &found[i].1 {
            Some(Target::Arm { index, of, .. }) => (*index, *of),
            other => panic!("{other:?}"),
        };
        assert_eq!(arm(1), (1, 2), "the refusal of `require let`");
        assert_eq!(arm(2), (1, 2), "the `None` arm");
        assert_eq!(arm(3), (0, 2), "the `then` arm of `self.x == 1`");
        assert_eq!(arm(4), (1, 2), "the `else` arm of `self.x == 2`");
        assert!(found.iter().all(|(_, _, c)| *c == Claim::Unreachable));
    }

    #[test]
    fn a_directive_elsewhere_marks_nothing() {
        let text = "\
struct S { x: Int }

impl S {
    action step(self) -> S {
        // spock: unreachable
        let y = 1;

        // spock: unreachble
        self
    }
}
";
        let found = targets(text);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].1, None);
        assert_eq!(found[1].2, Claim::Unknown("unreachble".into()));
    }

    #[test]
    fn a_comment_after_several_braces_marks_the_nearest_block() {
        let text = "\
fn f(b: Bool) -> Int {
    if b { 1 } else { // spock: unreachable
        2
    }
}
";
        let found = targets(text);
        assert!(matches!(found[0].1, Some(Target::Arm { index: 1, .. })), "{found:?}");
    }

    #[test]
    fn a_place_that_names_two_targets_marks_neither() {
        // Right after the `then` block's `{` and directly above a `require let`: either could
        // be meant, so neither is marked and lint says so.
        let text = "\
struct S { o: Option<0..=2> }

impl S {
    action step(self) -> S {
        if self.o == None {
            // spock: unreachable
            require let Some(z) = self.o;
            self
        } else {
            self
        }
    }
}
";
        let found = scan("t.spock", 0, text);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].target, None);
        assert!(found[0].ambiguous);

        // On the `{` line it marks the arm; after a blank line, the `require let`.
        let on_brace =
            text.replace(" {\n            // spock: unreachable", " { // spock: unreachable");
        let found = targets(&on_brace);
        assert!(matches!(found[0].1, Some(Target::Arm { index: 0, .. })), "{found:?}");
        let spaced = text.replace(" {\n            // spock:", " {\n\n            // spock:");
        let found = scan("t.spock", 0, &spaced);
        assert!(!found[0].ambiguous);
        assert!(matches!(found[0].target, Some(Target::Arm { index: 1, of: 2, .. })));
    }

    #[test]
    fn a_comment_at_the_end_of_a_require_let_marks_its_refusal() {
        // The placement that survives `spock fmt`, which drops a blank line after a `{`.
        let text = "\
struct S { o: Option<0..=2> }

impl S {
    action step(self) -> S {
        if self.o == None {
            require let Some(z) = self.o; // spock: unreachable -- o is set here
            self
        } else {
            self
        }
    }
}
";
        let found = scan("t.spock", 0, text);
        assert!(!found[0].ambiguous);
        assert!(matches!(found[0].target, Some(Target::Arm { index: 1, of: 2, .. })));
    }

    #[test]
    fn an_arm_of_a_guarded_match_is_marked_as_one() {
        // The engine lowers a guarded `match` into other decisions: lint can't check it.
        let text = "\
fn f(o: Option<0..=2>) -> Int {
    match o {
        Some(v) if v > 1 => 0,
        // spock: unreachable
        Some(v) => v,
        None => 1,
    }
}
";
        let found = targets(text);
        assert!(matches!(found[0].1, Some(Target::GuardedArm { index: 1, .. })), "{found:?}");
    }

    #[test]
    fn a_directive_in_a_block_comment_isnt_one_and_a_triple_slash_is() {
        let text = "\
fn f(b: Bool) -> Int {
    /* if b {
        // spock: unreachable
        1
    } /* nested */ else { 2 } */
    if b {
        /// spock: unreachable
        1
    } else {
        2
    }
}
";
        let found = targets(text);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, 7);
        assert!(matches!(found[0].1, Some(Target::Arm { index: 0, .. })), "{found:?}");
        assert_eq!(block_comments("a /* b /* c */ d */ e"), [(2, 19)]);
        assert_eq!(block_comments(r#"s = "/*"; '"'; // /* x"#), []);
    }

    #[test]
    fn a_comment_in_a_string_isnt_a_directive() {
        assert_eq!(comment_start(r#"let s = "// spock: unreachable";"#), None);
        assert_eq!(comment_start(r#"let s = "a \" // b"; // c"#), Some(21));
        assert_eq!(comment_start("x // spock: unreachable"), Some(2));
        // A character literal's `"` opens no string.
        assert_eq!(comment_start(r#"let q = '"'; // c"#), Some(13));
        assert_eq!(comment_start(r#"let q = '\''; // c"#), Some(14));
        assert_eq!(comment_start("let q = 'é'; // c"), Some(14));
    }
}
