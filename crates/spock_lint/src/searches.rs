//! The searches one `spock lint` run would otherwise repeat.
//!
//! Linting a model searches the file's other models too: for the arms and the actions they
//! take (`dead-arm`, `dead-action`), and, for each guard that looks redundant, with and without
//! the guard (`redundant-guard`). A run lints every model of the file, so without a memo a
//! file of M models searches each of them up to M times over, with the same program and the
//! same budget, for the same answer.
//!
//! [`Searches`] keeps each answer for the rest of the run. A run shares one across its
//! [`crate::lint`] calls, through [`crate::LintOptions::searches`]; the files mustn't change
//! meanwhile, so a long-lived caller (an editor, an MCP server) makes a new one per request.

use std::{
    collections::{HashMap, HashSet},
    hash::Hash,
    sync::{Arc, Mutex},
};

/// A model of a file, searched within a budget: `(spec, model, budget)`.
pub(crate) type ModelKey = (String, String, u64);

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
}

impl<K, V> Default for Memo<K, V> {
    fn default() -> Self {
        Memo { answers: Mutex::new(HashMap::new()) }
    }
}

impl<K: Eq + Hash, V: Clone> Memo<K, V> {
    /// The answer for `key`, computing it with `search` the first time. The search runs
    /// without the lock held, so a slow one blocks no other key.
    pub(crate) fn get_or(&self, key: K, search: impl FnOnce() -> V) -> V {
        if let Some(found) = self.lock().get(&key) {
            return found.clone();
        }
        let answer = search();
        self.lock().entry(key).or_insert(answer).clone()
    }

    fn len(&self) -> usize {
        self.lock().len()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<K, V>> {
        // A search that panicked leaves no half-written answer: every insert is whole.
        self.answers.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
