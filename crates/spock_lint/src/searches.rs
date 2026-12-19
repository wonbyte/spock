//! The searches one `spock lint` run would otherwise repeat.
//!
//! Linting a model searches the file's other models too: for the arms and the actions they
//! take (`dead-arm`, `dead-action`), and, for each guard that looks redundant, with and without
//! the guard (`redundant-guard`). A run lints every model of the file, so without a memo a
//! file of M models searches each of them up to M times over, with the same program and the
//! same budget, for the same answer.
//!
//! [`Searches`] keeps each answer for the rest of the run. A run shares one across its
//! [`crate::lint`] calls, through [`crate::LintOptions::searches`]. An answer is keyed by the
//! spec's path and a hash of its text, so an edited spec is searched afresh; but an imported
//! file's edits aren't seen, so a long-lived caller (an editor, an MCP server) makes a new one
//! per request.

use std::{
    collections::{HashMap, HashSet},
    hash::Hash,
    sync::{Arc, Mutex},
};

/// A model of a file, searched within a budget: `(spec, hash of its text, model, budget)`.
pub(crate) type ModelKey = (String, u64, String, u64);

/// The key of model `model` of `spec`, whose text is `source`, searched within `budget`.
pub(crate) fn model_key(spec: &str, source: &str, model: &str, budget: u64) -> ModelKey {
    use std::hash::{Hash as _, Hasher as _};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    source.hash(&mut hasher);
    (spec.to_owned(), hasher.finish(), model.to_owned(), budget)
}

/// What one run of `spock lint` found so far. Cheap to share: clone the [`Arc`] that holds it.
#[derive(Default)]
pub struct Searches {
    /// The arms each model takes (`None`: it didn't load).
    pub(crate) arms: Memo<ModelKey, Option<Arc<HashSet<crate::arms::Key>>>>,
    /// The actions each model takes, when its search gave coverage.
    pub(crate) actions: Memo<ModelKey, Option<Arc<HashSet<crate::ActionKey>>>>,
    /// Each model's own search, as a deleted guard is compared to it.
    pub(crate) baselines: Memo<ModelKey, crate::guard::Numbers>,
    /// What deleting a guard (`action`, `file`, `line`, `column`, `part`) does to a model.
    pub(crate) effects: Memo<(ModelKey, crate::guard::GuardKey), crate::guard::Effect>,
}

impl std::fmt::Debug for Searches {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Searches")
            .field("arms", &self.arms.len())
            .field("actions", &self.actions.len())
            .field("baselines", &self.baselines.len())
            .field("effects", &self.effects.len())
            .finish()
    }
}

/// Answers by key, each computed once.
pub(crate) struct Memo<K, V> {
    answers: Mutex<HashMap<K, V>>,
    /// How many searches ran: one per key, but for two callers racing on a new key.
    runs: std::sync::atomic::AtomicUsize,
}

impl<K, V> Default for Memo<K, V> {
    fn default() -> Self {
        Memo { answers: Mutex::new(HashMap::new()), runs: Default::default() }
    }
}

impl<K: Eq + Hash, V: Clone> Memo<K, V> {
    /// The answer for `key`, computing it with `search` the first time. The search runs
    /// without the lock held, so a slow one blocks no other key.
    pub(crate) fn get_or(&self, key: K, search: impl FnOnce() -> V) -> V {
        if let Some(found) = self.lock().get(&key) {
            return found.clone();
        }
        self.runs.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let answer = search();
        self.lock().entry(key).or_insert(answer).clone()
    }

    fn len(&self) -> usize {
        self.lock().len()
    }

    /// How many searches this memo ran.
    #[cfg(test)]
    pub(crate) fn runs(&self) -> usize {
        self.runs.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<K, V>> {
        // A search that panicked leaves no half-written answer: every insert is whole.
        self.answers.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file of two models whose lint searches each other: model `off` has dead arms that
    /// model `on` takes, so `off`'s lint searches `on`, and `on`'s searches `off`.
    const TWO_MODELS: &str = "\
const ON: Bool;

struct State {
    x: 0..=2,
}

impl State {
    action init() -> State {
        State { x: 0 }
    }

    action step(self) -> State {
        require self.x < 2;
        if ON { State { x: self.x + 1 } } else { State { x: 2 } }
    }

    action done(self) -> State {
        require self.x == 2;
        self
    }

    action next(self) -> State {
        any { self.step(), self.done() }
    }
}

model on {
    init = State::init;
    next = State::next;
    const ON = true;
}

model off {
    init = State::init;
    next = State::next;
    const ON = false;
}
";

    #[test]
    fn a_run_searches_each_sibling_once_whichever_model_it_lints() {
        let spec = "dead_arm.spock";
        let searches = Arc::new(Searches::default());
        let lint = |model: &str| {
            let program = spock_types::load(spec, TWO_MODELS, Some(model)).expect("it loads");
            let options = crate::LintOptions {
                max_distinct: 10_000,
                searches: searches.clone(),
                ..Default::default()
            };
            crate::lint(spec, TWO_MODELS, &program, &options)
        };
        let first = (lint("on"), lint("off"));
        // Each model's lint searched the other once, for its arms and its actions.
        let runs = |s: &Searches| (s.arms.runs(), s.actions.runs());
        let after_one_pass = runs(&searches);
        assert!(after_one_pass.0 <= 2 && after_one_pass.1 <= 2, "{after_one_pass:?}");
        assert!(after_one_pass.0 + after_one_pass.1 > 0, "the fixture needs sibling searches");
        // Linting both again searches nothing new, and finds the same.
        let again = (lint("on"), lint("off"));
        assert_eq!(runs(&searches), after_one_pass);
        assert_eq!(crate::to_json(&first.0), crate::to_json(&again.0));
        assert_eq!(crate::to_json(&first.1), crate::to_json(&again.1));
        // An edit to the spec's text is searched afresh, not answered from the memo.
        let edited = format!("{TWO_MODELS}\n// an edit\n");
        let program = spock_types::load(spec, &edited, Some("off")).expect("it loads");
        let options = crate::LintOptions {
            max_distinct: 10_000,
            searches: searches.clone(),
            ..Default::default()
        };
        crate::lint(spec, &edited, &program, &options);
        assert!(runs(&searches).0 > after_one_pass.0, "{:?}", runs(&searches));
    }

    #[test]
    fn a_memo_searches_each_key_once() {
        let memo: Memo<u32, u32> = Memo::default();
        let mut runs = 0;
        assert_eq!(
            memo.get_or(1, || {
                runs += 1;
                10
            }),
            10
        );
        assert_eq!(
            memo.get_or(1, || {
                runs += 1;
                11
            }),
            10
        );
        assert_eq!(
            memo.get_or(2, || {
                runs += 1;
                20
            }),
            20
        );
        assert_eq!(runs, 2);
        assert_eq!(memo.len(), 2);
    }
}
