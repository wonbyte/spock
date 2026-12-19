# RFD0027 - Unreachable by design

- Feature Name: `unreachable-directive`
- Status: Implemented
- Start Date: 2026-12-18

## Summary

A line comment `// spock: unreachable -- <reason>` claims that the arm of a decision, or the
action, it sits on is never taken. `spock lint` checks the claim instead of trusting it: when
the model's search never takes the arm or the action, its `dead-arm` or `dead-action` finding
goes quiet; when a reachable state takes it, lint reports an `unreachable-taken` error and
exits 1. A `// spock:` comment that marks nothing, or names a directive spock doesn't know, is
a warning. The language, its parser, its formatter and its editors don't change.

## Motivation

`spock lint` reports `dead-arm` for an arm no reachable state takes, and `dead-action` for an
action no reachable state enables. Most are bugs in the model, which is why they are warnings.
Some are not: the model is faithful to code that keeps a defensive arm for a case the design
rules out. A `match self.rec { Some(r) => .., None => .. }` in a helper every caller reaches
holding a record; the `else` of a refusal the protocol never sends; a `require let` whose
pattern every state that gets there matches. The code keeps the arm, so the model keeps it,
and the warning stays.

A project that runs `spock lint` today answers each such warning with a comment ("every
caller holds a record, so `spock lint` reports the `None` arm as never taken"). One user's
specs carry fourteen of them. The comment documents the claim, but nothing checks it: when a
change to the model makes the arm reachable, the warning silently disappears along with the
evidence that the claim was ever made, and the comment stays, now false. And the warnings
that are expected drown the ones that are new.

What the author knows is a claim, and a claim the model checker can test: the arm is
unreachable. Lint already computes the answer, so it should check the claim, not just
suppress the warning.

## Guide-level explanation

Put the comment where the arm or the action starts:

```spock
fn set_phase(self, p: Phase) -> State {
    match self.rec {
        Some(r) => Self { ..self, rec: Some(Rec { ..r, phase: p }) },
        // spock: unreachable -- every caller holds a record
        None => self,
    }
}

action approve(self) -> State {
    require self.outcome == Pending;
    // spock: unreachable -- only stage makes the outcome Pending, and it sets `staged`
    require let Some((required, _)) = self.staged;
    if required == self.base_ver {
        ..
    } else {
        // spock: unreachable -- a stale base is refused before approval
        self
    }
}

// spock: unreachable -- only the bug models take it
action give_up(self, i: Ix) -> State { .. }
```

Then `spock lint`:

- reports no `dead-arm` for the `None` arm, the refusal of the `require let` or the `else`
  arm, and no `dead-action` for `give_up`, as long as the search of each model never takes
  them;
- reports `unreachable-taken`, an error, at the comment, for a model whose search takes one
  of them, and exits 1;
- reports `directive-unattached` for a `// spock: unreachable` that marks nothing,
  `directive-ambiguous` for one whose place names two targets, and `directive-unknown` for
  `// spock: <anything else>` (a reason without `--` among them), all warnings.

## Reference-level explanation

### The comment

A directive is a line comment whose text, after `//` and spaces, starts with `spock:`. The
word after it is the directive; `unreachable` is the only one. Anything after `--` is the
reason, for the reader. A `//` inside a string literal starts no comment.

### What it marks

A directive marks one target, given by where it sits:

| Where | Marks |
|---|---|
| In the run of comment lines directly above a `match` arm (the arm's pattern starts its line) | that arm |
| In the run of comment lines directly above an `action` | the action |
| In the run of comment lines directly above a `require let`, or at the end of its line | the arm that refuses the step |
| After the `{` of an `if`'s block, an `else` block or a `match` arm's block: on the `{` line, or in the run of comment lines right after it | that arm |

A blank line ends a run. On a line with several places (blocks' `{`, a `require let`'s value),
a comment marks the nearest before it. A comment whose place names two targets, the lines
right after an arm block's `{` that are also directly above a `require let`, marks neither
and is a `directive-ambiguous` warning. To mark the arm, leave a blank line between the
comment and the `require let`; to mark the refusal, put the comment at the end of the
`require let`'s line. Both survive `spock fmt`, which moves a comment after a `{` to the
next line (where, but for that case, it marks the same arm) and drops a blank line right
after a `{`. An `else if`'s arm is the inner `if`; mark the inner `if`'s arms.

A `//` inside a string, a character literal (`'"'`) or a `/* */` comment starts no
directive; `/// spock:` is read as `// spock:`, since spock has no doc comments.

The engine lowers a `match` with a guard (`P if g => ..`) into other decisions, so its arms
aren't the source's: a directive on one is a `directive-unchecked` warning. Move the guard
into the arm's body (`P => if g { .. } else { .. }`) to mark it.

Arms are matched to the engine's (`spock_engine::check_arms`) by the decision's span (an
`if`'s condition, a `match`'s scrutinee, a `require let`'s value) and the arm's index;
actions by the line their item starts on.

### What lint does

For each model lint searches (not those with an `expect`, nor unbounded ones, which lint
checks statically only):

- An arm or action a directive marks, which the search took (even a search the budget
  stopped: one witness refutes the claim), is an `unreachable-taken` error.
- An arm or action a directive marks, which the search didn't take, gets no `dead-arm` or
  `dead-action`.
- A directive the search can't check is a `directive-unchecked` warning: one on an arm of a
  decision no action of the model evaluates (in `init`, an invariant or a property, a `fn`
  no action calls), one on an action `next` doesn't take (`init`, `next` itself, an unused
  action), and one on an action of a model whose coverage search gave no answer (it found a
  violation first). Lint never reports a claim it didn't check as one that holds.

A model with an `expect` is a model of a bug, so a directive's claim isn't checked in it: the
arm a bug model takes is often exactly the one the fixed design rules out. Such a model still
counts, as today, for the configuration note on a dead arm or action another model takes.

`spock lint` exits 1 when any finding is an error, after any failed model's 150. Severity
`error` is new in the JSON report's `severity`; no field changes, so `version` stays 1. The
language server shows lint's static findings, the directive warnings that need no search
among them (`directive-unattached`, `directive-ambiguous`, `directive-unknown`, and
`directive-unchecked` on a guarded `match`'s arm).

## Drawbacks

- A comment with meaning is easy to miss in review, and a typo'd one would mean nothing; the
  `directive-unknown`, `directive-unattached` and `directive-ambiguous` warnings make the
  second visible.
- A claim is checked only in the models lint searches. `spock lint --model a` doesn't see that
  model `b` takes the arm; linting the file does.
- Each model's report is whole on its own, so a misplaced directive is reported once per
  model of the file (and per spec that imports its file).

## Rationale and alternatives

- **A keyword or an attribute** (`#[unreachable]`, an `unreachable` arm body): spock has no
  attributes, and a keyword changes the lexer, the parser, the formatter, the Tree-sitter
  grammar and the language server for a fact only lint uses. A comment changes none of them,
  and a file with directives stays valid for older versions of spock.
- **A list in lint's options or `spock.toml`** (`allow dead-arm at file:line`): the claim
  belongs next to the arm, where a reader of the code sees it and an edit moves it with the
  arm; a line number goes stale on the next edit.
- **Suppress, don't check** (like `#[allow]`): a claim that silently stops being true is
  what the comments already are. Checking it costs nothing, since lint computes reachability
  anyway, and Rust's `#[expect]` shows the value of a suppression that fails when unneeded.

## Prior art

Rust's `#[expect(lint)]` (a suppression that warns when the lint doesn't fire), and its
`unreachable!()`; TLA+'s `ASSUME` and coverage reports in TLC; inline suppressions with a
reason, like ESLint's `// eslint-disable-next-line rule -- reason`.
