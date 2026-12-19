//! `spock lint`: findings with a fix, a way to verify it, and measured reductions.
//!
//! Adapted from Josh Vera's `tests/lint.rs` in `joshvera/vrai` (MIT).

use std::process::Command;

use serde_json::{Value, json};

fn lint(args: &[&str]) -> (i32, Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_spock"))
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .args(["lint", "--json"])
        .args(args)
        .output()
        .expect("spock runs");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let report = serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("{e}: {stdout}"));
    (output.status.code().unwrap_or(-1), report)
}

#[test]
fn an_undeclared_symmetry_is_suggested_and_measured() {
    let (code, report) =
        lint(&["specs/two_phase.spock", "--model", "three_rms", "--measure", "100000"]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(report["version"], 1);
    let lints = report["lints"].as_array().unwrap();
    assert_eq!(lints.len(), 1, "{report}");
    let l = &lints[0];
    assert_eq!(l["code"], "symmetry-undeclared");
    assert_eq!(l["class"], "exact");
    assert!(l["fix"].as_str().unwrap().contains("symmetry = [RM];"), "{l}");
    let m = &l["measured"];
    assert_eq!(m["complete"], true, "{m}");
    assert_eq!(m["same_answer"], true, "{m}");
    let (without, with) = (m["without"]["distinct"].as_u64(), m["with"]["distinct"].as_u64());
    assert!(with.unwrap() < without.unwrap(), "{m}");
}

#[test]
fn a_choose_that_may_break_the_symmetry_is_a_soundness_warning() {
    let (code, report) = lint(&[
        "crates/spock/tests/fixtures/symmetry_choose.spock",
        "--model",
        "sym",
        "--no-search",
    ]);
    assert_eq!(code, 0, "{report}");
    let lints = report["lints"].as_array().unwrap();
    assert_eq!(lints.len(), 1, "{report}");
    let l = &lints[0];
    assert_eq!(l["code"], "symmetry-choose");
    assert_eq!(l["class"], "soundness");
    assert_eq!(l["location"]["line"], 22);
    assert!(l["verify"].as_str().unwrap().starts_with("model plain checks"), "{l}");
}

#[test]
fn a_type_a_choose_may_break_isnt_suggested() {
    let (_, report) = lint(&[
        "crates/spock/tests/fixtures/symmetry_choose.spock",
        "--model",
        "plain",
        "--no-search",
    ]);
    assert_eq!(report["lints"], serde_json::json!([]), "{report}");
}

#[test]
fn a_dead_action_is_found_and_a_domain_guard_isnt_redundant() {
    let (code, report) = lint(&["crates/spock/tests/fixtures/lint_dead.spock"]);
    assert_eq!(code, 0, "{report}");
    let lints = report["lints"].as_array().unwrap();
    let codes: Vec<&str> = lints.iter().filter_map(|l| l["code"].as_str()).collect();
    // `never` is never enabled; `m in self.sent` never refuses, since `next` draws `m` from
    // `sent`, but it is `recv`'s contract for a driver's input, so it isn't reported.
    assert_eq!(codes, ["dead-action"], "{report}");
    assert!(lints[0]["message"].as_str().unwrap().starts_with("State::never is never taken"));
    assert_eq!(lints[0]["location"]["line"], 13);
}

#[test]
fn a_guard_another_implies_is_redundant() {
    let (_, report) = lint(&["specs/token_ring.spock", "--model", "six", "--no-search"]);
    assert!(
        report["lints"].as_array().unwrap().iter().all(|l| l["code"] != "redundant-guard"),
        "--no-search skips the coverage search: {report}"
    );
    let (_, report) = lint(&["specs/token_ring.spock", "--model", "six"]);
    let guard = report["lints"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["code"] == "redundant-guard")
        .unwrap_or_else(|| panic!("{report}"));
    assert!(guard["message"].as_str().unwrap().starts_with("`i != 0` never alone refuses"));
    // Deleting it was checked to change nothing.
    let m = &guard["measured"];
    assert_eq!(m["models"]["six"]["answer"], "ok", "{m}");
    assert!(m["models"]["six"]["distinct"].as_u64().unwrap() > 0, "{m}");
    assert_eq!(m["unchecked"], json!([]), "{m}");
}

#[test]
fn a_guard_another_model_needs_isnt_redundant() {
    // `self.n < 3` never alone refuses `inc` in `small`, whose `MAX` stops it first, but
    // `big` needs it for `low`; each model's other require changes its own states.
    for model in ["small", "big"] {
        let (_, report) =
            lint(&["crates/spock/tests/fixtures/lint_models.spock", "--model", model]);
        let codes: Vec<&str> =
            report["lints"].as_array().unwrap().iter().filter_map(|l| l["code"].as_str()).collect();
        assert!(!codes.contains(&"redundant-guard"), "{model}: {report}");
    }
}

#[test]
fn a_guard_that_filters_an_any_choice_isnt_redundant() {
    // Its unique-cause goal is unreachable, as some choice always passes it, but deleting
    // it adds steps, as Paxos's value rule in `accept` would.
    let (code, report) = lint(&["crates/spock/tests/fixtures/lint_choice.spock"]);
    assert_eq!(code, 0, "{report}");
    let codes: Vec<&str> =
        report["lints"].as_array().unwrap().iter().filter_map(|l| l["code"].as_str()).collect();
    assert!(!codes.contains(&"redundant-guard"), "{report}");
}

#[test]
fn a_search_the_budget_stops_reports_no_dead_action() {
    let (_, report) = lint(&["crates/spock/tests/fixtures/lint_dead.spock", "--max-distinct", "2"]);
    let codes: Vec<&str> =
        report["lints"].as_array().unwrap().iter().filter_map(|l| l["code"].as_str()).collect();
    assert_eq!(codes, ["coverage-incomplete"], "{report}");
}

#[test]
fn a_measure_the_budget_stops_compares_at_equal_depth() {
    let (_, report) =
        lint(&["specs/two_phase.spock", "--model", "three_rms", "--measure", "200", "--no-search"]);
    let m = &report["lints"][0]["measured"];
    assert_eq!(m["complete"], false, "{m}");
    assert!(m.get("factor").is_none(), "no whole-search factor from stopped runs: {m}");
    let d = &m["at_depth"];
    assert!(d["depth"].as_u64().unwrap() >= 1, "{m}");
    assert!(d["with"].as_u64().unwrap() <= d["without"].as_u64().unwrap(), "{m}");
}

#[test]
fn an_arm_no_model_takes_is_a_spec_bug_and_one_another_model_takes_is_configuration() {
    let spec = "crates/spock/tests/fixtures/dead_arm.spock";
    let arms = |model: &str| {
        let (code, report) = lint(&[spec, "--model", model]);
        assert_eq!(code, 0, "{report}");
        let mut got: Vec<(u64, String, String)> = report["lints"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|l| l["code"] == "dead-arm")
            .map(|l| {
                let line = l["location"]["line"].as_u64().unwrap();
                (line, l["severity"].as_str().unwrap().into(), l["class"].as_str().unwrap().into())
            })
            .collect();
        got.sort();
        got
    };
    let note = |line: u64| (line, "note".to_string(), "configuration".to_string());
    let bug = (21, "warning".to_string(), "spec-bug".to_string());
    // `ON` and `self.x == 1`: model `on` takes their `then` arms. `self.x > 5`: no model does.
    assert_eq!(arms("off"), [note(18), note(19), bug.clone()]);
    // `ON`'s `else` arm: model `off` takes it.
    assert_eq!(arms("on"), [note(18), bug]);
}

#[test]
fn an_unreachable_comment_is_checked_not_trusted() {
    let (code, report) = lint(&["crates/spock/tests/fixtures/lint_unreachable.spock"]);
    // The false claim is an error, and an error fails the lint.
    assert_eq!(code, 1, "{report}");
    let mut got: Vec<(String, String, u64)> = report["lints"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| {
            let line = l["location"]["line"].as_u64().unwrap();
            (l["code"].as_str().unwrap().into(), l["severity"].as_str().unwrap().into(), line)
        })
        .collect();
    got.sort();
    let find = |code: &str, severity: &str, line: u64| (code.into(), severity.into(), line);
    // The claims on `rec`'s `None` arm, `set`'s `then` arm and `reset` hold: no `dead-arm`
    // and no `dead-action` for them. The comment that could mark the `else` arm or the
    // `require let` below it marks neither, so the refusal's `dead-arm` stays.
    assert_eq!(
        got,
        [
            find("dead-arm", "warning", 51),
            find("directive-ambiguous", "warning", 50),
            find("directive-unattached", "warning", 57),
            find("directive-unknown", "warning", 43),
            find("directive-unknown", "warning", 44),
            find("unreachable-taken", "error", 47),
        ],
        "{report}"
    );
}

/// Every report of one `spock lint --json` run, one per model, and its exit code.
fn lint_reports(args: &[&str]) -> (i32, Vec<Value>) {
    let output = Command::new(env!("CARGO_BIN_EXE_spock"))
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .args(["lint", "--json"])
        .args(args)
        .output()
        .expect("spock runs");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let reports = stdout.lines().map(|l| serde_json::from_str(l).expect("a JSON report")).collect();
    (output.status.code().unwrap_or(-1), reports)
}

/// The `unreachable-taken` and `directive-*` findings of `report`, as (code, line), sorted.
fn claims(report: &Value) -> Vec<(String, u64)> {
    let mut got: Vec<(String, u64)> = report["lints"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|l| {
            let code = l["code"].as_str().unwrap();
            code == "unreachable-taken" || code.starts_with("directive-")
        })
        .map(|l| (l["code"].as_str().unwrap().into(), l["location"]["line"].as_u64().unwrap()))
        .collect();
    got.sort();
    got
}

const CHECKED: &str = "crates/spock/tests/fixtures/lint_unreachable_checked.spock";

#[test]
fn a_claim_no_search_checks_is_said_to_be_unchecked() {
    // `init` (19), a decision only the invariant evaluates (26) and a guarded `match`'s arm
    // (36) are checked by no search: each is a warning, never a claim that holds. `up` (42)
    // is taken in both models; the `then` arm of `if WIDE` (46) only in `wide`.
    let (code, reports) = lint_reports(&[CHECKED]);
    assert_eq!(code, 1);
    let find = |code: &str, line: u64| (code.to_string(), line);
    let unchecked = [
        find("directive-unchecked", 19),
        find("directive-unchecked", 26),
        find("directive-unchecked", 36),
    ];
    let by_model = |model: &str| {
        let report = reports.iter().find(|r| r["model"] == model).expect("the model's report");
        claims(report)
    };
    let mut narrow = unchecked.to_vec();
    narrow.push(find("unreachable-taken", 42));
    narrow.sort();
    assert_eq!(by_model("narrow"), narrow);
    let mut wide = unchecked.to_vec();
    wide.extend([find("unreachable-taken", 42), find("unreachable-taken", 46)]);
    wide.sort();
    assert_eq!(by_model("wide"), wide);
}

#[test]
fn a_search_the_budget_stops_still_refutes_a_claim() {
    // One witness is enough: the action `up` is taken before the search stops.
    let (code, report) = lint(&[CHECKED, "--model", "narrow", "--max-distinct", "1"]);
    assert_eq!(code, 1, "{report}");
    let codes: Vec<&str> =
        report["lints"].as_array().unwrap().iter().map(|l| l["code"].as_str().unwrap()).collect();
    assert!(codes.contains(&"coverage-incomplete"), "{report}");
    assert!(claims(&report).contains(&("unreachable-taken".to_string(), 42)), "{report}");
}

#[test]
fn a_model_that_fails_to_load_outranks_a_refuted_claim() {
    let (code, reports) =
        lint_reports(&["crates/spock/tests/fixtures/lint_unreachable_failed.spock"]);
    // `refuted`'s error alone would exit 1; `broken` doesn't load, and 150 wins.
    assert_eq!(code, 150);
    let refuted = reports.iter().find(|r| r["model"] == "refuted").expect("refuted's report");
    assert_eq!(claims(refuted), [("unreachable-taken".to_string(), 16)]);
}

#[test]
fn a_symmetry_over_one_atom_is_inert() {
    let (code, report) = lint(&[
        "crates/spock/tests/fixtures/symmetry_inert.spock",
        "--model",
        "sym",
        "--no-search",
    ]);
    assert_eq!(code, 0, "{report}");
    let lints = report["lints"].as_array().unwrap();
    assert_eq!(lints.len(), 1, "{report}");
    let l = &lints[0];
    assert_eq!(l["code"], "symmetry-inert");
    assert_eq!(l["class"], "simplify");
    assert!(l["message"].as_str().unwrap().contains("names W, which has 1 atom"), "{l}");
    assert_eq!(l["fix"], "declare `symmetry = [P];` in sym");
}

#[test]
fn lint_discovers_all_models_across_files_and_default_spec_dir() {
    let dir = tempfile::tempdir().unwrap();
    let spec_dir = dir.path().join("spec");
    std::fs::create_dir_all(&spec_dir).unwrap();
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    std::fs::copy(
        manifest.join("tests/fixtures/lint_models.spock"),
        spec_dir.join("lint_models.spock"),
    )
    .unwrap();
    std::fs::copy(
        manifest.join("tests/fixtures/symmetry_inert.spock"),
        spec_dir.join("symmetry_inert.spock"),
    )
    .unwrap();

    // Bare `spock lint --json` in a project discovers ./spec and lints every model as JSON lines.
    let out = Command::new(env!("CARGO_BIN_EXE_spock"))
        .current_dir(dir.path())
        .args(["lint", "--json"])
        .output()
        .expect("run spock lint");
    assert!(
        out.status.success(),
        "bare spock lint failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let reports: Vec<Value> = stdout
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("bad json line {e}: {l}")))
        .collect();
    let models: Vec<&str> = reports.iter().filter_map(|r| r["model"].as_str()).collect();
    assert_eq!(
        models,
        vec!["small", "big", "sym"],
        "expected all 3 models in discovery order: {models:?}"
    );

    // `--filter` narrows to matching FILE MODEL entries.
    let filtered = Command::new(env!("CARGO_BIN_EXE_spock"))
        .current_dir(dir.path())
        .args(["lint", "--filter", "symmetry_inert", "--json"])
        .output()
        .expect("run spock lint --filter");
    assert!(filtered.status.success());
    let single: Value = serde_json::from_slice(&filtered.stdout).expect("single filtered JSON");
    assert_eq!(single["model"], "sym");
    assert!(single["lints"].as_array().unwrap().iter().any(|l| l["code"] == "symmetry-inert"));
}
