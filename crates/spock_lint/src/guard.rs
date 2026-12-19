//! Verifying `redundant-guard` by deleting the guard and re-running exact BFS across every
//! model of the file whose search finishes: a guard one model's constants make redundant may
//! be the one that keeps another model's invariant.
//!
//! Adapted from Josh Vera's `lint_guard.rs` in `joshvera/vrai` (MIT).

use serde_json::{Value, json};
use spock_engine::{Options, Report};
use spock_ir::{BinOp, Expr, ExprKind, Program, Step};
use spock_report::json::Location;

use crate::{
    Searches, answer,
    searches::{ModelKey, model_key},
};

/// A guard of an action: the action, where the guard starts (file, line, column), and whether
/// it is one conjunct of a `require`.
pub(crate) type GuardKey = (String, String, usize, usize, bool);

/// What deleting a guard does to one model's search.
#[derive(Clone)]
pub(crate) enum Effect {
    /// The same answer, states and transitions, with the deleted model's numbers.
    Same(Value),
    /// A different answer, states or transitions.
    Changed,
    /// A search didn't finish within the budget, or the guard isn't in the model.
    Unknown,
}

/// The numbers of a search a deletion is compared on.
#[derive(Clone)]
pub(crate) struct Numbers {
    answer: String,
    distinct: u64,
    generated: u64,
}

impl Numbers {
    fn of(report: &Report) -> Numbers {
        Numbers {
            answer: answer(&report.outcome),
            distinct: report.distinct,
            generated: report.generated,
        }
    }
}

/// One model of the file.
struct Model {
    name: String,
    program: Program,
}

/// The file's models: the linted one first, then the others. A guard one model makes
/// redundant may be load-bearing in another, with other constants, so a deletion is checked
/// in each. Each model's search, and each deletion's, runs once per run of `spock lint`
/// ([`Searches`]), whichever model of the file is linted.
pub(crate) struct Models<'s> {
    spec: String,
    source: String,
    models: Vec<Model>,
    budget: u64,
    searches: &'s Searches,
}

impl<'s> Models<'s> {
    pub(crate) fn of(
        spec: &str,
        source: &str,
        program: &Program,
        budget: u64,
        root: Option<&std::path::Path>,
        searches: &'s Searches,
    ) -> Models<'s> {
        let linted = &program.model.name;
        let mut models = vec![Model { name: linted.clone(), program: program.clone() }];
        let names = spock_syntax::parse(source).map(|f| spock_types::models(&f));
        for name in names.unwrap_or_default().into_iter().filter(|m| m != linted) {
            if let Some(program) = crate::load_sibling(spec, source, &name, root) {
                models.push(Model { name, program });
            }
        }
        Models { spec: spec.to_owned(), source: source.to_owned(), models, budget, searches }
    }

    /// The comparison when deleting the guard at `location` (or its conjunct there when
    /// `part`) from `action` changes nothing in the linted model and in each other model
    /// whose searches finish; `None` when it changes something in any model, or when the
    /// linted model's searches don't finish.
    pub(crate) fn deletable(&self, action: &str, location: &Location, part: bool) -> Option<Value> {
        let budget = self.budget;
        let mut checked = serde_json::Map::new();
        let mut unchecked = Vec::new();
        let guard: GuardKey =
            (action.to_owned(), location.file.clone(), location.line, location.column, part);
        for (i, model) in self.models.iter().enumerate() {
            let key: ModelKey = model_key(&self.spec, &self.source, &model.name, budget);
            let effect = self.searches.effects.get_or((key.clone(), guard.clone()), || {
                model.effect(action, location, part, budget, || {
                    self.searches
                        .baselines
                        .get_or(key, || Numbers::of(&search(&model.program, budget)))
                })
            });
            match effect {
                Effect::Same(numbers) => {
                    checked.insert(model.name.clone(), numbers);
                }
                Effect::Changed => return None,
                Effect::Unknown if i == 0 => return None,
                Effect::Unknown => unchecked.push(model.name.clone()),
            }
        }
        Some(json!({
            "budget": budget,
            "models": checked,
            "unchecked": unchecked,
            "same_answer": true,
            "same_states": true,
            "same_transitions": true,
        }))
    }
}

impl Model {
    /// What deleting the guard does, compared on the model's own search, `before`.
    fn effect(
        &self,
        action: &str,
        location: &Location,
        part: bool,
        budget: u64,
        before: impl FnOnce() -> Numbers,
    ) -> Effect {
        let Some(without) = without_guard(&self.program, action, location, part) else {
            return Effect::Unknown;
        };
        let before = before();
        if before.distinct >= budget {
            return Effect::Unknown;
        }
        let after = Numbers::of(&search(&without, budget));
        if after.distinct >= budget {
            return Effect::Unknown;
        }
        if before.answer == after.answer
            && before.distinct == after.distinct
            && before.generated == after.generated
        {
            Effect::Same(json!({
                "answer": after.answer,
                "distinct": after.distinct,
                "generated": after.generated,
            }))
        } else {
            Effect::Changed
        }
    }
}

fn search(program: &Program, budget: u64) -> Report {
    let options = Options { max_distinct: Some(budget), ..Options::exact() };
    spock_check::check(program, &options, None).report
}

/// `program` with the require of `action` that starts at `location`, or its conjunct there
/// when `part`, made `true`.
fn without_guard(
    program: &Program,
    action: &str,
    location: &Location,
    part: bool,
) -> Option<Program> {
    let place = (location.line, location.column);
    let index = program.files.iter().position(|f| f == &location.file)? as u32;
    let text = std::fs::read_to_string(&location.file).ok()?;
    let starts_here =
        |e: &Expr| e.span.file == index && spock_syntax::line_col(&text, e.span.lo) == place;
    let mut out = program.clone();
    let a = out.actions.iter_mut().find(|a| a.name == action)?;
    delete(&mut a.body, &starts_here, part).then_some(out)
}

/// Makes the first require condition that `here` picks, or with `part` the first conjunct of
/// one, `true`.
fn delete(step: &mut Step, here: &impl Fn(&Expr) -> bool, part: bool) -> bool {
    match step {
        Step::If { cond, then, otherwise } => {
            let found = if part {
                conjunct(cond, here)
            } else if here(cond) {
                cond.kind = ExprKind::Bool(true);
                true
            } else {
                false
            };
            found || delete(then, here, part) || delete(otherwise, here, part)
        }
        Step::Let { then, .. } | Step::OneOf { then, .. } | Step::Bind { then, .. } => {
            delete(then, here, part)
        }
        Step::Any(steps) => steps.iter_mut().any(|s| delete(s, here, part)),
        Step::Match { arms, .. } => arms.iter_mut().any(|(_, s)| delete(s, here, part)),
        Step::Yield(_) | Step::Stop | Step::Random { .. } => false,
    }
}

/// Makes the conjunct of `e` that `here` picks, one that isn't itself a conjunction, `true`.
fn conjunct(e: &mut Expr, here: &impl Fn(&Expr) -> bool) -> bool {
    if let ExprKind::Binary(BinOp::And, a, b) = &mut e.kind {
        return conjunct(a, here) || conjunct(b, here);
    }
    if here(e) {
        e.kind = ExprKind::Bool(true);
        return true;
    }
    false
}
