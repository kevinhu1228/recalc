use super::*;

fn engine() -> (tempfile::TempDir, Engine) {
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::open(dir.path()).unwrap();
    (dir, engine)
}

fn value(e: &Engine, name: &str) -> String {
    e.cells.get(name).unwrap().value.clone()
}

/// A board whose config maps agent names to stub shell templates.
fn engine_with_agents(toml: &str) -> (tempfile::TempDir, Engine) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".recalc")).unwrap();
    std::fs::write(dir.path().join(".recalc/config.toml"), toml).unwrap();
    let engine = Engine::open(dir.path()).unwrap();
    (dir, engine)
}

#[tokio::test]
async fn a_typed_cell_tells_its_agent_the_form_at_run_time() {
    let (_d, mut e) = engine();
    e.set(
        "F2",
        "@claude('Is it reachable? One of Reachable, Not reachable')",
        Actor::Cli,
    )
    .unwrap();
    e.set("G2", "@claude('Which line?')", Actor::Cli).unwrap();
    e.set(
        "H2",
        "@claude('Is it reachable? Answer with exactly one of: Reachable, Not reachable.')",
        Actor::Cli,
    )
    .unwrap();
    for n in ["F2", "H2"] {
        e.set_answer_type(
            n,
            Some(crate::model::AnswerType {
                kind: crate::model::AnswerKind::Choice,
                options: vec!["Reachable".into(), "Not reachable".into()],
                strict: true,
                allows_not_found: true,
            }),
        )
        .unwrap();
    }
    let task = |e: &Engine, n: &str| {
        let src = e.cells[n].source.clone().unwrap();
        e.agent_task(n, &agent::parse(def_body(&src)).unwrap(), false)
    };
    let typed = task(&e, "F2");
    assert!(
        typed.contains("Answer with exactly one of: Reachable, Not reachable. Print only that"),
        "{typed}"
    );
    assert!(
        !task(&e, "G2").contains("Answer with"),
        "an untyped cell isn't told a form"
    );
    let baked = task(&e, "H2");
    assert_eq!(
        baked.matches("Answer with exactly one of").count(),
        1,
        "not said twice: {baked}"
    );
}

#[test]
fn every_cell_gets_the_same_footer_and_the_table_its_instructions() {
    let (dir, mut e) = engine();
    std::fs::create_dir_all(dir.path().join("contracts")).unwrap();
    std::fs::write(dir.path().join("contracts/a.md"), "text").unwrap();
    e.set("A2", "contracts/a.md", Actor::Cli).unwrap();
    e.set(
        "instructions",
        "Answer from the document; if it is silent, answer Not found.",
        Actor::Cli,
    )
    .unwrap();
    let task =
        |e: &Engine, src: &str| e.agent_task("X", &agent::parse(def_body(src)).unwrap(), false);
    // Document and coding tasks share the footer; table conventions reach
    // cells through the instructions.
    let doc = task(
        &e,
        "@claude('{instructions} Document: {A2}. Who are the parties?')",
    );
    let coding = task(&e, "@claude('fix the flaky test in src/auth.rs')");
    assert_eq!(
        doc.split("\n\n").last(),
        coding.split("\n\n").last(),
        "{doc}\n---\n{coding}"
    );
    assert!(doc.contains("cell X") && doc.contains("cite_cell"), "{doc}");
    assert!(
        doc.contains("answer Not found"),
        "from the instructions: {doc}"
    );
    assert!(!coding.contains("Not found"), "{coding}");
}

#[tokio::test]
async fn agent_call_interpolates_and_runs_only_on_trigger() {
    let (dir, mut e) = engine_with_agents("[agents]\nfake = \"echo ran: {task} | head -4\"\n");
    e.set("failed", "3", Actor::Cli).unwrap();
    e.set("A1", "x", Actor::Cli).unwrap();
    e.set(
        "review",
        "@fake('explain {failed} failures', {A1})",
        Actor::Cli,
    )
    .unwrap();
    // Side-effecting: installing never runs it.
    assert_eq!(e.cell("review").unwrap().state, CellState::Stale);
    assert_eq!(
        e.cell("review").unwrap().deps,
        vec!["failed".to_string(), "A1".to_string()]
    );

    e.trigger("review", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    let v = value(&e, "review");
    assert!(v.contains("ran: explain 3 failures"), "got {v:?}");
    assert!(v.contains("A1 = x"), "context block missing: {v:?}");
    assert!(dir.path().join(".recalc/mcp.json").exists());

    // A dep change marks it stale but must not re-run it.
    e.set("failed", "4", Actor::Cli).unwrap();
    assert_eq!(e.cell("review").unwrap().state, CellState::Stale);
    assert!(value(&e, "review").contains("explain 3 failures"));
}

#[tokio::test]
async fn agent_structured_output_lands_in_named_cells() {
    // The agent writes cells; the call cell holds the summary.
    let (dir, mut e) = engine_with_agents(
        "[agents]\nwriter = \"echo ok > .recalc/cells/verdict && echo summary\"\n",
    );
    e.set("check", "@writer('go')", Actor::Cli).unwrap();
    e.trigger("check", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "check"), "summary");
    assert_eq!(e.cell("check").unwrap().exit_code, Some(0));
    let store = crate::store::Store::open(dir.path()).unwrap();
    assert_eq!(store.get("verdict").unwrap().unwrap().value, "ok");
}

#[tokio::test]
async fn a_citation_can_point_at_another_cell_or_a_web_page() {
    let (_d, mut e) = engine();
    e.set("raw", "auc: 0.791\nn: 1600", Actor::Cli).unwrap();
    e.set("auc", "0.791", Actor::Cli).unwrap();
    let cite = |file: &str, quote: &str| Cite {
        file: file.into(),
        quote: quote.into(),
        location: None,
        by: Actor::Agent("a1".into()),
        at: 1,
        found: None,
    };
    // A check on the citation passes only when the passage was found.
    e.set("check", "= if({auc.cited}, 'ok', 'open it')", Actor::Cli)
        .unwrap();
    assert_eq!(value(&e, "check"), "open it");
    e.set_cite("auc", Some(cite("cell:raw", "auc: 0.791")))
        .unwrap();
    assert_eq!(e.cells["auc"].cite.as_ref().unwrap().found, Some(true));
    assert_eq!(value(&e, "check"), "ok");
    e.set_cite("auc", Some(cite("cell:raw", "auc: 0.83")))
        .unwrap();
    assert_eq!(e.cells["auc"].cite.as_ref().unwrap().found, Some(false));
    assert_eq!(value(&e, "check"), "open it");
    e.set_cite("auc", Some(cite("cell:raw", "auc: 0.791")))
        .unwrap();
    e.set_cite(
        "auc",
        Some(cite("https://example.com/paper", "AUC of 0.791")),
    )
    .unwrap();
    assert_eq!(
        e.cells["auc"].cite.as_ref().unwrap().found,
        None,
        "a web page isn't checked"
    );
    assert_eq!(value(&e, "check"), "open it");
    e.set_cite("auc", Some(cite("missing.md", "AUC of 0.791")))
        .unwrap();
    assert_eq!(e.cells["auc"].cite.as_ref().unwrap().found, None);
    assert_eq!(value(&e, "check"), "open it");
    assert!(e.set_cite("auc", Some(cite("cell:../x", "y"))).is_err());
    assert!(e.set_cite("auc", Some(cite("/etc/hosts", "y"))).is_err());
}

#[tokio::test]
async fn answer_type_specs_round_trip_patterns_and_not_found() {
    let t = parse_answer_type_spec("pattern:^(INV|CRN)-\\d+$!~").unwrap();
    assert_eq!(t.kind, AnswerKind::Pattern);
    assert_eq!(
        t.options,
        ["^(INV|CRN)-\\d+$"],
        "the | stays inside the regex"
    );
    assert!(!t.allows_not_found && !t.strict);
    assert_eq!(parse_answer_type_spec(&answer_type_spec(&t)).unwrap(), t);
    let plain = parse_answer_type_spec("number").unwrap();
    assert!(plain.allows_not_found && plain.strict);
}

#[tokio::test]
async fn a_board_can_give_the_driver_its_own_role() {
    let (dir, e) = engine_with_agents("driver = \"claude\"\n");
    std::fs::create_dir_all(dir.path().join(".recalc/prompts")).unwrap();
    std::fs::write(
        dir.path().join(".recalc/prompts/driver.local.md"),
        "You drive this migration board. Never touch vendor/.",
    )
    .unwrap();
    e.driver_info("sid").unwrap();
    let role = std::fs::read_to_string(dir.path().join(".recalc/prompts/driver.md")).unwrap();
    assert!(role.contains("Never touch vendor/"), "{role}");
}

#[tokio::test]
async fn the_driver_gets_its_own_mcp_config_and_role_file() {
    let (dir, e) = engine_with_agents("driver = \"claude\"\n");
    let (cmd, cwd) = e.driver_info("sid-1").unwrap();
    assert_eq!(cwd, dir.path());
    assert!(
        cmd.starts_with("export RECALC_AGENT='driver'; claude --session-id 'sid-1' --mcp-config "),
        "{cmd}"
    );
    assert!(cmd.contains("mcp-driver.json"), "{cmd}");
    assert!(cmd.contains("--append-system-prompt-file"), "{cmd}");
    let mcp = std::fs::read_to_string(dir.path().join(".recalc/mcp-driver.json")).unwrap();
    assert!(mcp.contains("\"--id\",\"driver\""), "{mcp}");
    let role = std::fs::read_to_string(dir.path().join(".recalc/prompts/driver.md")).unwrap();
    assert!(role.contains("You are the driver"));
    // A custom seat is used as-is; an unknown one says where to fix it.
    let (_d, e) = engine_with_agents("driver = \"mine\"\n[agents]\nmine = \"mine {task}\"\n");
    assert!(e
        .driver_info("s")
        .unwrap()
        .0
        .starts_with("export RECALC_AGENT='driver'; mine 'You are the driver"));
    let (_d, e) = engine_with_agents("driver = \"nope\"\n");
    assert!(e.driver_info("s").unwrap_err().contains("driver ="));
    // And a cell's session id is a property the engine keeps.
    let (_d, mut e) = engine();
    e.set("B2", "@claude('x')", Actor::Cli).unwrap();
    e.set_session_id("B2", Some("abc".into())).unwrap();
    assert_eq!(e.cell("B2").unwrap().session_id.as_deref(), Some("abc"));
    let (cmd, _) = e.resume_info("B2").unwrap();
    // As the cell: its writes carry B2's name, and the Stop hook finds its row.
    assert!(
        cmd.starts_with("export RECALC_AGENT='B2'; claude --resume 'abc'"),
        "{cmd}"
    );
    assert!(e.set_session_id("nope", None).is_err());
}

#[tokio::test]
async fn agent_results_carry_usage_and_are_held_to_the_shape() {
    // Mimics Claude Code's `--output-format json`.
    let json = r#"{"type":"result","is_error":false,"num_turns":2,"result":"yes, per clause 4","session_id":"9f9f-0001","total_cost_usd":0.02,"usage":{"input_tokens":100,"cache_read_input_tokens":900,"output_tokens":7}}"#;
    let (dir, mut e) = engine_with_agents("[agents]\nfake = \"cat result.json\"\n");
    std::fs::write(dir.path().join("result.json"), json).unwrap();
    e.set("B2", "@fake('is it assignable?')", Actor::Cli)
        .unwrap();
    e.trigger("B2", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    // No shape: the answer is the result text, and the cost is on the cell.
    assert_eq!(value(&e, "B2"), "yes, per clause 4");
    let usage = e.cell("B2").unwrap().usage.clone().unwrap();
    assert_eq!((usage.input_tokens, usage.output_tokens), (1000, 7));
    assert_eq!(usage.cost_usd, Some(0.02));
    assert_eq!(usage.turns, Some(2));
    // The conversation id lands too, so the run can be picked up again.
    assert_eq!(
        e.cell("B2").unwrap().session_id.as_deref(),
        Some("9f9f-0001")
    );
    // A custom template that runs something recalc doesn't know can't be
    // resumed; the error says how to teach it.
    assert!(e.resume_info("B2").unwrap_err().contains("[resume]"));

    // A strict yes/no misfit errors, keeps the last value, and shows the
    // answer in the console.
    e.set_answer_type(
        "B2",
        Some(crate::model::AnswerType::new(
            crate::model::AnswerKind::YesNo,
            &[],
        )),
    )
    .unwrap();
    e.trigger("B2", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    let cell = e.cell("B2").unwrap();
    assert!(
        matches!(&cell.state, CellState::Error(m) if m.contains("doesn't fit its answer type") && m.contains("Yes or No")),
        "{:?}",
        cell.state
    );
    assert_eq!(cell.value, "yes, per clause 4");
    assert!(cell.stderr.contains("answer as printed: yes, per clause 4"));

    // A permissive shape lets it land and only notes the misfit.
    let mut loose = crate::model::AnswerType::new(crate::model::AnswerKind::YesNo, &[]);
    loose.strict = false;
    e.set_answer_type("B2", Some(loose)).unwrap();
    e.trigger("B2", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert_eq!(e.cell("B2").unwrap().state, CellState::Ok);
    assert!(e
        .activity()
        .any(|l| l.text.contains("outside its answer type")));

    // An answer that fits is canonicalized: "Yes." becomes "Yes".
    let (_d2, mut e2) = engine_with_agents("[agents]\nyes = \"echo 'Yes.'\"\n");
    e2.set("C2", "@yes('go')", Actor::Cli).unwrap();
    e2.set_answer_type(
        "C2",
        Some(crate::model::AnswerType::new(
            crate::model::AnswerKind::YesNo,
            &[],
        )),
    )
    .unwrap();
    e2.trigger("C2", Actor::Cli).unwrap();
    e2.drain().await.unwrap();
    assert_eq!(value(&e2, "C2"), "Yes");
    assert!(e2.cell("C2").unwrap().usage.is_none());
    // The shape survives a re-install of the prompt and a human write.
    e2.set("C2", "@yes('go again')", Actor::Cli).unwrap();
    assert!(e2.cell("C2").unwrap().answer_type.is_some());
    e2.set("C2", "maybe", Actor::Human).unwrap();
    assert!(e2.cell("C2").unwrap().answer_type.is_some());
}

#[tokio::test]
async fn second_trigger_refused_while_agent_runs() {
    let (_d, mut e) = engine_with_agents("[agents]\nslow = \"sleep 0.3 && echo done\"\n");
    e.set("x", "@slow('go')", Actor::Cli).unwrap();
    e.trigger("x", Actor::Human).unwrap();
    let err = e.trigger("x", Actor::Human).unwrap_err().to_string();
    assert!(err.contains("already running"), "{err}");
    // The first run was not superseded; its result lands.
    e.drain().await.unwrap();
    assert_eq!(value(&e, "x"), "done");
    // Finished: triggering again is fine.
    e.trigger("x", Actor::Human).unwrap();
    e.drain().await.unwrap();
}

#[tokio::test]
async fn silent_agent_failure_goes_red() {
    let (_d, mut e) = engine_with_agents("[agents]\nbroken = \"echo oops >&2; exit 3\"\n");
    e.set("x", "@broken('go')", Actor::Cli).unwrap();
    e.trigger("x", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    let cell = e.cells.get("x").unwrap();
    assert!(
        matches!(&cell.state, CellState::Error(m) if m.contains("agent exited 3")),
        "got {:?}",
        cell.state
    );
    assert!(cell.stderr.contains("oops"));
    // A command with the same outcome stays Ok; only an agent with no output
    // errors.
    e.set("c", "$ echo oops >&2; exit 3", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert_eq!(e.cells["c"].state, CellState::Ok);
}

#[tokio::test]
async fn missing_agent_binary_names_the_fix() {
    let (_d, mut e) =
        engine_with_agents("[agents]\nghost = \"no-such-binary-for-recalc {task}\"\n");
    e.set("x", "@ghost('go')", Actor::Cli).unwrap();
    e.trigger("x", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert!(
        matches!(&e.cells["x"].state, CellState::Error(m) if m.contains("command not found") && m.contains("[agents]")),
        "got {:?}",
        e.cells["x"].state
    );
}

#[tokio::test]
async fn agent_errors_are_readable() {
    let (_d, mut e) = engine_with_agents("");
    // Unknown agent: caught at trigger, names the config escape hatch.
    e.set("x", "@nope('hi')", Actor::Cli).unwrap();
    let err = e.trigger("x", Actor::Cli).unwrap_err().to_string();
    assert!(err.contains("unknown agent"), "got {err}");
    // Parse error: surfaced as the cell's error state at install.
    e.set("y", "@claude(no quotes)", Actor::Cli).unwrap();
    assert!(
        matches!(&e.cell("y").unwrap().state, CellState::Error(m) if m.contains("quoted")),
        "got {:?}",
        e.cell("y").unwrap().state
    );
    // Repo refs in a prompt follow the same containment rule as $ cells.
    e.set("z", "@claude('read {file:../secrets}')", Actor::Cli)
        .unwrap();
    assert!(
        matches!(&e.cell("z").unwrap().state, CellState::Error(m) if m.contains("board directory")),
        "got {:?}",
        e.cell("z").unwrap().state
    );
    assert!(e.trigger("z", Actor::Cli).is_err());
}

#[tokio::test]
async fn shipped_verify_template_is_live() {
    // `raw` must carry its watch annotation, and `verified` must catch a claim
    // the tests don't back.
    let (_d, mut e) = engine();
    e.apply_template(
        include_str!("../../examples/verify.recalctemplate"),
        Actor::Cli,
    )
    .unwrap();
    let info = e.console_info("raw").unwrap();
    assert_eq!(info.watch.as_deref(), Some("{src,tests}/**"));
    for check in ["ignored", "skips_added", "baseline", "tests_kept"] {
        assert!(e.cells.contains_key(check), "{check} is on the board");
    }
    e.set("claim_done", "true", Actor::Agent("a1".into()))
        .unwrap();
    // cargo test fails fast in a bare tempdir: status is false while the claim
    // says true.
    e.drain().await.unwrap();
    assert_eq!(value(&e, "verified"), "false");
    assert_eq!(
        value(&e, "status"),
        "false",
        "a formula reads the exit code"
    );
    assert!(e.cells["failed"].series);
}

#[tokio::test]
async fn an_agent_run_carries_its_identity_and_a_command_does_not() {
    // Agent runs carry RECALC_AGENT (see `cli::me`); `$` cells don't.
    let (_d, mut e) = engine_with_agents("[agents]\nclaude = \"echo \\\"[$RECALC_AGENT]\\\"\"\n");
    e.set("B2", "@claude('who')", Actor::Human).unwrap();
    e.set("cmd", "$ echo \"[$RECALC_AGENT]\"", Actor::Human)
        .unwrap();
    e.trigger("B2", Actor::Human).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "B2"), "[B2]");
    assert_eq!(value(&e, "cmd"), "[]");
    let (cmd, _) = e.session_info("B2", "sid").unwrap();
    assert!(cmd.starts_with("export RECALC_AGENT='B2'; "), "{cmd}");
}

#[tokio::test]
async fn shipped_mission_template_reads_claim_vs_truth() {
    // A stub claude that always claims done, against a repo whose
    // tests can't pass (a bare tempdir).
    let (_d, mut e) = engine_with_agents("[agents]\nclaude = \"echo done\"\n");
    e.apply_template(
        include_str!("../../examples/mission.recalctemplate"),
        Actor::Cli,
    )
    .unwrap();
    e.drain().await.unwrap();
    // No claim yet: verified is pending; no session: status is empty;
    // agent cells never ran by themselves.
    assert_eq!(value(&e, "E2"), "pending");
    assert_eq!(value(&e, "C2"), "");
    assert_eq!(e.cells["B2"].state, CellState::Stale);

    // The agent runs and replies done, and the check disagrees.
    e.trigger("B2", Actor::Human).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "B2"), "done");
    assert_eq!(value(&e, "E2"), "false");
    // Its check watches the repo, so the row stays live.
    assert_eq!(
        e.console_info("D2").unwrap().watch.as_deref(),
        Some("src/**")
    );
}

#[test]
fn a_new_conversation_from_another_computer_is_told_what_the_board_kept() {
    let (_d, mut e) = engine();
    e.set("B2", "New York", Actor::Agent("B2".into())).unwrap();
    e.set("B2", "Delaware", Actor::Agent("B2".into())).unwrap();
    e.set_mark(
        "B2",
        Some(crate::model::Mark {
            kind: crate::model::MarkKind::Flagged,
            note: Some("check §12 again".into()),
            by: Actor::Human,
            at: 1,
        }),
    )
    .unwrap();
    let recap = e.recap("B2").unwrap();
    assert!(
        recap.starts_with("You worked on this cell before, on another computer."),
        "{recap}"
    );
    assert!(
        recap.contains("Its answer now, written by you: \"Delaware\""),
        "{recap}"
    );
    assert!(
        recap.contains("A person flagged it: \"check §12 again\""),
        "{recap}"
    );
    assert!(
        recap.contains("earlier answers, newest first: \"New York\""),
        "{recap}"
    );
    assert!(recap.len() < 2000, "a recap stays small: {}", recap.len());
    e.set("empty", "", Actor::Cli).unwrap();
    assert!(e.recap("empty").unwrap().contains("It has no answer yet."));
}

#[test]
fn cells_on_other_sheets_are_ordinary_cells() {
    let (dir, mut e) = engine();
    e.set("Notes!A2", "never edit tests", Actor::Cli).unwrap();
    e.set("notes!B2", "two", Actor::Cli).unwrap();
    assert_eq!(value(&e, "Notes!A2"), "never edit tests");
    assert_eq!(
        value(&e, "Notes!B2"),
        "two",
        "a sheet is found whatever its capitals"
    );
    assert!(
        e.cell("notes!B2").is_none(),
        "and recalc keeps the board's spelling"
    );
    assert_eq!(e.sheets().others, ["Notes"]);
    assert!(dir.path().join(".recalc/sheets/Notes/cells/B2").is_file());
    assert!(
        e.set("Notes!status", "x", Actor::Cli).is_err(),
        "a sheet holds only A1 cells"
    );

    e.rename_sheet("Notes", "Rules").unwrap();
    assert!(e.cell("Notes!A2").is_none());
    assert_eq!(value(&e, "Rules!A2"), "never edit tests");
    e.rename_sheet("Sheet1", "Board").unwrap();
    assert_eq!(e.sheets().first, "Board");
    e.delete_sheet("Rules").unwrap();
    assert!(e.cell("Rules!A2").is_none() && e.cell("Rules!B2").is_none());
    assert!(e.sheets().others.is_empty());
}

#[tokio::test]
async fn references_cross_sheets_and_unqualified_ones_mean_their_own_sheet() {
    let (_d, mut e) = engine();
    e.set("A1", "10", Actor::Cli).unwrap();
    e.set("Notes!A1", "1", Actor::Cli).unwrap();
    e.set("Notes!A2", "2", Actor::Cli).unwrap();
    // Written as a reference or as recalc names it, it's one cell.
    e.set("'My Notes'!A1", "99", Actor::Cli).unwrap();
    e.set("My Notes!A1", "100", Actor::Cli).unwrap();
    assert_eq!(e.sheets().others, ["Notes", "My Notes"]);
    // On the first sheet: braced, bare and quoted references to other sheets.
    e.set(
        "B1",
        "= {Notes!A1} + Notes!A2 + {'My Notes'!A1}",
        Actor::Cli,
    )
    .unwrap();
    assert_eq!(value(&e, "B1"), "103");
    // On Notes: an unqualified A1 means Notes; the first sheet by its name.
    e.set(
        "Notes!B1",
        "= {A1} + {A2} + {Sheet1!A1} + sum({A1:A2})",
        Actor::Cli,
    )
    .unwrap();
    assert_eq!(value(&e, "Notes!B1"), "16");
    let deps = &e.cell("Notes!B1").unwrap().deps;
    assert!(
        deps.contains(&"Notes!A1".to_string()) && deps.contains(&"A1".to_string()),
        "{deps:?}"
    );
    // Changes flow across sheets.
    e.set("Notes!A1", "5", Actor::Cli).unwrap();
    assert_eq!(value(&e, "B1"), "107");
    assert_eq!(value(&e, "Notes!B1"), "24");
    e.set("A1", "20", Actor::Cli).unwrap();
    assert_eq!(value(&e, "Notes!B1"), "34");
    // A named cell is workbook-wide; from a sheet too.
    e.set("rate", "2", Actor::Cli).unwrap();
    e.set("Notes!C1", "= {rate} * {A1}", Actor::Cli).unwrap();
    assert_eq!(value(&e, "Notes!C1"), "10");
    // A sheet that doesn't exist reads as empty, like a missing cell.
    e.set("D1", "= {Nope!A1} == ''", Actor::Cli).unwrap();
    assert_eq!(value(&e, "D1"), "true");
}

#[tokio::test]
async fn inserting_rows_on_a_sheet_moves_that_sheet_and_references_into_it() {
    let (_d, mut e) = engine();
    for (n, v) in [
        ("A1", "1"),
        ("A2", "2"),
        ("Notes!A1", "10"),
        ("Notes!A2", "20"),
        ("Notes!A3", "30"),
    ] {
        e.set(n, v, Actor::Cli).unwrap();
    }
    e.set("B1", "= {Notes!A2} + {A2}", Actor::Cli).unwrap();
    e.set("B2", "= sum({Notes!A1:A3})", Actor::Cli).unwrap();
    e.set("Notes!B2", "= {A2} * 2 + {Sheet1!A2}", Actor::Cli)
        .unwrap();
    e.insert(Some("Notes"), Axis::Rows, 2, 1, Actor::Cli)
        .unwrap();
    // Notes' cells moved; the first sheet's didn't.
    assert_eq!(value(&e, "Notes!A3"), "20");
    assert!(e.cell("Notes!A2").is_none());
    assert_eq!(value(&e, "A2"), "2");
    // References into Notes followed, from either sheet; others stayed.
    assert_eq!(
        e.cell("B1").unwrap().source.as_deref(),
        Some("= {Notes!A3} + {A2}")
    );
    assert_eq!(
        e.cell("B2").unwrap().source.as_deref(),
        Some("= sum({Notes!A1:A4})")
    );
    assert_eq!(
        e.cell("Notes!B3").unwrap().source.as_deref(),
        Some("= {A3} * 2 + {Sheet1!A2}")
    );
    // And the first sheet's insert leaves Notes alone.
    e.insert(None, Axis::Rows, 1, 1, Actor::Cli).unwrap();
    assert_eq!(
        e.cell("B3").unwrap().source.as_deref(),
        Some("= sum({Notes!A1:A4})"),
        "a range into Notes doesn't move"
    );
    assert_eq!(
        e.cell("B2").unwrap().source.as_deref(),
        Some("= {Notes!A3} + {A3}")
    );
    assert_eq!(
        e.cell("Notes!B3").unwrap().source.as_deref(),
        Some("= {A3} * 2 + {Sheet1!A3}")
    );
    // Deleting the row a reference names on Notes breaks only that reference.
    e.delete(Some("Notes"), Axis::Rows, 3, 1, Actor::Cli)
        .unwrap();
    assert_eq!(
        e.cell("B2").unwrap().source.as_deref(),
        Some("= {#REF!} + {A3}")
    );
}

#[tokio::test]
async fn renaming_a_sheet_rewrites_references_and_deleting_one_breaks_them() {
    let (_d, mut e) = engine();
    e.set("Notes!A1", "5", Actor::Cli).unwrap();
    e.set("Notes!A2", "6", Actor::Cli).unwrap();
    e.set(
        "B1",
        "= {Notes!A1} + notes!A2 + sum({Notes!A1:A2})",
        Actor::Cli,
    )
    .unwrap();
    e.set("B2", "$ echo {Notes!A1:raw} {NotesX!A1}", Actor::Cli)
        .unwrap();
    e.set("Notes!B1", "= {A1} * 2", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "B1"), "22");
    e.rename_sheet("Notes", "My Notes").unwrap();
    assert_eq!(
        e.cell("B1").unwrap().source.as_deref(),
        Some("= {'My Notes'!A1} + 'My Notes'!A2 + sum({'My Notes'!A1:A2})")
    );
    assert_eq!(
        e.cell("B2").unwrap().source.as_deref(),
        Some("$ echo {'My Notes'!A1:raw} {NotesX!A1}"),
        "only that sheet"
    );
    assert_eq!(value(&e, "B1"), "22", "still reads the same cells");
    assert_eq!(value(&e, "My Notes!B1"), "10");
    e.rename_sheet("Sheet1", "Board").unwrap();
    e.set("My Notes!C1", "= {Board!B1} + 1", Actor::Cli)
        .unwrap();
    assert_eq!(
        value(&e, "My Notes!C1"),
        "23",
        "the first sheet by its new name"
    );
    e.delete_sheet("My Notes").unwrap();
    assert_eq!(
        e.cell("B1").unwrap().source.as_deref(),
        Some("= {#REF!} + #REF! + sum({#REF!})")
    );
    assert!(
        matches!(e.cell("B1").unwrap().state, CellState::Error(_)),
        "a broken reference is an error, not a zero"
    );
}

#[tokio::test]
async fn paste_sort_and_command_rows_stay_on_their_sheet() {
    let (d, mut e) = engine();
    // Paste onto a sheet: targets on it, unqualified refs meaning it.
    e.set("A1", "main", Actor::Cli).unwrap();
    e.paste_sources(
        "Notes!B2",
        "A1",
        &[
            vec![Some("3".into()), Some("= {A1} + 1".into())],
            vec![Some("1".into()), None],
        ],
        Actor::Cli,
    )
    .unwrap();
    assert_eq!(value(&e, "Notes!B2"), "3");
    assert_eq!(
        e.cell("Notes!C2").unwrap().source.as_deref(),
        Some("= {B2} + 1")
    );
    assert_eq!(
        value(&e, "Notes!C2"),
        "4",
        "reads Notes!B2, not the first sheet's"
    );
    e.paste_text("Notes!B4", "2\n9", Actor::Cli).unwrap();
    assert_eq!(value(&e, "Notes!B5"), "9");
    assert!(e.cell("B5").is_none());
    // Sort a sheet's rows: the first sheet doesn't move.
    e.sort_rows(Some("Notes"), 2, 2, 5, false, Actor::Cli)
        .unwrap();
    let col: Vec<String> = (2..=5).map(|r| value(&e, &format!("Notes!B{r}"))).collect();
    assert_eq!(col, ["1", "2", "3", "9"]);
    assert_eq!(value(&e, "A1"), "main");

    // A command on a sheet writes its rows on that sheet.
    std::fs::write(
        d.path().join("prs.json"),
        r#"[{"n":7,"t":"fix login"},{"n":9,"t":"add cache"}]"#,
    )
    .unwrap();
    e.set(
        "PRs!H1",
        "$ cat prs.json # rows: A2 key=n cols=n,t",
        Actor::Human,
    )
    .unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "PRs!A2"), "7");
    assert_eq!(value(&e, "PRs!B3"), "add cache");
    assert!(e.cell("A2").is_none(), "nothing lands on the first sheet");
}

#[tokio::test]
async fn references_reconnect_when_their_sheet_appears_or_is_renamed() {
    let (_d, mut e) = engine();
    // Written before Notes existed, in other capitals.
    e.set("B1", "= {notes!A1} + 1", Actor::Cli).unwrap();
    e.set("Notes!A1", "5", Actor::Cli).unwrap();
    assert_eq!(value(&e, "B1"), "6");
    // Agent writes in other capitals reach the same sheet.
    e.set("NOTES!A1", "7", Actor::Cli).unwrap();
    assert_eq!(value(&e, "B1"), "8");
    // The first sheet by a name it gets later.
    e.set("A1", "40", Actor::Cli).unwrap();
    e.set("Notes!B1", "= {Board!A1} + 0", Actor::Cli).unwrap();
    assert_ne!(value(&e, "Notes!B1"), "40");
    e.rename_sheet("Sheet1", "Board").unwrap();
    assert_eq!(value(&e, "Notes!B1"), "40");
    e.set("A1", "41", Actor::Cli).unwrap();
    assert_eq!(value(&e, "Notes!B1"), "41", "and keeps listening");
}

#[tokio::test]
async fn another_engine_sees_sheets_renamed_and_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let mut active = Engine::open(dir.path()).unwrap();
    let mut passive = Engine::open(dir.path()).unwrap();
    let mut watch = passive.store.watch().unwrap();
    active.set("Notes!A1", "1", Actor::Cli).unwrap();
    active.set("Notes!A2", "2", Actor::Cli).unwrap();
    let settle = |e: &mut Engine, w: &mut crate::store::Watch, want: &dyn Fn(&Engine) -> bool| {
        for _ in 0..40 {
            e.pump(w).unwrap();
            if want(e) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        false
    };
    assert!(settle(&mut passive, &mut watch, &|e| e
        .cell("Notes!A2")
        .is_some()));
    active.rename_sheet("Notes", "Rules").unwrap();
    assert!(
        settle(&mut passive, &mut watch, &|e| e.cell("Rules!A2").is_some()
            && e.cell("Notes!A1").is_none()),
        "the rename reaches it: {:?}",
        passive.cells.keys().collect::<Vec<_>>()
    );
    assert_eq!(passive.sheets().others, ["Rules"]);
    active.delete_sheet("Rules").unwrap();
    assert!(
        settle(&mut passive, &mut watch, &|e| !e
            .cells
            .keys()
            .any(|n| n.contains('!'))),
        "no ghost cells: {:?}",
        passive.cells.keys().collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn retargeting_a_sheet_moves_references_only() {
    let (_d, mut e) = engine();
    e.set("Notes!A1", "5", Actor::Cli).unwrap();
    e.set("Notes!A2", "6", Actor::Cli).unwrap();
    // Text that only looks like a reference stays: a command's words, a
    // prompt, a formula's string, and Unicode around it (once a panic).
    e.set(
        "C1",
        "$ echo İ see Notes!é Notes!A1 for the rule",
        Actor::Cli,
    )
    .unwrap();
    e.set(
        "C2",
        "@claude('Check Notes!A1 against the code')",
        Actor::Cli,
    )
    .unwrap();
    e.set("C3", "= concat('Notes!A1 says ', {Notes!A1})", Actor::Cli)
        .unwrap();
    // Both corners qualified, quoted though it needn't be, bare.
    e.set(
        "D1",
        "= sum({Notes!A1:Notes!A2}) + 'Notes'!A1 + Notes!A2",
        Actor::Cli,
    )
    .unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "D1"), "22");
    e.rename_sheet("Notes", "Bob's").unwrap();
    assert_eq!(
        e.cell("D1").unwrap().source.as_deref(),
        Some("= sum({'Bob''s'!A1:'Bob''s'!A2}) + 'Bob''s'!A1 + 'Bob''s'!A2")
    );
    assert_eq!(
        value(&e, "D1"),
        "22",
        "an apostrophe in a quoted sheet still reads"
    );
    assert_eq!(
        e.cell("C1").unwrap().source.as_deref(),
        Some("$ echo İ see Notes!é Notes!A1 for the rule")
    );
    assert_eq!(
        e.cell("C2").unwrap().source.as_deref(),
        Some("@claude('Check Notes!A1 against the code')")
    );
    assert_eq!(
        e.cell("C3").unwrap().source.as_deref(),
        Some("= concat('Notes!A1 says ', {'Bob''s'!A1})")
    );
    e.delete_sheet("Bob's").unwrap();
    assert_eq!(
        e.cell("D1").unwrap().source.as_deref(),
        Some("= sum({#REF!}) + #REF! + #REF!")
    );
    assert_eq!(
        e.cell("C3").unwrap().source.as_deref(),
        Some("= concat('Notes!A1 says ', {#REF!})")
    );
}

#[tokio::test]
async fn fill_on_a_sheet_shifts_references_as_excel_does() {
    let (_d, mut e) = engine();
    for r in 1..=3 {
        e.set(&format!("Notes!A{r}"), &r.to_string(), Actor::Cli)
            .unwrap();
        e.set(&format!("A{r}"), &(r * 10).to_string(), Actor::Cli)
            .unwrap();
    }
    e.set("Notes!B1", "= {A1} + {Sheet1!A1}", Actor::Cli)
        .unwrap();
    e.fill("Notes!B1", "Notes!B3", Fill::Down, Actor::Cli)
        .unwrap();
    assert_eq!(
        e.cell("Notes!B3").unwrap().source.as_deref(),
        Some("= {A3} + {Sheet1!A3}")
    );
    assert_eq!(value(&e, "Notes!B3"), "33");
    assert!(
        e.fill("Notes!B1", "B3", Fill::Down, Actor::Cli).is_err(),
        "one sheet at a time"
    );
}

#[test]
fn an_agent_prompt_on_a_sheet_reads_its_own_sheet_and_others() {
    let (_d, mut e) = engine();
    e.set(
        "Notes!B2",
        "@claude('{A1} then {Sheet1!C3} then {Rules!A1:A2} and {rate}')",
        Actor::Cli,
    )
    .unwrap();
    let deps = &e.cell("Notes!B2").unwrap().deps;
    for want in ["Notes!A1", "C3", "Rules!A1", "Rules!A2", "rate"] {
        assert!(deps.contains(&want.to_string()), "{want} in {deps:?}");
    }
}

#[tokio::test]
async fn commands_and_prompts_read_other_sheets() {
    let (_d, mut e) = engine();
    e.set("Notes!A1", "hello", Actor::Cli).unwrap();
    e.set("Notes!A2", "world", Actor::Cli).unwrap();
    e.set("v1.2!A1", "dotted", Actor::Cli).unwrap();
    e.set("B1", "$ echo {Notes!A1} {v1.2!A1}", Actor::Cli)
        .unwrap();
    e.set("Notes!B1", "$ echo {A1:A2}", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "B1"), "hello dotted");
    assert_eq!(value(&e, "Notes!B1"), "hello world");
}

#[test]
fn a_name_that_differs_only_in_capitals_is_refused_not_merged() {
    let (_d, mut e) = engine();
    e.set("total", "1", Actor::Cli).unwrap();
    let err = e.set("Total", "2", Actor::Cli).unwrap_err().to_string();
    assert!(
        err.contains("Total and total differ only in capital letters"),
        "{err}"
    );
    let err = e
        .set("TOTAL", "= 1 + 1", Actor::Cli)
        .unwrap_err()
        .to_string();
    assert!(err.contains("use total"), "{err}");
    assert_eq!(value(&e, "total"), "1", "the first cell keeps its value");
    assert!(e.cell("Total").is_none());
    // The same spelling still writes, and once it's gone the other spelling is free.
    e.set("total", "3", Actor::Cli).unwrap();
    e.delete_many(&["total".to_string()], Actor::Cli).unwrap();
    e.set("Total", "4", Actor::Cli).unwrap();
    assert_eq!(value(&e, "Total"), "4");
}

#[tokio::test]
async fn a_saved_board_keeps_its_sheets() {
    let (_d, mut e) = engine();
    e.add_sheet("Empty one").unwrap();
    e.set("My Notes!A1", "5", Actor::Cli).unwrap();
    e.set("My Notes!A2", "two\nlines", Actor::Cli).unwrap();
    e.set("B1", "= {'My Notes'!A1} + 1", Actor::Cli).unwrap();
    e.set_series("My Notes!A1", true).unwrap();
    e.set_answer_type(
        "My Notes!A1",
        Some(parse_answer_type_spec("number").unwrap()),
    )
    .unwrap();
    let saved = e.save_template(None);
    assert!(
        saved.contains("@sheet Empty one\n@sheet My Notes\n"),
        "{saved}"
    );
    assert!(saved.contains("@series 'My Notes'!A1"), "{saved}");
    let (_d2, mut f) = engine();
    f.apply_template(&saved, Actor::Cli).unwrap();
    assert_eq!(f.sheets().others, ["Empty one", "My Notes"]);
    assert_eq!(value(&f, "B1"), "6");
    assert_eq!(value(&f, "My Notes!A2"), "two\nlines");
    assert!(f.cell("My Notes!A1").unwrap().series);
    assert!(f.cell("My Notes!A1").unwrap().answer_type.is_some());
    assert_eq!(f.save_template(None), saved);
}

#[tokio::test]
async fn a_saved_board_keeps_its_first_sheets_name() {
    let (_d, mut e) = engine();
    e.rename_sheet("Sheet1", "Board").unwrap();
    e.set("A1", "7", Actor::Cli).unwrap();
    e.set("Notes!A1", "= {Board!A1} * 2", Actor::Cli).unwrap();
    assert_eq!(value(&e, "Notes!A1"), "14");
    let saved = e.save_template(None);
    assert!(saved.starts_with("@first Board\n"), "{saved}");
    // Into an empty board: it takes the name.
    let (_d2, mut f) = engine();
    f.apply_template(&saved, Actor::Cli).unwrap();
    assert_eq!(f.sheets().first, "Board");
    assert_eq!(value(&f, "Notes!A1"), "14");
    // Into a board with cells: references by that name mean its first sheet.
    let (_d3, mut g) = engine();
    g.set("Z9", "keep", Actor::Cli).unwrap();
    g.apply_template(&saved, Actor::Cli).unwrap();
    assert_eq!(g.sheets().first, "Sheet1");
    assert_eq!(
        g.cell("Notes!A1").unwrap().source.as_deref(),
        Some("= {Sheet1!A1} * 2")
    );
    assert_eq!(value(&g, "Notes!A1"), "14");
}

#[tokio::test]
async fn every_value_survives_a_save_and_a_load() {
    let (_d, mut e) = engine();
    let awkward = [
        ("notes", "line one\nline two"),
        ("blank_lines", "a\n\n\nb"),
        ("ends_in_newline", "x\n"),
        ("trailing", "spaced  "),
        ("leading", "  indented"),
        ("hash", "# not a comment"),
        ("at", "@series looks like a directive"),
        ("eq", "a = b = c"),
        ("heredoc_lookalike", "x <<END"),
        ("has_end", "first\nEND\nlast"),
        ("quotes", "say \"hi\" and 'bye'"),
        ("unicode", "naïve café — 日本 🎉"),
        ("tabs", "a\tb\t"),
    ];
    for (name, v) in awkward {
        e.set(name, v, Actor::Cli).unwrap();
    }
    e.set("multi_cmd", "$ printf 'a\\n'\necho b", Actor::Cli)
        .unwrap();
    let saved = e.save_template(None);
    assert!(!saved.contains("skipped"), "{saved}");
    let (_d2, mut f) = engine();
    f.apply_template(&saved, Actor::Cli).unwrap();
    for (name, v) in awkward {
        let (a, b) = (e.cell(name).unwrap(), f.cell(name).unwrap());
        assert_eq!(
            (&b.source, &b.kind),
            (&a.source, &a.kind),
            "{name} in\n{saved}"
        );
        if a.kind == CellKind::Literal {
            assert_eq!(b.value, v, "{name} in\n{saved}");
        }
    }
    assert_eq!(
        f.cell("multi_cmd").and_then(|c| c.source.as_deref()),
        Some("$ printf 'a\\n'\necho b")
    );
    assert_eq!(
        f.save_template(None),
        saved,
        "a second save is the same file"
    );
    // A file edited on Windows still reads; the cost is a value's own \r\n, read back as \n.
    f.apply_template("crlf = one\r\nnext <<END\r\na\r\nb\r\nEND\r\n", Actor::Cli)
        .unwrap();
    assert_eq!(value(&f, "crlf"), "one");
    assert_eq!(value(&f, "next"), "a\nb");
    let err = f
        .apply_template("x <<END\nnever closed\n", Actor::Cli)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("line 1") && err.contains("closing END"),
        "{err}"
    );
}

#[test]
fn apply_template_sets_cells_comments_and_series() {
    let (_d, mut e) = engine();
    let text = "# a note\nA1 = 3\nB1 = = {A1} * 2\nempty =\n@series A1\n";
    e.apply_template(text, Actor::Cli).unwrap();
    assert_eq!(value(&e, "B1"), "6");
    assert_eq!(value(&e, "empty"), "");
    assert!(e.cells.get("A1").unwrap().series);
    let err = e.apply_template("garbage line", Actor::Cli).unwrap_err();
    assert!(err.to_string().contains("line 1"));

    // save_template round-trips: defs, empties, series markers.
    let saved = e.save_template(Some("a note"));
    assert_eq!(
        saved,
        "# a note\nA1 = 3\nB1 = = {A1} * 2\nempty =\n@series A1\n"
    );

    // @answer_type lines type cells (the old @shape spelling too); they
    // group by spec on the way out.
    e.apply_template(
        "C2 =\nC3 =\nD2 =\n@answer_type C2 C3 = choice:Low|Medium|Not stated here\n@answer_type D2 = number~\n",
        Actor::Cli,
    )
    .unwrap();
    let c2 = e.cells.get("C2").unwrap().answer_type.clone().unwrap();
    assert_eq!(c2.kind, crate::model::AnswerKind::Choice);
    assert_eq!(c2.options, ["Low", "Medium", "Not stated here"]);
    assert!(c2.strict);
    assert!(
        !e.cells
            .get("D2")
            .unwrap()
            .answer_type
            .as_ref()
            .unwrap()
            .strict
    );
    let saved = e.save_template(None);
    assert!(
        saved.contains("@answer_type C2 C3 = choice:Low|Medium|Not stated here\n"),
        "{saved}"
    );
    assert!(saved.contains("@answer_type D2 = number~\n"), "{saved}");
    let err = e
        .apply_template("@answer_type C2 = chart\n", Actor::Cli)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("line 1") && err.contains("answer type must be"),
        "{err}"
    );
}

#[test]
fn mirror_updates_on_change() {
    let (_d, mut e) = engine();
    e.set("A1", "1", Actor::Cli).unwrap();
    e.set("B1", "= {A1}", Actor::Cli).unwrap();
    assert_eq!(value(&e, "B1"), "1");
    e.set("A1", "2", Actor::Cli).unwrap();
    assert_eq!(value(&e, "B1"), "2");
    // Persisted, not just in-memory.
    assert_eq!(e.store.get("B1").unwrap().unwrap().value, "2");
}

#[test]
fn chain_propagates_in_order() {
    let (_d, mut e) = engine();
    e.set("a", "1", Actor::Cli).unwrap();
    e.set("b", "= {a} + 1", Actor::Cli).unwrap();
    e.set("c", "= {b} * 2", Actor::Cli).unwrap();
    assert_eq!(value(&e, "c"), "4");
    e.set("a", "10", Actor::Cli).unwrap();
    assert_eq!(value(&e, "b"), "11");
    assert_eq!(value(&e, "c"), "22");
}

#[test]
fn cycle_rejected_with_path() {
    let (_d, mut e) = engine();
    e.set("a", "= {b}", Actor::Cli).unwrap();
    let err = e.set("b", "= {a}", Actor::Cli).unwrap_err().to_string();
    assert!(err.contains("cycle"), "{err}");
    assert!(
        err.contains("b -> a -> b") || err.contains("b -> a"),
        "{err}"
    );
    // The offending source was not applied.
    assert_eq!(e.store.get("b").unwrap().unwrap().source, None);
    assert!(matches!(
        e.cells.get("b").unwrap().state,
        CellState::Error(_)
    ));
}

#[test]
fn self_cycle_rejected() {
    let (_d, mut e) = engine();
    assert!(e.set("x", "= {x} + 1", Actor::Cli).is_err());
}

#[test]
fn named_range_members_are_live_deps() {
    let (_d, mut e) = engine();
    e.set("A1", "1", Actor::Cli).unwrap();
    e.set("A2", "2", Actor::Cli).unwrap();
    e.set("r", "A1:A2", Actor::Cli).unwrap();
    e.set("s", "= sum({r})", Actor::Cli).unwrap();
    assert_eq!(value(&e, "s"), "3");
    // Eval discovered the members: a member change recomputes.
    e.set("A2", "10", Actor::Cli).unwrap();
    assert_eq!(value(&e, "s"), "11");
    // Retargeting the range re-discovers: new members are live too.
    e.set("A3", "100", Actor::Cli).unwrap();
    e.set("r", "A1:A3", Actor::Cli).unwrap();
    assert_eq!(value(&e, "s"), "111");
    e.set("A3", "200", Actor::Cli).unwrap();
    assert_eq!(value(&e, "s"), "211");
    assert!(e.cells["s"].deps.iter().any(|d| d == "A3"));
}

#[test]
fn named_range_cycle_is_rejected_not_looped() {
    let (_d, mut e) = engine();
    e.set("r", "B1:B1", Actor::Cli).unwrap();
    e.set("s", "= sum({r})", Actor::Cli).unwrap();
    // s's discovered deps include B1, so B1 = {s} is a cycle.
    let err = e.set("B1", "= {s}", Actor::Cli).unwrap_err().to_string();
    assert!(err.contains("cycle"), "{err}");
}

#[test]
fn lazy_branches_are_not_deps() {
    let (_d, mut e) = engine();
    e.set("c", "true", Actor::Cli).unwrap();
    e.set("a", "1", Actor::Cli).unwrap();
    e.set("b", "2", Actor::Cli).unwrap();
    e.set("pick", "= if({c}, {a}, {b})", Actor::Cli).unwrap();
    assert_eq!(value(&e, "pick"), "1");
    // Only the taken branch is a dependency.
    assert_eq!(e.cells["pick"].deps, ["c", "a"]);
    e.set("c", "false", Actor::Cli).unwrap();
    assert_eq!(value(&e, "pick"), "2");
    assert_eq!(e.cells["pick"].deps, ["c", "b"]);
}

#[test]
fn csv_parsing_handles_quotes_and_newlines() {
    assert_eq!(
        parse_csv("a,b\n1,2\n"),
        [["a", "b"], ["1", "2"]],
        "final newline is a terminator"
    );
    assert!(parse_csv("").is_empty());
    assert_eq!(
        parse_csv("\"x, y\",\"say \"\"hi\"\"\"\r\n\"two\nlines\",z"),
        [
            vec!["x, y".to_string(), "say \"hi\"".to_string()],
            vec!["two\nlines".to_string(), "z".to_string()]
        ]
    );
    assert_eq!(parse_csv("solo"), [["solo"]]);
}

#[tokio::test]
async fn import_lands_literals_and_recomputes() {
    let (_d, mut e) = engine();
    e.set("total", "= sum({B2:B3})", Actor::Cli).unwrap();
    let changed = e
        .import_csv("name,n\nalpha,3\nbeta,4\n", "A1", Actor::Cli)
        .unwrap();
    assert_eq!(changed.len(), 6);
    assert_eq!(value(&e, "A1"), "name");
    assert_eq!(value(&e, "B3"), "4");
    assert_eq!(value(&e, "total"), "7");
    // A field that looks like a def imports as text.
    e.import_csv("= 1 + 1,$ rm -rf x\n", "D1", Actor::Cli)
        .unwrap();
    assert_eq!(value(&e, "D1"), "= 1 + 1");
    assert_eq!(e.cells["D1"].kind, CellKind::Literal);
    assert_eq!(e.cells["E1"].kind, CellKind::Literal);
    // A bad anchor is refused; an empty file touches nothing.
    assert!(e.import_csv("x", "total", Actor::Cli).is_err());
    assert!(e.import_csv("", "A1", Actor::Cli).unwrap().is_empty());
    assert_eq!(value(&e, "A1"), "name");

    // A def whose source equals the field is still flattened to text.
    e.set("F1", "= 1 + 1", Actor::Cli).unwrap();
    e.import_csv("= 1 + 1\n", "F1", Actor::Cli).unwrap();
    assert_eq!(e.cells["F1"].kind, CellKind::Literal);
    assert_eq!(value(&e, "F1"), "= 1 + 1");
}

#[test]
fn range_member_change_recomputes_aggregate() {
    let (_d, mut e) = engine();
    e.set("A1", "1", Actor::Cli).unwrap();
    e.set("A2", "2", Actor::Cli).unwrap();
    e.set("total", "= sum({A1:A3})", Actor::Cli).unwrap();
    assert_eq!(value(&e, "total"), "3");
    e.set("A3", "10", Actor::Cli).unwrap();
    assert_eq!(value(&e, "total"), "13");
}

#[test]
fn missing_dep_is_empty_string() {
    let (_d, mut e) = engine();
    e.set("check", "= {ghost} == ''", Actor::Cli).unwrap();
    assert_eq!(value(&e, "check"), "true");
}

#[test]
fn expr_error_keeps_last_value() {
    let (_d, mut e) = engine();
    e.set("a", "5", Actor::Cli).unwrap();
    e.set("b", "= {a} * 2", Actor::Cli).unwrap();
    assert_eq!(value(&e, "b"), "10");
    e.set("a", "word", Actor::Cli).unwrap();
    assert!(matches!(
        e.cells.get("b").unwrap().state,
        CellState::Error(_)
    ));
    assert_eq!(value(&e, "b"), "10");
}

#[test]
fn malformed_expr_is_error_state() {
    let (_d, mut e) = engine();
    e.set("bad", "= 1 +", Actor::Cli).unwrap();
    assert!(matches!(
        e.cells.get("bad").unwrap().state,
        CellState::Error(_)
    ));
}

#[tokio::test]
async fn command_reflects_its_dependency() {
    let (_d, mut e) = engine();
    e.set("A1", "hello", Actor::Cli).unwrap();
    e.set("echo", "$ echo {A1}", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "echo"), "hello");
    assert_eq!(e.cells.get("echo").unwrap().deps, ["A1"]);
    e.set("A1", "world", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "echo"), "world");
}

#[tokio::test]
async fn quoted_interpolation_is_injection_inert() {
    let (_d, mut e) = engine();
    let evil = "x'; echo INJECTED; 'y";
    e.set("inj", evil, Actor::Cli).unwrap();
    e.set("out", "$ echo {inj}", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "out"), evil);
}

#[tokio::test]
async fn file_form_resolves_to_backing_path() {
    let (_d, mut e) = engine();
    e.set("raw", "line one\nline two", Actor::Cli).unwrap();
    e.set("path", "$ echo {raw:file}", Actor::Cli).unwrap();
    e.set("lines", "$ wc -l < {raw:file}", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert!(value(&e, "path").ends_with(".recalc/cells/raw"));
    // Value files end with one newline, so wc sees both lines.
    assert_eq!(value(&e, "lines"), "2");
}

#[tokio::test]
async fn exit_code_captured_not_an_error() {
    let (_d, mut e) = engine();
    e.set("t", "$ echo out; exit 3", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    let cell = e.cells.get("t").unwrap();
    assert_eq!(cell.state, CellState::Ok);
    assert_eq!(cell.exit_code, Some(3));
    assert_eq!(cell.value, "out");
    // Downstream can test {t.code}.
    e.set("check", "$ echo code={t.code}", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "check"), "code=3");
}

#[tokio::test]
async fn cwd_defaults_to_launch_dir_and_annotation_overrides() {
    let (d, mut e) = engine();
    e.set("here", "$ pwd", Actor::Cli).unwrap();
    e.set("root", "$ pwd # cwd: /", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    let real = d.path().canonicalize().unwrap();
    assert_eq!(value(&e, "here"), real.to_string_lossy());
    assert_eq!(value(&e, "root"), "/");
}

#[tokio::test]
async fn superseded_run_never_overwrites_newer() {
    let (_d, mut e) = engine();
    e.set("A1", "1", Actor::Cli).unwrap();
    e.set("slowfast", "$ sleep 0.{A1} && echo {A1}", Actor::Cli)
        .unwrap();
    // Gen-2 (A1=3, sleep 0.3) must win though gen-1 finishes first.
    e.set("A1", "3", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "slowfast"), "3");
}

#[tokio::test]
async fn stale_run_does_not_overwrite_direct_write() {
    let (_d, mut e) = engine();
    e.set("x", "$ sleep 0.2 && echo old", Actor::Cli).unwrap();
    // Overwrite with a literal while the run is still in flight.
    e.set("x", "new", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "x"), "new");
    assert_eq!(e.cells.get("x").unwrap().kind, CellKind::Literal);
}

#[tokio::test]
async fn command_output_flows_into_expressions() {
    let (_d, mut e) = engine();
    e.set("failed", "$ echo 0", Actor::Cli).unwrap();
    e.set("status", "= {failed} == 0", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "status"), "true");
}

#[tokio::test]
async fn action_runs_only_on_trigger() {
    let (_d, mut e) = engine();
    e.set("msg", "one", Actor::Cli).unwrap();
    e.set("act", "! echo {msg}", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "act"), "");
    assert_eq!(e.cells.get("act").unwrap().state, CellState::Stale);

    e.trigger("act", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "act"), "one");
    assert_eq!(e.cells.get("act").unwrap().state, CellState::Ok);

    // Upstream change re-stales it but never fires it.
    e.set("msg", "two", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "act"), "one");
    assert_eq!(e.cells.get("act").unwrap().state, CellState::Stale);
}

#[tokio::test]
async fn reload_never_fires_actions() {
    let (d, mut e) = engine();
    e.set("act", "! echo ran", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    drop(e);
    let mut e = Engine::open(d.path()).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "act"), "");
    assert_eq!(e.cells.get("act").unwrap().state, CellState::Stale);
}

#[tokio::test]
async fn a_run_goes_with_the_engine_that_started_it() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("finished");
    {
        let mut e = Engine::open(dir.path()).unwrap();
        let cmd = format!("! sleep 2 && touch {}", marker.display());
        e.set("slow", &cmd, Actor::Cli).unwrap();
        e.trigger("slow", Actor::Cli).unwrap();
        assert_eq!(e.cells["slow"].state, CellState::Computing);
    }
    let e = Engine::open(dir.path()).unwrap();
    assert_eq!(e.cells["slow"].state, CellState::Stale);
    tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
    assert!(!marker.exists(), "the run was killed, not orphaned");
}

#[tokio::test]
async fn a_run_whose_owner_died_is_not_running_forever() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = Engine::open(dir.path()).unwrap();
    e.set("act", "! sleep 30", Actor::Cli).unwrap();
    e.trigger("act", Actor::Cli).unwrap();
    e.groups.kill_all();
    // The process crashed: no shutdown, and its pid is gone. (The
    // release stands in for the dead process's claim lapsing.)
    e.store.release_engine();
    std::mem::forget(e);
    let mut child = std::process::Command::new("true").spawn().unwrap();
    let dead = child.id();
    child.wait().unwrap();
    std::fs::write(dir.path().join(".recalc/running/act"), dead.to_string()).unwrap();

    let mut e = Engine::open(dir.path()).unwrap();
    assert_eq!(e.cells["act"].state, CellState::Stale);
    e.set("act", "! echo again", Actor::Cli).unwrap();
    e.trigger("act", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "act"), "again");
}

#[tokio::test]
async fn a_suggestion_can_be_turned_down() {
    use crate::model::MarkKind;
    let (_d, mut e) = engine();
    e.set("x", "mine", Actor::Human).unwrap();
    e.set_mark(
        "x",
        Some(Mark {
            kind: MarkKind::Verified,
            note: None,
            by: Actor::Human,
            at: 1,
        }),
    )
    .unwrap();
    e.set("x", "theirs", Actor::Agent("a".into())).unwrap();
    e.set("x", "other", Actor::Agent("b".into())).unwrap();
    assert_eq!(e.cells["x"].pending_suggestions.len(), 2);
    e.dismiss_suggestions("x", Some("theirs"), Actor::Human)
        .unwrap();
    assert_eq!(e.cells["x"].pending_suggestions.len(), 1);
    assert_eq!(e.cells["x"].pending_suggestions[0].value, "other");
    e.dismiss_suggestions("x", None, Actor::Human).unwrap();
    assert!(e.cells["x"].pending_suggestions.is_empty());
    assert_eq!(value(&e, "x"), "mine");
}

#[tokio::test]
async fn dangerous_command_is_quarantined() {
    let (_d, mut e) = engine();
    e.set("bad", "$ rm -rf x", Actor::Cli).unwrap();
    e.set("log", "$ make build > out.log", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert_eq!(e.cells.get("bad").unwrap().state, CellState::Quarantined);
    assert_eq!(e.cells.get("log").unwrap().state, CellState::Quarantined);
    assert_eq!(value(&e, "bad"), "");
}

#[tokio::test]
async fn read_only_idioms_not_quarantined() {
    let (_d, mut e) = engine();
    e.set("t", "$ echo done 2>&1", Actor::Cli).unwrap();
    e.set("q", "$ echo noisy > /dev/null", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "t"), "done");
    assert_eq!(e.cells.get("q").unwrap().state, CellState::Ok);
}

#[tokio::test]
async fn human_trigger_confirms_quarantine() {
    let (_d, mut e) = engine();
    e.set("n", "1", Actor::Cli).unwrap();
    // A harmless command the scan flags because it redirects to a path.
    e.set("w", "$ echo {n} > /dev/stdout", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert_eq!(e.cells.get("w").unwrap().state, CellState::Quarantined);

    e.trigger("w", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "w"), "1");

    // Confirmed once: dep changes auto-run it again.
    e.set("n", "2", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "w"), "2");

    // Editing the source resets the confirmation.
    e.set("w", "$ echo {n} > /dev/stdout # edited", Actor::Cli)
        .unwrap();
    e.drain().await.unwrap();
    assert_eq!(e.cells.get("w").unwrap().state, CellState::Quarantined);
}

#[tokio::test]
async fn agent_trigger_does_not_confirm() {
    let (_d, mut e) = engine();
    e.set("n", "1", Actor::Cli).unwrap();
    e.set("w", "$ echo {n} > /dev/stdout", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    e.trigger("w", Actor::Agent("a1".into())).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "w"), "1"); // explicit run happens
    e.set("n", "2", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    // …but auto-runs stay quarantined until a human confirms.
    assert_eq!(e.cells.get("w").unwrap().state, CellState::Quarantined);
    assert_eq!(value(&e, "w"), "1");
}

/// Write a value file the way `echo x > .recalc/cells/name` would:
/// no meta, no engine.
fn raw_write(dir: &tempfile::TempDir, name: &str, value: &str) {
    std::fs::write(
        dir.path().join(".recalc/cells").join(name),
        format!("{value}\n"),
    )
    .unwrap();
}

#[tokio::test]
async fn external_literal_write_dirties_dependents() {
    let (d, mut e) = engine();
    e.set("A1", "1", Actor::Cli).unwrap();
    e.set("B1", "= {A1} + 1", Actor::Cli).unwrap();
    raw_write(&d, "A1", "5");
    e.reconcile("A1").unwrap();
    assert_eq!(value(&e, "A1"), "5");
    assert_eq!(value(&e, "B1"), "6");
}

#[tokio::test]
async fn external_write_to_agent_owned_cell_becomes_suggestion() {
    let (d, mut e) = engine();
    e.set("status", "= 1 == 1", Actor::Agent("a1".into()))
        .unwrap();
    assert_eq!(value(&e, "status"), "true");
    raw_write(&d, "status", "nope");
    e.reconcile("status").unwrap();
    let cell = e.cells.get("status").unwrap();
    // The value is NOT silently overridden…
    assert_eq!(cell.value, "true");
    assert_eq!(e.store.get("status").unwrap().unwrap().value, "true");
    // …the write is held as a pending suggestion for the owner.
    assert_eq!(cell.pending_suggestions.len(), 1);
    assert_eq!(cell.pending_suggestions[0].value, "nope");
    assert_eq!(cell.pending_suggestions[0].from, Actor::Human);

    // Re-delivered event (our own restore write) doesn't duplicate it.
    e.reconcile("status").unwrap();
    assert_eq!(e.cells.get("status").unwrap().pending_suggestions.len(), 1);

    // The owner adopting the value clears the queue.
    e.set("status", "nope", Actor::Agent("a1".into())).unwrap();
    assert!(e
        .cells
        .get("status")
        .unwrap()
        .pending_suggestions
        .is_empty());
}

#[tokio::test]
async fn external_write_to_unowned_computed_cell_pins() {
    let (d, mut e) = engine();
    e.set("total", "= 1 + 1", Actor::Cli).unwrap();
    e.set("double", "= {total} * 2", Actor::Cli).unwrap();
    raw_write(&d, "total", "10");
    e.reconcile("total").unwrap();
    let cell = e.cells.get("total").unwrap();
    assert_eq!(cell.kind, CellKind::Literal);
    assert_eq!(cell.value, "10");
    assert_eq!(cell.source, None);
    assert_eq!(value(&e, "double"), "20");
}

#[tokio::test]
async fn external_def_write_installs() {
    let (d, mut e) = engine();
    e.set("A1", "2", Actor::Cli).unwrap();
    std::fs::write(d.path().join(".recalc/defs/twice"), "= {A1} * 2\n").unwrap();
    e.reconcile("twice").unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "twice"), "4");
}

#[tokio::test]
async fn external_def_edit_to_action_does_not_run() {
    let (d, mut e) = engine();
    e.set("job", "$ echo ran", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "job"), "ran");
    // vim defs/job: the `$` becomes a `!`. Stale meta still says Command;
    // the reinstall must not auto-run the action.
    std::fs::write(d.path().join(".recalc/defs/job"), "! echo fired\n").unwrap();
    e.reconcile("job").unwrap();
    e.drain().await.unwrap();
    let cell = e.cells.get("job").unwrap();
    assert_eq!(cell.kind, CellKind::Action);
    assert_eq!(cell.state, CellState::Stale);
    assert_eq!(cell.value, "ran");
}

#[tokio::test]
async fn external_pin_from_another_process_adopts() {
    let (d, mut e) = engine();
    e.set("total", "= 1 + 1", Actor::Cli).unwrap();
    e.set("double", "= {total} * 2", Actor::Cli).unwrap();
    // `recalc set total 10` in another shell: value written, def removed.
    let other = Store::open(d.path()).unwrap();
    other.set_value("total", "10", Actor::Cli).unwrap();
    e.reconcile("total").unwrap();
    assert_eq!(e.cells.get("total").unwrap().kind, CellKind::Literal);
    assert_eq!(value(&e, "total"), "10");
    assert_eq!(value(&e, "double"), "20");
}

#[tokio::test]
async fn a_write_from_an_agents_process_is_logged_under_the_agent() {
    let (d, mut e) = engine();
    e.set("A1", "1", Actor::Human).unwrap();
    let other = Store::open(d.path()).unwrap();
    other
        .set_value("A1", "2", Actor::Agent("claude-code".into()))
        .unwrap();
    other
        .set_value("B1", "new", Actor::Agent("claude-code".into()))
        .unwrap();
    e.reconcile("A1").unwrap();
    e.reconcile("B1").unwrap();
    let by_agent: Vec<_> = e
        .activity()
        .filter(|a| a.by.as_deref() == Some("agent:claude-code"))
        .map(|a| a.text.as_str())
        .collect();
    assert_eq!(
        by_agent,
        ["agent:claude-code set A1", "agent:claude-code set B1"]
    );
    // Its own writes, seen again on disk, aren't logged twice.
    e.reconcile("A1").unwrap();
    assert_eq!(
        e.activity().filter(|a| a.text.ends_with("set A1")).count(),
        2
    );
}

#[tokio::test]
async fn external_cycle_def_marks_error_without_looping() {
    let (d, mut e) = engine();
    e.set("a", "= {b}", Actor::Cli).unwrap();
    std::fs::write(d.path().join(".recalc/defs/b"), "= {a}\n").unwrap();
    e.reconcile("b").unwrap();
    assert!(matches!(
        e.cells.get("b").unwrap().state,
        CellState::Error(_)
    ));
}

#[tokio::test]
async fn watch_loop_reacts_to_external_writes() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = Engine::open(dir.path()).unwrap();
    e.set("A1", "1", Actor::Cli).unwrap();
    e.set("B1", "= {A1} + 1", Actor::Cli).unwrap();
    let mut watch = e.store.watch().unwrap();
    let handle = tokio::spawn(async move {
        // Pump-style serving, the way the app does.
        loop {
            e.pump(&mut watch).unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    });

    // Simulate `echo 41 > .recalc/cells/A1` from another shell.
    std::fs::write(dir.path().join(".recalc/cells/A1"), "41\n").unwrap();

    // Poll through a second store handle, as another process would.
    let store = Store::open(dir.path()).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let b1 = store.get("B1").unwrap().unwrap();
        if b1.value == "42" {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "B1 stuck at {:?}",
            b1.value
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    handle.abort();
}

#[tokio::test]
async fn edit_computed_opens_system_decision() {
    let (_d, mut e) = engine();
    e.set("status", "= 1 == 0", Actor::Agent("a1".into()))
        .unwrap();
    assert_eq!(value(&e, "status"), "false");
    e.edit_computed("status", "true".into()).unwrap();
    let cell = e.cells.get("status").unwrap();
    assert_eq!(cell.state, CellState::Awaiting);
    let d = cell.decision.as_ref().unwrap();
    assert_eq!(d.asker, Actor::System);
    assert_eq!(d.held.as_deref(), Some("true"));
    // Agent attached → Suggest is option 1 and the default.
    assert_eq!(d.options[0].value, "suggest");
    // The typed value is held, not applied.
    assert_eq!(cell.value, "false");
    // A dep-driven recompute won't clobber the pending decision.
    e.recompute(vec!["status".to_string()]).unwrap();
    assert_eq!(e.cells.get("status").unwrap().state, CellState::Awaiting);
}

#[tokio::test]
async fn resolve_suggest_records_suggestion() {
    let (_d, mut e) = engine();
    e.set("status", "= 1 == 0", Actor::Agent("a1".into()))
        .unwrap();
    e.edit_computed("status", "true".into()).unwrap();
    e.resolve_decision("status", Choice::Index(0), Actor::Human)
        .unwrap();
    let cell = e.cells.get("status").unwrap();
    assert_eq!(cell.state, CellState::Ok);
    assert!(cell.decision.is_none());
    assert_eq!(cell.value, "false"); // unchanged
    assert_eq!(cell.pending_suggestions[0].value, "true");
}

#[tokio::test]
async fn resolve_freetext_suggests_with_note() {
    let (_d, mut e) = engine();
    e.set("status", "= 1 == 0", Actor::Agent("a1".into()))
        .unwrap();
    e.edit_computed("status", "true".into()).unwrap();
    e.resolve_decision(
        "status",
        Choice::Text("tests are flaky, ignore".into()),
        Actor::Human,
    )
    .unwrap();
    let s = &e.cells.get("status").unwrap().pending_suggestions[0];
    assert_eq!(s.note.as_deref(), Some("tests are flaky, ignore"));
}

#[tokio::test]
async fn resolve_pin_and_override() {
    let (_d, mut e) = engine();
    // No agent owner → no Suggest option; Pin is the default.
    e.set("total", "= 1 + 1", Actor::Cli).unwrap();
    e.edit_computed("total", "10".into()).unwrap();
    let d = e.cells.get("total").unwrap().decision.clone().unwrap();
    assert_eq!(d.options[0].value, "pin");
    e.resolve_decision("total", Choice::Index(0), Actor::Human)
        .unwrap();
    let cell = e.cells.get("total").unwrap();
    assert_eq!(cell.value, "10");
    assert_eq!(cell.kind, CellKind::Literal);
    assert_eq!(cell.source, None);

    // Override once: value now, source reclaims on next recompute.
    e.set("a", "1", Actor::Cli).unwrap();
    e.set("b", "= {a} + 1", Actor::Cli).unwrap();
    e.set("c", "= {b} * 10", Actor::Cli).unwrap();
    e.edit_computed("b", "7".into()).unwrap();
    let idx = e
        .cells
        .get("b")
        .unwrap()
        .decision
        .as_ref()
        .unwrap()
        .options
        .iter()
        .position(|o| o.value == "override")
        .unwrap();
    e.resolve_decision("b", Choice::Index(idx), Actor::Human)
        .unwrap();
    assert_eq!(value(&e, "b"), "7");
    assert_eq!(value(&e, "c"), "70");
    assert_eq!(
        e.cells.get("b").unwrap().source.as_deref(),
        Some("= {a} + 1")
    );
    e.set("a", "5", Actor::Cli).unwrap(); // source reclaims
    assert_eq!(value(&e, "b"), "6");
    assert_eq!(value(&e, "c"), "60");
}

#[tokio::test]
async fn resolve_cancel_reverts() {
    let (_d, mut e) = engine();
    e.set("total", "= 1 + 1", Actor::Cli).unwrap();
    e.edit_computed("total", "10".into()).unwrap();
    let idx = e
        .cells
        .get("total")
        .unwrap()
        .decision
        .as_ref()
        .unwrap()
        .options
        .iter()
        .position(|o| o.value == "cancel")
        .unwrap();
    e.resolve_decision("total", Choice::Index(idx), Actor::Human)
        .unwrap();
    let cell = e.cells.get("total").unwrap();
    assert_eq!(cell.value, "2");
    assert_eq!(cell.state, CellState::Ok);
    assert!(cell.decision.is_none());
    assert!(cell.pending_suggestions.is_empty());
}

#[tokio::test]
async fn agent_decision_resolves_to_value() {
    let (_d, mut e) = engine();
    let prov = Provenance::now(Actor::Agent("a2".into()));
    e.pose_decision(
        "migrations",
        crate::model::Decision {
            question: "delete old migrations?".into(),
            options: vec![
                crate::model::DecisionOption {
                    label: "yes".into(),
                    value: "yes".into(),
                    preview: None,
                },
                crate::model::DecisionOption {
                    label: "no".into(),
                    value: "no".into(),
                    preview: None,
                },
            ],
            allow_freetext: true,
            recommended: Some(1),
            asker: Actor::Agent("a2".into()),
            posed_at: prov.at,
            held: None,
            from_run: false,
            answerable_by: None,
        },
    )
    .unwrap();
    assert_eq!(
        e.cells.get("migrations").unwrap().state,
        CellState::Awaiting
    );
    e.resolve_decision("migrations", Choice::Index(0), Actor::Human)
        .unwrap();
    let cell = e.cells.get("migrations").unwrap();
    assert_eq!(cell.value, "yes");
    assert_eq!(cell.state, CellState::Ok);
    assert!(cell.decision.is_none());
    assert_eq!(cell.provenance.by, Actor::Human);
}

#[tokio::test]
async fn the_drivers_runs_are_counted_from_claude_codes_own_record() {
    let (dir, mut e) = engine();
    let state = dir.path().join("claude-state.json");
    e.claude_state = Some(state.clone());
    let board = dir.path().canonicalize().unwrap();
    // Claude Code rewrites its state file as each session ends.
    let ended = |session: &str, started: u64, cost: f64| {
        let json = serde_json::json!({"projects": {
            board.to_string_lossy(): {
                "lastSessionId": session, "lastStartTime": started, "lastCost": cost,
                "lastTotalInputTokens": 10, "lastTotalOutputTokens": 90,
                "lastTotalCacheCreationInputTokens": 100, "lastTotalCacheReadInputTokens": 800,
                "lastModelUsage": {"claude-opus-5-5": {"costUSD": cost}}
            },
            "/somewhere/else": {"lastSessionId": "d-1", "lastStartTime": 1, "lastCost": 99.0}
        }});
        std::fs::write(&state, json.to_string()).unwrap();
    };
    let check = |e: &mut Engine| {
        e.driver_checked = std::time::Instant::now() - std::time::Duration::from_secs(10);
        e.claude_state_stamp = None;
        e.collect_driver_usage();
    };
    e.set_driver_session("d-1").unwrap();
    check(&mut e);
    assert_eq!(e.driver_usage(), (0.0, 0), "nothing has ended yet");
    ended("d-1", 100, 1.25);
    check(&mut e);
    assert_eq!(e.driver_usage(), (1.25, 1000));
    assert!(e.take_news(), "the window is told");
    // Seen again, it isn't counted twice; resumed later, the new run adds.
    check(&mut e);
    assert_eq!(e.driver_usage().0, 1.25);
    ended("d-1", 200, 0.5);
    check(&mut e);
    assert_eq!(e.driver_usage().0, 1.75);
    // A person's own claude session in the folder isn't the Driver's.
    ended("someone-else", 300, 7.0);
    check(&mut e);
    assert_eq!(e.driver_usage().0, 1.75);
    // Start new: the old conversation still counts when it ends after.
    e.set_driver_session("d-2").unwrap();
    check(&mut e);
    ended("d-1", 400, 0.25);
    check(&mut e);
    assert_eq!(e.driver_usage().0, 2.0);
    assert!(e.activity().any(|a| a.text.contains("$0.25 at API prices")));
}

#[test]
fn a_sheet_duplicates_as_a_fresh_workpaper() {
    let (_d, mut e) = engine();
    e.add_sheet("Harbor").unwrap();
    e.add_sheet("Summary").unwrap();
    e.set("rate", "0.5", Actor::Cli).unwrap();
    e.set("Harbor!B1", "clients/harbor", Actor::Cli).unwrap();
    e.set("Harbor!A2", "= 1 + 1", Actor::Cli).unwrap();
    e.set("Harbor!B2", "= {A2} * {rate}", Actor::Cli).unwrap();
    e.set("Harbor!C2", "@claude('Read {B1}')", Actor::Cli)
        .unwrap();
    e.set("Harbor!C2", "an answer", Actor::Agent("Harbor!C2".into()))
        .unwrap();
    e.set_answer_type(
        "Harbor!D2",
        Some(crate::model::AnswerType::new(
            crate::model::AnswerKind::Number,
            &[],
        )),
    )
    .unwrap();
    e.duplicate_sheet("harbor", "Pinecrest", Actor::Human)
        .unwrap();
    // Right after the one it copies.
    assert_eq!(e.sheets().others, ["Harbor", "Pinecrest", "Summary"]);
    // Formulas mean the copy's own cells; the named cell stays the board's.
    e.set("Pinecrest!A2", "10", Actor::Cli).unwrap();
    assert_eq!(value(&e, "Pinecrest!B2"), "5");
    assert_eq!(value(&e, "Harbor!B2"), "1");
    assert!(e.cell("Pinecrest!rate").is_none());
    // The prompt comes along; the answer doesn't.
    let c2 = e.cell("Pinecrest!C2").unwrap();
    assert_eq!(c2.source.as_deref(), Some("@claude('Read {B1}')"));
    assert_eq!(c2.value, "");
    assert!(e.cell("Pinecrest!D2").unwrap().answer_type.is_some());
    assert!(
        e.duplicate_sheet("Harbor", "pinecrest", Actor::Human)
            .is_err(),
        "the name is taken"
    );
    assert!(e.duplicate_sheet("Nope", "X", Actor::Human).is_err());
}

#[tokio::test]
async fn a_formula_over_answers_not_in_yet_waits_instead_of_erroring() {
    let (_d, mut e) = engine_with_agents("[agents]\nseven = \"echo 7\"\n");
    e.set("D2", "@seven('the first figure')", Actor::Cli)
        .unwrap();
    e.set("E2", "@seven('the second figure')", Actor::Cli)
        .unwrap();
    e.set("F2", "= {D2} - {E2}", Actor::Cli).unwrap();
    e.set("G2", "= if(abs({F2}) < 1, 'ties', 'mismatch')", Actor::Cli)
        .unwrap();
    e.set("J2", "= {D2} + {E2}", Actor::Cli).unwrap();
    e.set("K2", "= sum({D2:E2})", Actor::Cli).unwrap();
    // Nothing has run: the formulas wait, + included, and nothing is an error.
    for name in ["F2", "G2", "J2"] {
        assert_eq!(e.cell(name).unwrap().state, CellState::Stale, "{name}");
    }
    // A function over a range adds what's there, as a progress count does.
    assert_eq!(value(&e, "K2"), "0");
    e.set("H2", "= {A9} * 2", Actor::Cli).unwrap();
    e.set("A9", "abc", Actor::Cli).unwrap();
    assert!(
        matches!(e.cell("H2").unwrap().state, CellState::Error(_)),
        "a value that isn't a number is still an error"
    );
    e.trigger("D2", Actor::Cli).unwrap();
    e.trigger("E2", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "F2"), "0");
    assert_eq!(value(&e, "G2"), "ties");
    assert_eq!(value(&e, "J2"), "14");
    assert_eq!(value(&e, "K2"), "14");
    // An input whose run failed with no answer is the formula's error too.
    let (_d, mut e) = engine_with_agents("[agents]\nbroken = \"exit 3\"\n");
    e.set("D2", "@broken('a figure')", Actor::Cli).unwrap();
    e.set("F2", "= {D2} * 2", Actor::Cli).unwrap();
    e.trigger("D2", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert!(
        matches!(&e.cell("F2").unwrap().state, CellState::Error(m) if m.contains("its run failed")),
        "{:?}",
        e.cell("F2").unwrap().state
    );
}

#[test]
fn a_flagged_answer_is_rerun_knowing_why() {
    let (_d, mut e) = engine();
    e.set("A2", "contracts/volcon.md", Actor::Cli).unwrap();
    e.set(
        "B2",
        "@claude('Which law governs? Document: {A2}')",
        Actor::Cli,
    )
    .unwrap();
    // Its agent answered.
    e.set("B2", "Singapore", Actor::Agent("B2".into())).unwrap();
    assert_eq!(value(&e, "B2"), "Singapore");
    e.set_mark(
        "B2",
        Some(Mark {
            kind: crate::model::MarkKind::Flagged,
            note: Some("Section 18 says Texas".into()),
            by: Actor::Human,
            at: 0,
        }),
    )
    .unwrap();
    let source = e.cell("B2").unwrap().source.clone().unwrap();
    let call = agent::parse(def_body(&source)).unwrap();
    let task = e.agent_task("B2", &call, false);
    assert!(
        task.contains("A reviewer flagged the previous answer, \"Singapore\", saying: \"Section 18 says Texas\". Take the note as the reviewer's guidance on what the question means, look again, and answer."),
        "{task}"
    );
    // Unflagged, the next run is asked plainly.
    e.set_mark("B2", None).unwrap();
    assert!(!e.agent_task("B2", &call, false).contains("flagged"));
}

#[test]
fn a_question_from_a_run_whose_process_died_is_taken_down() {
    let dir = tempfile::tempdir().unwrap();
    {
        let mut e = Engine::open(dir.path()).unwrap();
        e.set("B2", "@claude('Read the file')", Actor::Cli).unwrap();
        // The run asks to read a file, then its process is killed.
        let mut cell = e.cell("B2").unwrap().clone();
        cell.state = CellState::Computing;
        cell.decision = Some(Decision {
            question: "Allow Read?".into(),
            options: vec![],
            allow_freetext: true,
            recommended: None,
            asker: Actor::Agent("B2's agent".into()),
            posed_at: 0,
            held: None,
            from_run: true,
            answerable_by: None,
        });
        e.store.update(&cell).unwrap();
        e.shutdown();
    }
    std::fs::create_dir_all(dir.path().join(".recalc/running")).unwrap();
    std::fs::write(dir.path().join(".recalc/running/B2"), "999999").unwrap();
    let e = Engine::open(dir.path()).unwrap();
    let cell = e.cell("B2").unwrap();
    assert_eq!(cell.state, CellState::Stale);
    assert!(cell.decision.is_none(), "no one is left to read the answer");
}

#[test]
fn an_agent_may_read_the_folder_of_a_document_outside_the_board() {
    let (dir, mut e) = engine();
    // A document grid over a folder picked elsewhere: absolute paths.
    let elsewhere = tempfile::tempdir().unwrap();
    let doc = elsewhere.path().join("acme-supply.md");
    std::fs::write(&doc, "Governed by the laws of Delaware.").unwrap();
    std::fs::create_dir_all(dir.path().join("docs")).unwrap();
    std::fs::write(dir.path().join("docs/inside.md"), "x").unwrap();
    e.set("A2", &doc.to_string_lossy(), Actor::Cli).unwrap();
    e.set("A3", "docs/inside.md", Actor::Cli).unwrap();
    e.set("A4", "Delaware, New York", Actor::Cli).unwrap();
    for (cell, input) in [("B2", "A2"), ("B3", "A3"), ("B4", "A4")] {
        e.set(
            cell,
            &format!("@claude('Governing law? Document: {{{input}}}')"),
            Actor::Cli,
        )
        .unwrap();
    }
    let folder = elsewhere.path().canonicalize().unwrap();
    let flag = format!("--add-dir '{}'", folder.display());
    let b2 = e
        .agent_command("B2", e.cell("B2").unwrap().source.as_deref().unwrap())
        .unwrap();
    assert!(b2.contains(&flag), "its document's folder: {b2}");
    // Inside the board, or not a file at all: nothing added.
    for cell in ["B3", "B4"] {
        let cmd = e
            .agent_command(cell, e.cell(cell).unwrap().source.as_deref().unwrap())
            .unwrap();
        assert!(!cmd.contains("--add-dir"), "{cell}: {cmd}");
    }
    // Resuming the conversation keeps the access.
    e.set_session_id("B2", Some("s-1".into())).unwrap();
    assert!(e.resume_info("B2").unwrap().0.contains(&flag));
}

#[tokio::test]
async fn a_cell_read_halfway_through_a_write_never_crashes_the_engine() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = Engine::open(dir.path()).unwrap();
    e.set("A1", "1", Actor::Cli).unwrap();
    e.set("C1", "= {A1} + 1", Actor::Cli).unwrap();
    e.set("C2", "$ echo {A1}", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    // Another engine turning C1 and C2 into values deletes their formulas
    // before it rewrites their meta. An engine reading in between saw a
    // formula cell with no formula, and panicked recomputing it.
    std::fs::remove_file(dir.path().join(".recalc/defs/C1")).unwrap();
    std::fs::remove_file(dir.path().join(".recalc/defs/C2")).unwrap();
    let mut other = Engine::open(dir.path()).unwrap();
    other.set("A1", "5", Actor::Cli).unwrap();
    other.drain().await.unwrap();
    // A cell with no formula on disk is a value, whatever its meta says.
    for name in ["C1", "C2"] {
        let cell = other.cell(name).unwrap();
        assert_eq!(
            (cell.kind, cell.source.as_deref()),
            (CellKind::Literal, None),
            "{name}"
        );
    }
    // And a formula written to it later computes as usual.
    other.set("C1", "= {A1} * 3", Actor::Cli).unwrap();
    assert_eq!(value(&other, "C1"), "15");
}

#[tokio::test]
async fn passive_engine_never_runs_commands_reactively() {
    let dir = tempfile::tempdir().unwrap();
    let _active = Engine::open(dir.path()).unwrap(); // holds the election
    let mut passive = Engine::open(dir.path()).unwrap();
    assert!(!passive.active);
    passive.set("n", "1", Actor::Cli).unwrap();
    passive.set("echo", "$ echo {n}", Actor::Cli).unwrap();
    passive.drain().await.unwrap();
    // No local run: the active engine owns reactive execution.
    assert_eq!(value(&passive, "echo"), "");
    assert_eq!(passive.cells.get("echo").unwrap().state, CellState::Stale);
    // …but an explicit trigger always runs, wherever it's issued.
    passive.trigger("echo", Actor::Cli).unwrap();
    passive.drain().await.unwrap();
    assert_eq!(value(&passive, "echo"), "1");
}

#[test]
fn election_passes_when_owner_drops() {
    let dir = tempfile::tempdir().unwrap();
    let first = Engine::open(dir.path()).unwrap();
    assert!(first.active);
    drop(first);
    let second = Engine::open(dir.path()).unwrap();
    assert!(second.active);
}

#[tokio::test]
async fn passive_engine_takes_over_when_active_exits() {
    let dir = tempfile::tempdir().unwrap();
    let active = Engine::open(dir.path()).unwrap();
    let mut passive = Engine::open(dir.path()).unwrap();
    let mut watch = passive.store.watch().unwrap();
    passive.set("n", "1", Actor::Cli).unwrap();
    passive.set("echo", "$ echo {n}", Actor::Cli).unwrap();
    assert!(!passive.active);
    drop(active);
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
    passive.pump(&mut watch).unwrap();
    assert!(passive.active);
    // The takeover runs what passivity left stale.
    passive.drain().await.unwrap();
    assert_eq!(value(&passive, "echo"), "1");
}

#[tokio::test]
async fn repeated_recompute_builds_history() {
    let (_d, mut e) = engine();
    for n in ["3", "2", "0"] {
        e.set("n", n, Actor::Cli).unwrap();
        e.set("failed", &format!("$ echo {n}"), Actor::Cli).unwrap();
        e.drain().await.unwrap();
    }
    let history = e.history("failed", 10).unwrap();
    let values: Vec<&str> = history.iter().map(|(_, v)| v.as_str()).collect();
    assert_eq!(values, ["3", "2", "0"]);
    // Unchanged recompute appends nothing.
    e.set("failed", "$ echo 0 # rerun", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert_eq!(e.history("failed", 10).unwrap().len(), 3);
    // Series tracking persists across a literal overwrite.
    e.set_series("failed", true).unwrap();
    e.set("failed", "1", Actor::Cli).unwrap();
    assert!(e.cells.get("failed").unwrap().series);
}

#[test]
fn multiline_history_round_trips() {
    let (_d, mut e) = engine();
    e.set("log", "a\tb\nc\\d", Actor::Cli).unwrap();
    e.set("log", "second", Actor::Cli).unwrap();
    let history = e.history("log", 10).unwrap();
    assert_eq!(history[0].1, "a\tb\nc\\d");
    assert_eq!(history[1].1, "second");
}

#[test]
fn shift_refs_rewrites_relatively() {
    // Plain refs, ranges, and the suffix forms all shift.
    assert_eq!(shift_refs("= {A1} + {B2}", 0, 1), "= {A2} + {B3}");
    assert_eq!(shift_refs("= sum({A1:A10})", 1, 0), "= sum({B1:B10})");
    assert_eq!(
        shift_refs("$ wc -l {A2:file} {A2.code}", 0, 2),
        "$ wc -l {A4:file} {A4.code}"
    );
    // Named cells are absolute; shell syntax and non-refs pass through.
    assert_eq!(shift_refs("= {total} + {A1}", 0, 3), "= {total} + {A4}");
    assert_eq!(
        shift_refs("$ echo ${HOME} {raw:file} 'awk {print $1}'", 0, 1),
        "$ echo ${HOME} {raw:file} 'awk {print $1}'"
    );
    assert_eq!(shift_refs("echo {unclosed", 0, 1), "echo {unclosed");
}

#[tokio::test]
async fn fill_survives_a_cycle_in_one_target() {
    let (_d, mut e) = engine();
    e.set("D2", "= {B2}", Actor::Cli).unwrap();
    e.set("B1", "= {D1}", Actor::Cli).unwrap();
    // B2 would become `= {D2}`, a cycle through D2. That cell shows the
    // error; B3 still fills, and only real changes reach the undo pairs.
    let changed = e.fill("B1", "B3", Fill::Down, Actor::Human).unwrap();
    assert!(matches!(e.cells["B2"].state, CellState::Error(_)));
    assert_eq!(e.cells["B3"].source.as_deref(), Some("= {D3}"));
    assert_eq!(changed.len(), 1);
    assert_eq!(changed[0].name, "B3");
}

#[tokio::test]
async fn fill_down_shifts_and_computes() {
    let (_d, mut e) = engine();
    for (name, v) in [("A1", "1"), ("A2", "2"), ("A3", "3")] {
        e.set(name, v, Actor::Cli).unwrap();
    }
    e.set("B1", "= {A1} * 2", Actor::Cli).unwrap();
    let changed = e.fill("B1", "B3", Fill::Down, Actor::Human).unwrap();
    assert_eq!(changed.len(), 2);
    assert_eq!(
        e.cells["B2"].source.as_deref(),
        Some("= {A2} * 2"),
        "ref should shift with the row"
    );
    assert_eq!(value(&e, "B2"), "4");
    assert_eq!(value(&e, "B3"), "6");
    assert_eq!((changed[0].name.as_str(), changed[0].content()), ("B2", ""));
}

/// `=B2*C2`, typed as in Excel, follows a fill, a paste, and rows coming and
/// going, exactly as `={B2}*{C2}` does.
#[tokio::test]
async fn references_without_braces_move_like_braced_ones() {
    let (_d, mut e) = engine();
    for (row, (price, qty)) in [("250", "2"), ("100", "4"), ("40", "10")]
        .iter()
        .enumerate()
    {
        e.set(&format!("B{}", row + 2), price, Actor::Human)
            .unwrap();
        e.set(&format!("C{}", row + 2), qty, Actor::Human).unwrap();
    }
    e.set("rate", "2", Actor::Human).unwrap();
    e.set("D2", "=B2*C2", Actor::Human).unwrap();
    e.set("E2", "={B2}*{C2}", Actor::Human).unwrap();
    // Anchors, a sheet, a string that looks like a cell, a function, a name.
    let mixed = "=if(B2 > 1, round(Sheet1!$C2 * rate, 0), 'B2 is low')";
    e.set("F2", mixed, Actor::Human).unwrap();
    for col in ["D", "E", "F"] {
        e.fill(
            &format!("{col}2"),
            &format!("{col}4"),
            Fill::Down,
            Actor::Human,
        )
        .unwrap();
    }
    for col in ["D", "E"] {
        assert_eq!(
            [2, 3, 4].map(|r| value(&e, &format!("{col}{r}"))),
            ["500", "400", "400"],
            "column {col}"
        );
    }
    assert_eq!(
        e.cells["F4"].source.as_deref(),
        Some("=if(B4 > 1, round(Sheet1!$C4 * rate, 0), 'B2 is low')")
    );
    assert_eq!(value(&e, "F4"), "20");

    // A row above: the formula follows its cells, and keeps following them.
    e.insert(None, Axis::Rows, 2, 1, Actor::Human).unwrap();
    assert_eq!(e.cells["D4"].source.as_deref(), Some("=B4*C4"));
    e.set("B4", "110", Actor::Human).unwrap();
    assert_eq!(value(&e, "D4"), "440");
    // A deleted cell is said to be gone, not read from its neighbour.
    e.delete(None, Axis::Cols, 3, 1, Actor::Human).unwrap();
    assert_eq!(e.cells["C4"].source.as_deref(), Some("=B4*#REF!"));
    assert!(
        matches!(&e.cells["C4"].state, CellState::Error(m) if m.contains("deleted")),
        "{:?}",
        e.cells["C4"].state
    );

    // Copy and paste shifts it too.
    e.paste_sources("H8", "H4", &[vec![Some("=B4+1".into())]], Actor::Human)
        .unwrap();
    assert_eq!(e.cells["H8"].source.as_deref(), Some("=B8+1"));
}

/// Only a formula has bare references: a command's or a prompt's words are
/// words, and a formula that doesn't parse moves whole or not at all.
#[test]
fn bare_words_move_only_in_formulas() {
    for (src, down_one) in [
        ("=B2+B$2+$B2+$B$2", "=B3+B$2+$B3+$B$2"),
        ("= 'My Notes'!A2 & \"A2\"", "= 'My Notes'!A3 & \"A2\""),
        ("=SUM(B2:B4)", "=SUM(B3:B5)"),
        ("=IF(B2=250, C2, 0)", "=IF(B3=250, C3, 0)"),
        (
            "=total + FY1 (B2) + b2 + _B2",
            "=total + FY1 (B3) + b2 + _B2",
        ),
        ("={B2.nope} + {#REF!} + B2", "={B2.nope} + {#REF!} + B3"),
        ("=B2 & \"é B2", "=B3 & \"é B2"),
        ("=é + B2", "=é + B3"),
        ("$ awk B2 {A2}", "$ awk B2 {A3}"),
        (
            "@claude('compare B2 with {A2}')",
            "@claude('compare B2 with {A3}')",
        ),
    ] {
        assert_eq!(shift_refs(src, 0, 1), down_one, "{src}");
    }
}

#[tokio::test]
async fn fill_right_shifts_ranges_and_named_refs_stay() {
    let (_d, mut e) = engine();
    e.set("A1", "1", Actor::Cli).unwrap();
    e.set("B1", "10", Actor::Cli).unwrap();
    e.set("total", "5", Actor::Cli).unwrap();
    e.set("A3", "= sum({A1:A2}) + {total}", Actor::Cli).unwrap();
    e.fill("A3", "B3", Fill::Right, Actor::Human).unwrap();
    assert_eq!(
        e.cells["B3"].source.as_deref(),
        Some("= sum({B1:B2}) + {total}")
    );
    assert_eq!(value(&e, "B3"), "15");
}

#[tokio::test]
async fn fill_single_row_copies_from_above() {
    let (_d, mut e) = engine();
    e.set("B1", "= 1 + 1", Actor::Cli).unwrap();
    e.fill("B2", "B2", Fill::Down, Actor::Human).unwrap();
    assert_eq!(e.cells["B2"].source.as_deref(), Some("= 1 + 1"));
    // Row 1 has nothing above it.
    assert!(e.fill("C1", "C1", Fill::Down, Actor::Human).is_err());
    // A lane with no source cell is skipped, not an error.
    let changed = e.fill("Z1", "Z3", Fill::Down, Actor::Human).unwrap();
    assert!(changed.is_empty());
}

#[tokio::test]
async fn fill_copies_literals_verbatim_and_actions_stay_stale() {
    let (_d, mut e) = engine();
    // A literal that merely looks like a ref is not rewritten.
    e.set("A1", "see {A1}", Actor::Cli).unwrap();
    e.fill("A1", "A2", Fill::Down, Actor::Human).unwrap();
    assert_eq!(value(&e, "A2"), "see {A1}");

    e.set("B1", "! echo {A1}", Actor::Cli).unwrap();
    e.fill("B1", "B2", Fill::Down, Actor::Human).unwrap();
    let b2 = &e.cells["B2"];
    assert_eq!(b2.source.as_deref(), Some("! echo {A2}"));
    assert_eq!(b2.state, CellState::Stale, "filled actions must not run");
    e.drain().await.unwrap();
    assert_eq!(value(&e, "B2"), "");
}

#[test]
fn fill_rejects_non_a1_corners() {
    let (_d, mut e) = engine();
    assert!(e.fill("total", "B3", Fill::Down, Actor::Human).is_err());
}

#[tokio::test]
async fn file_ref_resolves_to_absolute_path_and_registers_no_cell_dep() {
    let (d, mut e) = engine();
    std::fs::write(d.path().join("notes.txt"), "hello\n").unwrap();
    e.set("n", "$ cat {file:notes.txt}", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "n"), "hello");
    assert!(
        e.cells["n"].deps.is_empty(),
        "a repo file is not a cell dep"
    );
    let info = e.console_info("n").unwrap();
    assert!(
        info.command.contains("notes.txt") && info.command.starts_with("cat '/"),
        "expected an absolute quoted path, got {:?}",
        info.command
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn file_ref_reruns_when_the_file_changes() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("notes.txt"), "one\n").unwrap();
    let mut e = Engine::open(dir.path()).unwrap();
    let mut watch = e.store.watch().unwrap();
    e.set("n", "$ cat {file:notes.txt}", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "n"), "one");

    e.pump(&mut watch).unwrap(); // repo watcher exists before the edit
    std::fs::write(dir.path().join("notes.txt"), "two\n").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while value(&e, "n") != "two" {
        assert!(
            std::time::Instant::now() < deadline,
            "stuck at {:?}",
            value(&e, "n")
        );
        e.pump(&mut watch).unwrap();
        e.drain().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn glob_ref_lists_matches_and_sees_new_files() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/a.txt"), "").unwrap();
    std::fs::write(dir.path().join("src/skip.log"), "").unwrap();
    let mut e = Engine::open(dir.path()).unwrap();
    let mut watch = e.store.watch().unwrap();
    e.set("files", "$ echo {glob:src/*.txt}", Actor::Cli)
        .unwrap();
    e.drain().await.unwrap();
    let v = value(&e, "files");
    assert!(v.contains("src/a.txt") && !v.contains("skip.log"), "{v}");

    // A new matching file re-runs the cell and appears in the list.
    e.pump(&mut watch).unwrap();
    std::fs::write(dir.path().join("src/b.txt"), "").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !value(&e, "files").contains("src/b.txt") {
        assert!(std::time::Instant::now() < deadline, "never saw b.txt");
        e.pump(&mut watch).unwrap();
        e.drain().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    // Sorted: a before b.
    let v = value(&e, "files");
    assert!(v.find("a.txt").unwrap() < v.find("b.txt").unwrap());
}

#[tokio::test]
async fn glob_ref_matches_a_literal_path_and_quotes_spaces() {
    let (d, mut e) = engine();
    std::fs::write(d.path().join("my notes.txt"), "spaced\n").unwrap();
    e.set("lit", "$ cat {glob:my notes.txt}", Actor::Cli)
        .unwrap();
    e.set("f", "$ cat {file:my notes.txt}", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "lit"), "spaced");
    assert_eq!(value(&e, "f"), "spaced");
}

#[tokio::test]
async fn repo_refs_outside_the_board_are_errors() {
    let (_d, mut e) = engine();
    for src in [
        "$ cat {file:/etc/passwd}",
        "$ cat {file:../secrets}",
        "$ ls {glob:/**}",
    ] {
        e.set("x", src, Actor::Cli).unwrap();
        assert!(
            matches!(&e.cells["x"].state, CellState::Error(m) if m.contains("board directory")),
            "{src} should be an install error, got {:?}",
            e.cells["x"].state
        );
        assert!(e.trigger("x", Actor::Cli).is_err());
        // The error must be on disk too, or the stale meta `set_def` wrote comes
        // back over it in a mirroring process.
        assert!(
            matches!(&e.store.get("x").unwrap().unwrap().state, CellState::Error(m) if m.contains("board directory")),
            "{src}: the install error is persisted"
        );
        // And the recompute wave after the install must not lose it.
        e.drain().await.unwrap();
        assert!(
            matches!(&e.cells["x"].state, CellState::Error(m) if m.contains("board directory")),
            "{src} should still show its error after the wave, got {:?}",
            e.cells["x"].state
        );
    }
}

/// A run a passive engine queued and then left behind is adopted by the
/// active engine, not marked stale.
#[tokio::test]
async fn a_run_queued_by_a_departed_process_is_adopted_by_the_active_engine() {
    let tools = tempfile::tempdir().unwrap();
    let claude = tools.path().join("claude");
    std::fs::write(
        &claude,
        "#!/bin/sh\nread -r line\nsleep 0.3\necho '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"ran\",\"session_id\":\"s\",\"total_cost_usd\":0.01,\"num_turns\":1}'\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (d, mut active) = engine_with_agents(&format!(
        "max_agents = 1\n[paths]\nclaude = \"{}\"\n",
        claude.display()
    ));
    assert!(active.active);
    let mut passive = Engine::open(d.path()).unwrap();
    assert!(!passive.active, "the second engine on the board is passive");
    passive.set("x", "@claude('one')", Actor::Cli).unwrap();
    passive.set("y", "@claude('two')", Actor::Cli).unwrap();
    // The window has seen the cells before they run, as it would.
    active.reconcile("x").unwrap();
    active.reconcile("y").unwrap();
    passive.trigger("x", Actor::Cli).unwrap();
    passive.trigger("y", Actor::Cli).unwrap();
    assert_eq!(
        passive.cells["y"].state,
        CellState::Queued,
        "one slot: y waits"
    );
    passive.shutdown();
    assert_eq!(
        passive.cells["y"].state,
        CellState::Queued,
        "shutdown leaves a queued run queued"
    );
    // Its owner is gone: the marker names a pid that no longer exists.
    std::fs::write(d.path().join(".recalc/running/y"), "999999").unwrap();
    active.reconcile("x").unwrap();
    active.reconcile("y").unwrap();
    assert_eq!(
        active.cells["y"].state,
        CellState::Queued,
        "the window mirrors the queued state"
    );
    active.reset_orphaned_runs().unwrap();
    assert!(
        active.agent_queue.iter().any(|n| n == "y")
            || active.cells["y"].state == CellState::Computing,
        "y is queued here now: {:?}",
        active.cells["y"].state
    );
    active.drain().await.unwrap();
    assert_eq!(value(&active, "y"), "ran");
    assert_eq!(active.cells["y"].state, CellState::Ok);
}

#[tokio::test]
async fn action_file_ref_resolves_but_never_watches() {
    let (d, mut e) = engine();
    std::fs::write(d.path().join("in.txt"), "payload\n").unwrap();
    let mut watch = e.store.watch().unwrap();
    e.set("act", "! cat {file:in.txt}", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert_eq!(e.cells["act"].state, CellState::Stale);
    e.pump(&mut watch).unwrap();
    assert!(e.repo_watch.is_none(), "only $ cells register repo watches");
    e.trigger("act", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "act"), "payload");
}

#[tokio::test(flavor = "multi_thread")]
async fn explicit_git_watch_reruns_but_broad_globs_ignore_git() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".git")).unwrap();
    std::fs::write(dir.path().join(".git/HEAD"), "ref: main\n").unwrap();
    let mut e = Engine::open(dir.path()).unwrap();
    let mut watch = e.store.watch().unwrap();
    e.set("head", "$ cat .git/HEAD # watch: .git/HEAD", Actor::Cli)
        .unwrap();
    e.set("all", "$ echo scan # watch: **", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "head"), "ref: main");
    e.pump(&mut watch).unwrap();
    let all_ran_at = e.cells["all"].provenance.at;

    std::fs::write(dir.path().join(".git/HEAD"), "ref: feature\n").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while value(&e, "head") != "ref: feature" {
        assert!(
            std::time::Instant::now() < deadline,
            "git watch never fired"
        );
        e.pump(&mut watch).unwrap();
        e.drain().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    // The `**` cell saw none of it: .git only reaches explicit globs.
    assert_eq!(e.cells["all"].provenance.at, all_ran_at);
}

#[test]
fn annotation_splitting() {
    let (cmd, ann) = split_annotations("cargo test 2>&1 # watch: src/**/*.rs # cwd: sub");
    assert_eq!(cmd, "cargo test 2>&1");
    assert_eq!(ann.watch, Some("src/**/*.rs"));
    assert_eq!(ann.cwd, Some("sub"));
    assert_eq!(ann.every, None);

    // Unknown keys are ordinary shell comments and stay put.
    let (cmd, ann) = split_annotations("echo a # note: keep # every: 250");
    assert_eq!(cmd, "echo a # note: keep");
    assert_eq!(ann.every, Some("250"));

    // A colon-free comment ends the scan.
    let (cmd, ann) = split_annotations("echo x # plain comment");
    assert_eq!(cmd, "echo x # plain comment");
    assert_eq!(ann, Annotations::default());

    assert_eq!(
        split_annotations("grep -c ERROR log").0,
        "grep -c ERROR log"
    );
}

#[test]
fn glob_roots() {
    assert_eq!(glob_root("src/**/*.rs"), Path::new("src"));
    assert_eq!(glob_root("*.rs"), Path::new(""));
    assert_eq!(glob_root("Cargo.toml"), Path::new("Cargo.toml"));
}

#[tokio::test]
async fn console_shows_annotations_and_strips_them_from_the_command() {
    let (_d, mut e) = engine();
    e.set("w", "$ pwd # watch: src/**/*.rs # every: 500", Actor::Cli)
        .unwrap();
    e.drain().await.unwrap();
    let info = e.console_info("w").unwrap();
    assert_eq!(info.command, "pwd");
    assert_eq!(info.watch.as_deref(), Some("src/**/*.rs"));
    assert_eq!(info.every, Some(500));
}

#[tokio::test]
async fn annotation_refs_are_not_deps() {
    let (_d, mut e) = engine();
    e.set("A1", "x", Actor::Cli).unwrap();
    e.set("w", "$ echo {A1} # cwd: {B1}", Actor::Cli).unwrap();
    assert_eq!(e.cells.get("w").unwrap().deps, ["A1"]);
    e.drain().await.unwrap();
}

#[test]
fn watch_on_action_is_error_and_wont_trigger() {
    let (_d, mut e) = engine();
    e.set("a", "! echo hi # watch: src/**", Actor::Cli).unwrap();
    assert!(
        matches!(&e.cells.get("a").unwrap().state, CellState::Error(m) if m.contains("only $ cells")),
        "got {:?}",
        e.cells.get("a").unwrap().state
    );
    let err = e.trigger("a", Actor::Cli).unwrap_err().to_string();
    assert!(err.contains("only $ cells"), "{err}");

    // A dep change must keep the error, not flip it to "needs run".
    e.set("dep", "1", Actor::Cli).unwrap();
    e.set("b", "! echo {dep} # every: 100", Actor::Cli).unwrap();
    e.set("dep", "2", Actor::Cli).unwrap();
    assert!(matches!(
        e.cells.get("b").unwrap().state,
        CellState::Error(_)
    ));
}

#[test]
fn malformed_watch_annotations_are_errors() {
    let (_d, mut e) = engine();
    e.set("t", "$ echo hi # every: soon", Actor::Cli).unwrap();
    assert!(matches!(&e.cells.get("t").unwrap().state, CellState::Error(m) if m.contains("every")),);
    e.set("g", "$ echo hi # watch: src/[", Actor::Cli).unwrap();
    assert!(matches!(&e.cells.get("g").unwrap().state, CellState::Error(m) if m.contains("watch")),);
    e.set("abs", "$ echo hi # watch: /var/log/*.log", Actor::Cli)
        .unwrap();
    assert!(
        matches!(&e.cells.get("abs").unwrap().state, CellState::Error(m) if m.contains("relative")),
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn watch_annotation_reruns_on_matching_file_change() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/data.txt"), "one\n").unwrap();
    let mut e = Engine::open(dir.path()).unwrap();
    let mut watch = e.store.watch().unwrap();
    e.set("data", "$ cat src/data.txt # watch: src/*.txt", Actor::Cli)
        .unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "data"), "one");

    // One pump so the repo watcher exists before the file changes.
    e.pump(&mut watch).unwrap();
    std::fs::write(dir.path().join("src/data.txt"), "two\n").unwrap();

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while value(&e, "data") != "two" {
        assert!(
            std::time::Instant::now() < deadline,
            "stuck at {:?}",
            value(&e, "data")
        );
        e.pump(&mut watch).unwrap();
        e.drain().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

/// A watched file can be one that appears later, in a hidden folder: the S-corp
/// demo's Form map waits for `.venv/ready`, which its Setup action writes.
#[tokio::test(flavor = "multi_thread")]
async fn watch_reruns_when_a_file_appears_in_a_hidden_folder() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = Engine::open(dir.path()).unwrap();
    let mut watch = e.store.watch().unwrap();
    e.set(
        "ready",
        "$ test -f .venv/ready && echo yes || echo no # watch: .venv/ready",
        Actor::Cli,
    )
    .unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "ready"), "no");

    e.pump(&mut watch).unwrap();
    std::fs::create_dir(dir.path().join(".venv")).unwrap();
    std::fs::write(dir.path().join(".venv/ready"), "").unwrap();

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while value(&e, "ready") != "yes" {
        assert!(std::time::Instant::now() < deadline, "never re-ran");
        e.pump(&mut watch).unwrap();
        e.drain().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_board_reopened_on_changed_code_reruns_its_watched_checks() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/data.txt"), "one\n").unwrap();
    std::fs::write(dir.path().join("src/other.txt"), "x\n").unwrap();
    {
        let mut e = Engine::open(dir.path()).unwrap();
        e.set(
            "data",
            "$ cat src/data.txt # watch: src/data.txt",
            Actor::Cli,
        )
        .unwrap();
        e.set("calm", "$ date +%s%N # watch: src/other.txt", Actor::Cli)
            .unwrap();
        e.drain().await.unwrap();
        assert_eq!(value(&e, "data"), "one");
    }
    // Nothing watching: the code changes (an editor, a git pull).
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(dir.path().join("src/data.txt"), "two\n").unwrap();

    let mut e = Engine::open(dir.path()).unwrap();
    let calm = value(&e, "calm");
    let mut watch = e.store.watch().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while value(&e, "data") != "two" {
        assert!(
            std::time::Instant::now() < deadline,
            "reopened showing {:?}",
            value(&e, "data")
        );
        e.pump(&mut watch).unwrap();
        e.drain().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    // A check whose files didn't change isn't run again.
    assert_eq!(value(&e, "calm"), calm);
}

#[tokio::test(flavor = "multi_thread")]
async fn watch_ignores_non_matching_paths() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("src")).unwrap();
    let mut e = Engine::open(dir.path()).unwrap();
    let mut watch = e.store.watch().unwrap();
    e.set("n", "$ echo ran # watch: src/*.txt", Actor::Cli)
        .unwrap();
    e.drain().await.unwrap();
    e.pump(&mut watch).unwrap();
    let ran_at = e.cells["n"].provenance.at;

    std::fs::write(dir.path().join("src/other.log"), "x\n").unwrap();
    for _ in 0..10 {
        e.pump(&mut watch).unwrap();
        e.drain().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(
        e.cells["n"].provenance.at, ran_at,
        "non-matching path ran the cell"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn every_annotation_reruns_on_interval() {
    let (_d, mut e) = engine();
    let mut watch = e.store.watch().unwrap();
    e.set("tick", "$ date +%s # every: 30", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    let first = value(&e, "tick");
    assert!(!first.is_empty());

    // date has 1s resolution, so a re-run shows within ~1s of ticking.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while value(&e, "tick") == first {
        assert!(std::time::Instant::now() < deadline, "never re-ran");
        e.pump(&mut watch).unwrap();
        e.drain().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn quarantined_watched_cell_never_auto_runs() {
    let (_d, mut e) = engine();
    let mut watch = e.store.watch().unwrap();
    e.set("bad", "$ rm -rf junk # every: 20", Actor::Cli)
        .unwrap();
    e.drain().await.unwrap();
    for _ in 0..8 {
        e.pump(&mut watch).unwrap();
        e.drain().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(e.cells.get("bad").unwrap().state, CellState::Quarantined);
    assert_eq!(value(&e, "bad"), "");
}

#[tokio::test(flavor = "multi_thread")]
async fn passive_engine_never_watches() {
    let dir = tempfile::tempdir().unwrap();
    let _active = Engine::open(dir.path()).unwrap(); // holds the election
    let mut passive = Engine::open(dir.path()).unwrap();
    assert!(!passive.active);
    let mut watch = passive.store.watch().unwrap();
    passive
        .set("t", "$ echo hi # watch: src/** # every: 20", Actor::Cli)
        .unwrap();
    for _ in 0..8 {
        passive.pump(&mut watch).unwrap();
        passive.drain().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(passive.repo_watch.is_none());
    assert_eq!(passive.cells.get("t").unwrap().state, CellState::Stale);
    assert_eq!(value(&passive, "t"), "");
}

#[test]
fn trigger_rejects_non_commands() {
    let (_d, mut e) = engine();
    e.set("x", "42", Actor::Cli).unwrap();
    assert!(e.trigger("x", Actor::Cli).is_err());
    assert!(e.trigger("ghost", Actor::Cli).is_err());
}

#[test]
fn action_cells_register_deps_and_go_stale() {
    let (_d, mut e) = engine();
    e.set("errors", "0", Actor::Cli).unwrap();
    e.set("commit", "! git commit -am {errors}", Actor::Cli)
        .unwrap();
    assert_eq!(e.cells.get("commit").unwrap().deps, ["errors"]);
    assert_eq!(e.cells.get("commit").unwrap().state, CellState::Stale);
    // Dirtying an action never runs it.
    e.set("errors", "1", Actor::Cli).unwrap();
    assert_eq!(e.cells.get("commit").unwrap().state, CellState::Stale);
    assert_eq!(e.cells.get("commit").unwrap().value, "");
}

#[test]
fn literal_overwrite_of_expr_recomputes_dependents() {
    let (_d, mut e) = engine();
    e.set("a", "1", Actor::Cli).unwrap();
    e.set("b", "= {a}", Actor::Cli).unwrap();
    e.set("c", "= {b} + 1", Actor::Cli).unwrap();
    e.set("b", "41", Actor::Cli).unwrap(); // pin b to a literal
    assert_eq!(value(&e, "c"), "42");
    assert_eq!(e.cells.get("b").unwrap().kind, CellKind::Literal);
}

#[tokio::test]
async fn agent_runs_queue_under_max_agents() {
    let (_d, mut e) = engine_with_agents(
        "max_agents = 1\n[agents]\nslow = \"sleep 0.2 && echo ran: {task} | head -1\"\n",
    );
    e.set("a", "@slow('one')", Actor::Cli).unwrap();
    e.set("b", "@slow('two')", Actor::Cli).unwrap();
    e.trigger("a", Actor::Human).unwrap();
    e.trigger("b", Actor::Human).unwrap();
    assert_eq!(e.cells["a"].state, CellState::Computing);
    assert_eq!(e.cells["b"].state, CellState::Queued);
    // Re-triggering a queued cell is refused like a running one.
    let err = e.trigger("b", Actor::Human).unwrap_err().to_string();
    assert!(err.contains("already queued"), "{err}");
    // A dep change while queued keeps it queued; the run picks up the
    // new value when its slot frees.
    e.set("b", "@slow('two {n}')", Actor::Cli).unwrap();
    assert_eq!(e.cells["b"].state, CellState::Stale, "a rewrite un-queues");
    e.trigger("b", Actor::Human).unwrap();
    e.set("n", "3", Actor::Cli).unwrap();
    assert_eq!(e.cells["b"].state, CellState::Queued);
    e.drain().await.unwrap();
    assert_eq!(value(&e, "a"), "ran: one");
    assert_eq!(value(&e, "b"), "ran: two 3");
    assert_eq!(e.agents_running, 0);
    assert!(e.agent_queue.is_empty());
}

/// A `claude` on [paths] that replays a recorded stream-json session,
/// reading a line of stdin at each permission request.
fn fake_streaming_claude(dir: &std::path::Path, recording: &str) -> std::path::PathBuf {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/agents/claude-2.1.280")
        .join(recording);
    let script = dir.join("claude");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nread -r line\nwhile IFS= read -r ev <&3; do\n  printf '%s\\n' \"$ev\"\n  case \"$ev\" in *'\"control_request\"'*) read -r line; echo \"$line\" > {answer};; esac\ndone 3< {src}\n",
            answer = dir.join("answer.json").display(),
            src = src.display()
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    script
}

#[tokio::test]
async fn a_running_agents_question_lands_on_its_cell_and_the_answer_goes_back() {
    let tools = tempfile::tempdir().unwrap();
    let claude = fake_streaming_claude(tools.path(), "stream-permission-allowed.jsonl");
    let (_d, mut e) = engine_with_agents(&format!("[paths]\nclaude = \"{}\"\n", claude.display()));
    e.set("B2", "@claude('make a dir')", Actor::Cli).unwrap();
    e.trigger("B2", Actor::Human).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while e.cells["B2"].decision.is_none() {
        assert!(std::time::Instant::now() < deadline, "no question arrived");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        while let Ok((name, gen, ev)) = e.stream_rx.try_recv() {
            e.stream_event(name, gen, ev).unwrap();
        }
    }
    let cell = &e.cells["B2"];
    assert_eq!(cell.state, CellState::Computing, "the run is still going");
    assert_eq!(cell.activity.as_deref(), Some("Bash: mkdir probe-dir"));
    let d = cell.decision.as_ref().unwrap();
    assert!(d.question.contains("Bash: mkdir probe-dir"));
    assert_eq!(
        d.asker,
        Actor::Agent("B2's agent".into()),
        "not the id its MCP writes as"
    );
    e.resolve_decision("B2", Choice::Index(0), Actor::Human)
        .unwrap();
    assert!(e.cells["B2"].decision.is_none());
    e.drain().await.unwrap();
    assert_eq!(value(&e, "B2"), "done");
    assert!(e.cells["B2"].activity.is_none());
    let sent = std::fs::read_to_string(tools.path().join("answer.json")).unwrap();
    assert!(sent.contains("\"behavior\":\"allow\""), "{sent}");
}

#[tokio::test]
async fn an_answer_given_in_another_process_reaches_the_run() {
    let tools = tempfile::tempdir().unwrap();
    let claude = fake_streaming_claude(tools.path(), "stream-permission-allowed.jsonl");
    let (dir, mut e) = engine_with_agents(&format!("[paths]\nclaude = \"{}\"\n", claude.display()));
    e.set("B2", "@claude('make a dir')", Actor::Cli).unwrap();
    // The run starts in this engine, as it would in a driver's `recalc mcp`.
    e.trigger("B2", Actor::Human).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while e.cells["B2"].decision.is_none() {
        assert!(std::time::Instant::now() < deadline, "no question arrived");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        while let Ok((name, gen, ev)) = e.stream_rx.try_recv() {
            e.stream_event(name, gen, ev).unwrap();
        }
    }
    // The window is another engine on the same board.
    let mut window = Engine::open(dir.path()).unwrap();
    assert!(window.cells["B2"].decision.as_ref().unwrap().from_run);
    window
        .resolve_decision("B2", Choice::Index(0), Actor::Human)
        .unwrap();
    assert!(window.cells["B2"].decision.is_none());
    assert_ne!(
        value(&window, "B2"),
        "Allow once",
        "an answer to a run is not the cell's value"
    );
    assert!(e.collect_answers().unwrap());
    e.drain().await.unwrap();
    assert_eq!(value(&e, "B2"), "done");
    let sent = std::fs::read_to_string(tools.path().join("answer.json")).unwrap();
    assert!(sent.contains("\"behavior\":\"allow\""), "{sent}");
}

#[tokio::test]
async fn a_run_waiting_on_a_person_frees_its_slot() {
    let tools = tempfile::tempdir().unwrap();
    let claude = fake_streaming_claude(tools.path(), "stream-ask.jsonl");
    let (_d, mut e) = engine_with_agents(&format!(
        "max_agents = 1\n[paths]\nclaude = \"{}\"\n[agents]\nfine = \"echo ok\"\n",
        claude.display()
    ));
    e.set("B2", "@claude('ask me')", Actor::Cli).unwrap();
    e.set("B3", "@fine('go')", Actor::Cli).unwrap();
    e.trigger("B2", Actor::Human).unwrap();
    e.trigger("B3", Actor::Human).unwrap();
    assert_eq!(e.cells["B3"].state, CellState::Queued, "one slot, taken");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while e.cells["B2"].decision.is_none() {
        assert!(std::time::Instant::now() < deadline, "no question arrived");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        while let Ok((name, gen, ev)) = e.stream_rx.try_recv() {
            e.stream_event(name, gen, ev).unwrap();
        }
    }
    // B2 waits on a person; B3 runs in the slot it isn't using.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while value(&e, "B3") != "ok" {
        assert!(
            std::time::Instant::now() < deadline,
            "B3 never ran: {:?}",
            e.cells["B3"].state
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        while let Ok(done) = e.runs_rx.try_recv() {
            e.in_flight -= 1;
            e.apply_run(done).unwrap();
        }
    }
    e.stop("B2", Actor::Human).unwrap();
    e.drain().await.unwrap();
}

#[tokio::test]
async fn stopping_a_run_takes_its_question_down() {
    let tools = tempfile::tempdir().unwrap();
    let claude = fake_streaming_claude(tools.path(), "stream-ask.jsonl");
    let (_d, mut e) = engine_with_agents(&format!("[paths]\nclaude = \"{}\"\n", claude.display()));
    e.set("B2", "@claude('ask me')", Actor::Cli).unwrap();
    e.trigger("B2", Actor::Human).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while e.cells["B2"].decision.is_none() {
        assert!(std::time::Instant::now() < deadline, "no question arrived");
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        while let Ok((name, gen, ev)) = e.stream_rx.try_recv() {
            e.stream_event(name, gen, ev).unwrap();
        }
    }
    assert_eq!(
        e.cells["B2"].decision.as_ref().unwrap().question,
        "Do you prefer tea or coffee?"
    );
    e.stop("B2", Actor::Human).unwrap();
    assert!(e.cells["B2"].decision.is_none());
    assert!(e.pending_asks.is_empty());
    e.drain().await.unwrap();
}

#[tokio::test]
async fn a_rate_limit_holds_the_queue_instead_of_failing_it() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/agents/claude-2.1.280/rate-limit.synthetic.json"
    );
    // Limited on the first call, answering on the next, as an account
    // is once its limit resets.
    let (_d, mut e) = engine_with_agents(&format!(
        "max_agents = 1\n[agents]\nlimited = \"if [ -f .tried ]; then echo answered; else touch .tried; cat {fixture}; fi\"\nfine = \"echo ok\"\n"
    ));
    e.set("a", "@limited('x')", Actor::Cli).unwrap();
    e.set("b", "@fine('y')", Actor::Cli).unwrap();
    e.set("c", "@fine('z')", Actor::Cli).unwrap();
    e.trigger("a", Actor::Human).unwrap();
    e.trigger("b", Actor::Human).unwrap();
    e.drain().await.unwrap();
    // The cell that hit the limit isn't an error: it waits first in line.
    assert_eq!(
        e.cells["a"].state,
        CellState::Queued,
        "{:?}",
        e.cells["a"].state
    );
    assert_eq!(e.agent_queue.front().map(String::as_str), Some("a"));
    assert!(e.agents_paused_until().is_some());
    assert_eq!(
        e.cells["b"].state,
        CellState::Queued,
        "held, not sent into the limit"
    );
    // An agent's trigger joins the queue behind the hold…
    e.trigger("c", Actor::Agent("driver".into())).unwrap();
    assert_eq!(e.cells["c"].state, CellState::Queued);
    // …an agent can't jump the line, but a person can.
    assert!(e.trigger("c", Actor::Agent("driver".into())).is_err());
    e.trigger("c", Actor::Human).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "c"), "ok", "run by hand during the hold");
    assert!(!e.agent_queue.contains(&"c".to_string()));
    // …and when the hold runs out, the queue starts again.
    e.agents_paused_until = Some(1);
    assert!(e.lift_expired_hold().unwrap());
    e.drain().await.unwrap();
    assert_eq!(value(&e, "a"), "answered", "the limited cell ran again");
    assert_eq!(value(&e, "b"), "ok");
}

#[tokio::test]
async fn a_person_running_an_agent_lifts_the_hold() {
    let (_d, mut e) = engine_with_agents("max_agents = 1\n[agents]\nfine = \"echo ok\"\n");
    e.set("a", "@fine('x')", Actor::Cli).unwrap();
    e.agents_paused_until = Some(u64::MAX);
    e.trigger("a", Actor::Agent("driver".into())).unwrap();
    assert_eq!(e.cells["a"].state, CellState::Queued);
    e.stop("a", Actor::Human).unwrap();
    e.trigger("a", Actor::Human).unwrap();
    assert!(e.agents_paused_until().is_none());
    e.drain().await.unwrap();
    assert_eq!(value(&e, "a"), "ok");
}

#[tokio::test]
async fn stop_kills_a_run_and_unqueues_the_rest() {
    let (_d, mut e) =
        engine_with_agents("max_agents = 1\n[agents]\nslow = \"sleep 30; echo done\"\n");
    e.set("a", "@slow('one')", Actor::Cli).unwrap();
    e.set("b", "@slow('two')", Actor::Cli).unwrap();
    e.trigger("a", Actor::Human).unwrap();
    e.trigger("b", Actor::Human).unwrap();
    assert_eq!(e.cells["b"].state, CellState::Queued);
    // Stopping the queued one just drops it from the line.
    assert!(e.stop("b", Actor::Human).unwrap());
    assert_eq!(e.cells["b"].state, CellState::Stale);
    // Stopping the running one kills it; its dead result changes nothing.
    let started = std::time::Instant::now();
    assert!(e.stop("a", Actor::Human).unwrap());
    assert_eq!(e.cells["a"].state, CellState::Stale);
    e.drain().await.unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
    assert_eq!(value(&e, "a"), "");
    assert_eq!(e.agent_load(), (0, 0));
    assert!(!e.stop("a", Actor::Human).unwrap(), "nothing left to stop");
    // A stopped cell runs again on request.
    e.trigger("a", Actor::Human).unwrap();
    assert_eq!(e.stop_all(Actor::Human).unwrap(), 1);
    e.drain().await.unwrap();
}

#[tokio::test]
async fn a_citation_backs_one_answer() {
    let (_d, mut e) = engine_with_agents("[agents]\nstub = \"echo answered; : {task}\"\n");
    let a1 = Actor::Agent("a1".into());
    let cite = |quote: &str| Cite {
        file: "contracts/msa.md".into(),
        quote: quote.into(),
        location: Some("§7.2".into()),
        by: a1.clone(),
        at: 1,
        found: None,
    };
    // No cell, no citation; a path outside the board is refused.
    assert!(e.set_cite("B2", Some(cite("x"))).is_err());
    e.set("B2", "Consent required", a1.clone()).unwrap();
    let mut outside = cite("x");
    outside.file = "../secrets.md".into();
    assert!(e.set_cite("B2", Some(outside)).is_err());
    e.set_cite("B2", Some(cite("Neither party may assign")))
        .unwrap();
    assert_eq!(
        e.cells["B2"].cite.as_ref().unwrap().quote,
        "Neither party may assign"
    );
    // Meta survives a reopen.
    let dir = e.dir().to_path_buf();
    drop(e);
    let mut e = Engine::open(&dir).unwrap();
    assert!(e.cells["B2"].cite.is_some());
    // A human overwriting the value drops the citation: it backed the
    // old answer. A cell moving keeps it.
    e.set("B2", "Notice only", Actor::Human).unwrap();
    assert!(e.cells["B2"].cite.is_none());
    e.set_cite("B2", Some(cite("upon notice"))).unwrap();
    e.insert(None, Axis::Rows, 1, 1, Actor::Human).unwrap();
    assert_eq!(e.cells["B3"].cite.as_ref().unwrap().quote, "upon notice");
    // Running the cell again clears it before the agent starts.
    e.set("C1", "@stub('q')", Actor::Human).unwrap();
    e.trigger("C1", Actor::Human).unwrap();
    e.drain().await.unwrap();
    e.set_cite("C1", Some(cite("first run"))).unwrap();
    e.trigger("C1", Actor::Human).unwrap();
    assert!(e.cells["C1"].cite.is_none());
    e.drain().await.unwrap();
    // The same answer keeps its passage; another answer doesn't inherit it.
    assert_eq!(value(&e, "C1"), "answered");
    assert_eq!(e.cells["C1"].cite.as_ref().unwrap().quote, "first run");
}

#[tokio::test]
async fn watch_loop_mirrors_meta_only_writes() {
    // A sibling's meta-only write moves no value file; the watch must see meta
    // on its own.
    let dir = tempfile::tempdir().unwrap();
    let mut e = Engine::open(dir.path()).unwrap();
    e.set("A1", "Delaware", Actor::Cli).unwrap();
    let mut watch = e.store.watch().unwrap();
    let seen = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = seen.clone();
    let handle = tokio::spawn(async move {
        loop {
            e.pump(&mut watch).unwrap();
            if e.cells["A1"].cite.is_some() {
                flag.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    });
    let sibling = Store::open(dir.path()).unwrap();
    let mut copy = sibling.get("A1").unwrap().unwrap();
    copy.cite = Some(Cite {
        file: "docs/msa.md".into(),
        quote: "laws of Delaware".into(),
        location: None,
        by: Actor::Agent("a1".into()),
        at: 1,
        found: None,
    });
    sibling.set_state(&copy).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !seen.load(std::sync::atomic::Ordering::SeqCst) {
        assert!(
            std::time::Instant::now() < deadline,
            "meta-only write never reached the mirror"
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    handle.abort();
}

#[tokio::test]
async fn a_spent_budget_holds_the_queue_but_not_a_cell_run_by_hand() {
    let (_d, mut e) = engine_with_agents("max_agents = 1\n[agents]\nfake = \"echo done\"\n");
    for n in ["A1", "A2", "A3"] {
        e.set(n, "@fake('go')", Actor::Cli).unwrap();
    }
    // A1 has run already and reported what it cost.
    e.cells.get_mut("A1").unwrap().usage = Some(crate::model::Usage {
        cells: None,
        input_tokens: 1,
        output_tokens: 1,
        cost_usd: Some(0.6),
        turns: None,
        model: None,
    });
    e.cells.get_mut("A1").unwrap().state = CellState::Ok;
    e.set_budget(Some(0.5), Actor::Human).unwrap();
    assert!(e.over_budget());
    let names: Vec<String> = ["A2", "A3"].iter().map(|s| s.to_string()).collect();
    let out = e.trigger_many(&names, Actor::Human, false);
    assert_eq!(out.ran, ["A2", "A3"]);
    assert_eq!(e.cells["A2"].state, CellState::Queued, "held, not started");
    assert!(e.activity().any(|l| l.text.contains("agent budget")));
    // A cell a person runs on its own still runs.
    e.set("A4", "@fake('go')", Actor::Cli).unwrap();
    e.trigger("A4", Actor::Human).unwrap();
    assert_eq!(e.cells["A4"].state, CellState::Computing);
    e.drain().await.unwrap();
    assert_eq!(e.cells["A2"].state, CellState::Queued, "still held");
    // Raising the budget lets the queue go.
    e.set_budget(Some(5.0), Actor::Human).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "A2"), "done");
}

#[tokio::test]
async fn a_selection_runs_a_cell_after_the_cells_it_reads() {
    // K2 explains J2; selected together, K2 must wait for J2.
    let (_d, mut e) = engine_with_agents(
        "max_agents = 4\n[agents]\nslow = \"sleep 0.3; echo High\"\nfake = \"echo rated: {task} | head -1\"\n",
    );
    e.set("J2", "@slow('rate it')", Actor::Cli).unwrap();
    e.set("n", "= concat({J2}, '!')", Actor::Cli).unwrap();
    e.set("K2", "@fake('why {n}')", Actor::Cli).unwrap();
    let names = vec!["K2".to_string(), "J2".to_string()];
    e.trigger_many(&names, Actor::Human, false);
    e.drain().await.unwrap();
    assert_eq!(value(&e, "J2"), "High");
    assert!(value(&e, "K2").contains("why High!"), "{}", value(&e, "K2"));
    assert_eq!(e.cells["K2"].state, CellState::Ok);
}

#[tokio::test]
async fn a_passive_engine_never_pins_an_answer_it_reads_half_written() {
    // A passive engine reading between the active engine's value and meta
    // writes must not take the answer for a raw edit and pin it.
    let (dir, mut e) = engine_with_agents("[agents]\nfake = \"echo Globex\"\n");
    e.set("B3", "@fake('who')", Actor::Cli).unwrap();
    e.set("J2", "@fake('rate')", Actor::Cli).unwrap();
    let mut sibling = Engine::open(dir.path()).unwrap();
    assert!(!sibling.active);
    std::fs::write(dir.path().join(".recalc/cells/B3"), "Globex").unwrap();
    sibling.reconcile("B3").unwrap();
    assert!(
        dir.path().join(".recalc/defs/B3").exists(),
        "the def was dropped"
    );
    assert_eq!(sibling.cells["B3"].kind, CellKind::AgentCall);
    assert_eq!(value(&sibling, "B3"), "Globex");

    // Nor does it sweep: a run that just ended looks orphaned from its snapshot.
    sibling.cells.get_mut("J2").unwrap().state = CellState::Computing;
    sibling.reset_orphaned_runs().unwrap();
    e.trigger("J2", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert_eq!(e.cells["J2"].state, CellState::Ok);
    let on_disk = crate::store::Store::open(dir.path())
        .unwrap()
        .get("J2")
        .unwrap()
        .unwrap();
    assert_eq!(on_disk.state, CellState::Ok);

    // A mark the sibling writes starts from what's on disk, not from
    // its trailing copy (which still has J2 empty).
    sibling
        .set_mark(
            "J2",
            Some(Mark {
                kind: crate::model::MarkKind::Verified,
                note: None,
                by: Actor::Agent("driver".into()),
                at: 1,
            }),
        )
        .unwrap();
    let on_disk = crate::store::Store::open(dir.path())
        .unwrap()
        .get("J2")
        .unwrap()
        .unwrap();
    assert_eq!(on_disk.value, "Globex");
    assert_eq!(on_disk.state, CellState::Ok);
}

#[tokio::test]
async fn a_sibling_process_can_cite_a_running_cell() {
    // The agent's MCP server is another process on the same directory:
    // it writes the citation to meta while this engine owns the run.
    let (dir, mut e) = engine_with_agents("[agents]\nslow = \"sleep 0.3; echo Delaware\"\n");
    e.set("C1", "@slow('law')", Actor::Human).unwrap();
    e.trigger("C1", Actor::Human).unwrap();
    assert_eq!(e.cells["C1"].state, CellState::Computing);
    let sibling = crate::store::Store::open(dir.path()).unwrap();
    let mut copy = sibling.get("C1").unwrap().unwrap();
    copy.state = CellState::Ok; // the sibling's stale idea of the state
    copy.cite = Some(Cite {
        file: "contracts/msa.md".into(),
        quote: "laws of the State of Delaware".into(),
        location: None,
        by: Actor::Agent("a1".into()),
        at: 1,
        found: None,
    });
    sibling.set_state(&copy).unwrap();
    // Mirroring the meta keeps the run's state and takes the citation.
    e.reconcile("C1").unwrap();
    assert_eq!(e.cells["C1"].state, CellState::Computing);
    assert!(e.cells["C1"].cite.is_some());
    // Even if the mirror missed it, the finished run adopts what's on disk.
    e.cells.get_mut("C1").unwrap().cite = None;
    e.drain().await.unwrap();
    assert_eq!(value(&e, "C1"), "Delaware");
    assert_eq!(
        e.cells["C1"].cite.as_ref().unwrap().quote,
        "laws of the State of Delaware"
    );
    assert!(sibling.get("C1").unwrap().unwrap().cite.is_some());
}

#[tokio::test]
async fn verified_cell_turns_agent_writes_into_suggestions() {
    let (_d, mut e) = engine();
    let a1 = Actor::Agent("a1".into());
    e.set("B2", "yes", a1.clone()).unwrap();
    e.set_mark(
        "B2",
        Some(Mark {
            kind: crate::model::MarkKind::Verified,
            note: Some("checked against §4.2".into()),
            by: Actor::Human,
            at: 1,
        }),
    )
    .unwrap();
    // The agent's rewrite is held, not applied.
    e.set_noted("B2", "no", a1.clone(), Some("re-read the clause".into()))
        .unwrap();
    let cell = &e.cells["B2"];
    assert_eq!(cell.value, "yes");
    assert_eq!(cell.pending_suggestions.len(), 1);
    assert_eq!(cell.pending_suggestions[0].value, "no");
    assert_eq!(
        cell.pending_suggestions[0].note.as_deref(),
        Some("re-read the clause")
    );
    // The human's own write lands and keeps the mark.
    e.set("B2", "no", Actor::Human).unwrap();
    assert_eq!(value(&e, "B2"), "no");
    assert!(e.cells["B2"].verified());
    // Fill over a verified cell leaves it alone.
    e.set("B1", "= 1 + 1", Actor::Human).unwrap();
    let changed = e.fill("B1", "B3", Fill::Down, Actor::Human).unwrap();
    assert_eq!(
        changed.iter().map(|w| w.name.as_str()).collect::<Vec<_>>(),
        ["B3"]
    );
    assert_eq!(value(&e, "B2"), "no");
    // Clearing the mark releases the cell; marking an empty cell creates it.
    e.set_mark("B2", None).unwrap();
    e.set("B2", "maybe", a1).unwrap();
    assert_eq!(value(&e, "B2"), "maybe");
    e.set_mark(
        "Z9",
        Some(Mark {
            kind: crate::model::MarkKind::Flagged,
            note: None,
            by: Actor::Human,
            at: 2,
        }),
    )
    .unwrap();
    assert!(e.cells["Z9"].mark.is_some());
    assert!(e.set_mark("bad name", None).is_err());
}

#[tokio::test]
async fn trigger_many_runs_a_selection_and_skips_what_it_should() {
    let (_d, mut e) = engine_with_agents("[agents]\nfake = \"echo {task} | head -1\"\n");
    e.set("A1", "header", Actor::Cli).unwrap();
    e.set("B1", "@fake('one')", Actor::Cli).unwrap();
    e.set("B2", "@fake('two')", Actor::Cli).unwrap();
    e.set("B3", "@fake('three')", Actor::Cli).unwrap();
    e.set("B4", "$ rm -rf junk", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    e.set_mark(
        "B3",
        Some(Mark {
            kind: crate::model::MarkKind::Verified,
            note: None,
            by: Actor::Human,
            at: 1,
        }),
    )
    .unwrap();
    let names: Vec<String> = ["A1", "B1", "B2", "B3", "B4", "Q9"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let out = e.trigger_many(&names, Actor::Human, false);
    assert_eq!(out.ran, ["B1", "B2"]);
    assert_eq!(out.need_confirm, ["B4"]);
    e.drain().await.unwrap();
    assert_eq!(value(&e, "B1"), "one");
    assert_eq!(value(&e, "B2"), "two");
    assert_eq!(value(&e, "B3"), "", "verified cells are not re-run in bulk");
    // A second pass leaves finished answers alone, unless asked to
    // run them all; running cells skip either way.
    let out = e.trigger_many(&names, Actor::Human, false);
    assert!(out.ran.is_empty(), "{:?}", out.ran);
    assert_eq!(out.up_to_date, ["B1", "B2"]);
    e.trigger("B1", Actor::Human).unwrap();
    let out = e.trigger_many(&names, Actor::Human, true);
    assert_eq!(out.ran, ["B2"]);
    e.drain().await.unwrap();
}

#[tokio::test]
async fn fill_honors_dollar_anchors() {
    // The review-table shape: a question per column header, a document
    // per row, one prompt filled across the whole block.
    let (_d, mut e) = engine_with_agents("[agents]\nfake = \"echo {task} | head -1\"\n");
    e.set("A2", "doc-a", Actor::Cli).unwrap();
    e.set("A3", "doc-b", Actor::Cli).unwrap();
    e.set("B1", "governing law?", Actor::Cli).unwrap();
    e.set("C1", "term?", Actor::Cli).unwrap();
    e.set("B2", "@fake('{B$1} in {$A2}')", Actor::Cli).unwrap();
    e.fill("B2", "B3", Fill::Down, Actor::Human).unwrap();
    e.fill("B2", "C3", Fill::Right, Actor::Human).unwrap();
    assert_eq!(
        e.cells["B3"].source.as_deref(),
        Some("@fake('{B$1} in {$A3}')")
    );
    assert_eq!(
        e.cells["C2"].source.as_deref(),
        Some("@fake('{C$1} in {$A2}')")
    );
    assert_eq!(
        e.cells["C3"].source.as_deref(),
        Some("@fake('{C$1} in {$A3}')")
    );
    let names: Vec<String> = ["B2", "B3", "C2", "C3"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    e.trigger_many(&names, Actor::Human, false);
    e.drain().await.unwrap();
    assert_eq!(value(&e, "C3"), "term? in doc-b");
    assert_eq!(e.cells["C3"].deps, ["C1", "A3"]);
}

#[test]
fn set_many_recomputes_once_and_reports_every_refusal() {
    let (_d, mut e) = engine();
    e.set("total", "= sum({A1:A3})", Actor::Cli).unwrap();
    e.set("loop", "= {x}", Actor::Cli).unwrap();
    let err = e
        .set_many(
            vec![
                ("A1".into(), "1".into()),
                ("A2".into(), "2".into()),
                ("x".into(), "= {loop}".into()),
                ("A3".into(), "3".into()),
                ("bad name".into(), "v".into()),
            ],
            Actor::Agent("a1".into()),
        )
        .unwrap_err()
        .to_string();
    assert!(err.contains("cycle") && err.contains("bad name"), "{err}");
    assert_eq!(value(&e, "total"), "6", "the good writes still landed");
}

#[test]
fn take_changed_reports_touched_cells_once() {
    let (_d, mut e) = engine();
    e.set("a", "1", Actor::Cli).unwrap();
    e.set("b", "= {a} + 1", Actor::Cli).unwrap();
    e.take_changed();
    e.set("a", "2", Actor::Cli).unwrap();
    let mut changed: Vec<String> = e.take_changed().into_iter().collect();
    changed.sort();
    assert_eq!(changed, ["a", "b"]);
    assert!(e.take_changed().is_empty());
    e.set_series("b", true).unwrap();
    assert!(e.take_changed().contains("b"));
}

#[test]
fn delete_removes_cells_and_recomputes_dependents() {
    let (d, mut e) = engine();
    e.set("a", "1", Actor::Cli).unwrap();
    e.set("b", "= {a} + 1", Actor::Cli).unwrap();
    let removed = e
        .delete_many(&["a".to_string(), "ghost".to_string()], Actor::Human)
        .unwrap();
    assert_eq!(
        removed.len(),
        1,
        "a cell that isn't there is nothing to undo"
    );
    assert_eq!((removed[0].name.as_str(), removed[0].content()), ("a", "1"));
    assert!(e.cell("a").is_none());
    assert!(!d.path().join(".recalc/cells/a").exists());
    assert_eq!(
        value(&e, "b"),
        "1",
        "a missing cell is a blank, 0 in arithmetic"
    );
    assert!(e.take_changed().contains("a"));
}

#[test]
fn paste_sources_shifts_like_fill_and_respects_gaps() {
    let (_d, mut e) = engine();
    for (n, v) in [("A1", "1"), ("A2", "2"), ("A5", "10"), ("A6", "20")] {
        e.set(n, v, Actor::Cli).unwrap();
    }
    e.set("B1", "= {A1} * 2", Actor::Cli).unwrap();
    e.set("B2", "= {$A$1} + {A2}", Actor::Cli).unwrap();
    // Copy B1:B2 (with a gap in the block) and paste at B5.
    let block = vec![
        vec![Some("= {A1} * 2".to_string())],
        vec![Some("= {$A$1} + {A2}".to_string())],
        vec![None],
    ];
    let changed = e.paste_sources("B5", "B1", &block, Actor::Human).unwrap();
    assert_eq!(changed.len(), 2);
    assert_eq!(e.cells["B5"].source.as_deref(), Some("= {A5} * 2"));
    assert_eq!(e.cells["B6"].source.as_deref(), Some("= {$A$1} + {A6}"));
    assert_eq!(value(&e, "B5"), "20");
    assert_eq!(value(&e, "B6"), "21");
    assert!(e.cell("B7").is_none(), "a gap pastes nothing");
    // Pasting above the origin: a ref that would leave the sheet stays.
    e.paste_sources(
        "C1",
        "B2",
        &[vec![Some("= {A2} + {A1}".to_string())]],
        Actor::Human,
    )
    .unwrap();
    assert_eq!(e.cells["C1"].source.as_deref(), Some("= {B1} + {A1}"));
}

#[test]
fn paste_text_lands_literals_tsv_or_csv() {
    let (_d, mut e) = engine();
    e.paste_text("A1", "x\t= 1 + 1\ny\tz\n", Actor::Human)
        .unwrap();
    assert_eq!(value(&e, "B1"), "= 1 + 1");
    assert_eq!(e.cells["B1"].kind, CellKind::Literal);
    assert_eq!(value(&e, "B2"), "z");
    e.paste_text("D1", "\"a, b\",c", Actor::Human).unwrap();
    assert_eq!(value(&e, "D1"), "a, b");
    assert_eq!(value(&e, "E1"), "c");
}

#[tokio::test]
async fn insert_rows_moves_cells_and_references() {
    let (d, mut e) = engine();
    e.set("A1", "header", Actor::Cli).unwrap();
    e.set("A2", "1", Actor::Cli).unwrap();
    e.set("A3", "2", Actor::Cli).unwrap();
    e.set("B3", "= {A3} * 10", Actor::Cli).unwrap();
    e.set("total", "= sum({A2:A3}) + {$A$2}", Actor::Cli)
        .unwrap();
    e.set_series("A3", true).unwrap();
    e.set_mark(
        "B3",
        Some(Mark {
            kind: crate::model::MarkKind::Verified,
            note: None,
            by: Actor::Human,
            at: 1,
        }),
    )
    .unwrap();
    e.set("A3", "3", Actor::Cli).unwrap(); // some history for A3
    assert_eq!(value(&e, "total"), "5");

    e.insert(None, Axis::Rows, 2, 2, Actor::Human).unwrap();
    // Row 1 stays; rows 2.. moved down two.
    assert_eq!(value(&e, "A1"), "header");
    assert!(e.cell("A2").is_none() && e.cell("A3").is_none());
    assert_eq!(value(&e, "A4"), "1");
    assert_eq!(value(&e, "A5"), "3");
    assert_eq!(e.cells["B5"].source.as_deref(), Some("= {A5} * 10"));
    assert_eq!(value(&e, "B5"), "30", "values move without recomputing");
    assert!(e.cells["B5"].verified(), "marks travel with the cell");
    assert!(e.cells["A5"].series, "series travels with the cell");
    assert_eq!(e.history("A5", 10).unwrap().len(), 2, "history travels");
    assert_eq!(
        e.cells["total"].source.as_deref(),
        Some("= sum({A4:A5}) + {$A$4}")
    );
    assert_eq!(e.cells["total"].deps, ["A4", "A5"]);
    // Still live: a change in the moved input propagates.
    e.set("A4", "10", Actor::Cli).unwrap();
    assert_eq!(value(&e, "total"), "23");
    // Disk agrees with the mirror.
    let store = Store::open(d.path()).unwrap();
    assert_eq!(store.get("A5").unwrap().unwrap().value, "3");
    assert!(store.get("A3").unwrap().is_none());
    assert!(!d.path().join(".recalc/history/A3.log").exists());
}

#[tokio::test]
async fn deleting_a_ranges_last_row_shrinks_it_instead_of_taking_the_next() {
    let (_d, mut e) = engine();
    for (n, v) in [("A1", "1"), ("A2", "2"), ("A3", "100"), ("A4", "5")] {
        e.set(n, v, Actor::Cli).unwrap();
    }
    e.set("B1", "= sum({A1:A2})", Actor::Cli).unwrap();
    e.set("C1", "= sum({A2:A2})", Actor::Cli).unwrap();
    e.set("D1", "= sum({A2:A4})", Actor::Cli).unwrap();
    e.set("E1", "= sum({$A$1:$A$2})", Actor::Cli).unwrap();
    e.delete(None, Axis::Rows, 2, 1, Actor::Human).unwrap();
    // A3 (100) moved up into row 2; a range that ended on the deleted
    // row must not take it in.
    assert_eq!(e.cells["B1"].source.as_deref(), Some("= sum({A1:A1})"));
    assert_eq!(value(&e, "B1"), "1");
    assert_eq!(e.cells["E1"].source.as_deref(), Some("= sum({$A$1:$A$1})"));
    // A range wholly in the band is gone, and says so.
    assert_eq!(e.cells["C1"].source.as_deref(), Some("= sum({#REF!})"));
    assert!(matches!(e.cells["C1"].state, CellState::Error(_)));
    // One that started on it keeps the rows after.
    assert_eq!(e.cells["D1"].source.as_deref(), Some("= sum({A2:A3})"));
    assert_eq!(value(&e, "D1"), "105");
    // Row 1 deleted: a range on it alone is gone, one starting on it
    // keeps the rows after.
    e.set("G9", "= sum({A1:A1})", Actor::Cli).unwrap();
    e.set("H9", "= sum({A1:A3})", Actor::Cli).unwrap();
    e.delete(None, Axis::Rows, 1, 1, Actor::Human).unwrap();
    assert_eq!(e.cells["G8"].source.as_deref(), Some("= sum({#REF!})"));
    assert_eq!(e.cells["H8"].source.as_deref(), Some("= sum({A1:A2})"));
    assert_eq!(value(&e, "H8"), "105");
}

#[tokio::test]
async fn formulas_read_run_and_review_facts_and_follow_them() {
    let (_d, mut e) = engine();
    e.set("chk", "$ echo nope >&2; exit 3", Actor::Cli).unwrap();
    e.set("passed", "= {chk.code} == 0", Actor::Cli).unwrap();
    e.set("why", "= {chk.err}", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "passed"), "false");
    assert_eq!(value(&e, "why"), "nope");
    assert_eq!(e.cells["passed"].deps, ["chk"]);

    // A review column as a formula: verifying refreshes it, and a
    // command reading the same cells' values doesn't run again.
    for (n, v) in [("B2", "Yes"), ("B3", "No")] {
        e.set(n, v, Actor::Human).unwrap();
    }
    e.set("done", "= countif({B2:B3.mark}, 'verified')", Actor::Cli)
        .unwrap();
    e.set(
        "val",
        "$ echo {B2} $(python3 -c 'import time; print(time.time_ns())')",
        Actor::Cli,
    )
    .unwrap();
    e.drain().await.unwrap();
    let ran = value(&e, "val");
    assert_eq!(value(&e, "done"), "0");
    let verified = crate::model::Mark {
        kind: crate::model::MarkKind::Verified,
        note: None,
        by: Actor::Human,
        at: 1,
    };
    e.set_mark("B2", Some(verified)).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "done"), "1");
    assert_eq!(value(&e, "val"), ran, "a value reader didn't run again");
    e.set("by", "= {B3.by}", Actor::Cli).unwrap();
    assert_eq!(value(&e, "by"), "human");

    // Fill and delete move a suffixed range like any other.
    e.set("C2", "= countif({B2:B3.mark}, 'verified')", Actor::Cli)
        .unwrap();
    e.fill("C2", "D2", Fill::Right, Actor::Human).unwrap();
    assert_eq!(
        e.cells["D2"].source.as_deref(),
        Some("= countif({C2:C3.mark}, 'verified')")
    );
    e.drain().await.unwrap();
    e.delete(None, Axis::Rows, 3, 1, Actor::Human).unwrap();
    assert_eq!(
        e.cells["C2"].source.as_deref(),
        Some("= countif({B2:B2.mark}, 'verified')")
    );
}

#[test]
fn lists_move_item_by_item_and_shell_braces_stay() {
    assert_eq!(
        shift_refs("= countif({A2, plan_1, B2.mark}, 'done')", 0, 1),
        "= countif({A3, plan_1, B3.mark}, 'done')"
    );
    for shell in [
        "$ cp f{1,2} x",
        "$ echo '{\"a\": 1, \"b\": 2}'",
        "$ awk '{print $1, $2}'",
    ] {
        assert_eq!(shift_refs(shell, 0, 1), shell);
    }
    let down = |c: u32, r: u32| (r != 2).then_some((c, if r > 2 { r - 1 } else { r }));
    let corner = |c: u32, r: u32, _: bool, _: bool| (c, r);
    assert_eq!(
        remap_refs("= count({A1, A2, A3})", &down, &corner, &|_| true),
        "= count({A1, #REF!, A2})"
    );
    assert_eq!(
        remap_refs("$ cp f{1,2} x", &down, &corner, &|_| true),
        "$ cp f{1,2} x"
    );
}

#[tokio::test]
async fn a_command_reads_a_block_as_one_word_per_cell() {
    let (_d, mut e) = engine();
    e.set("A1", "it's", Actor::Cli).unwrap();
    e.set("A2", "two words", Actor::Cli).unwrap();
    e.set("B1", "3", Actor::Cli).unwrap();
    e.set("s", "$ printf '[%s]' {A1:B2}", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    // Row by row, every cell its own argument, an empty one included.
    assert_eq!(value(&e, "s"), "[it's][3][two words][]");
    assert_eq!(e.cells["s"].deps, ["A1", "B1", "A2", "B2"]);
    // A member changing re-runs it.
    e.set("B2", "x", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "s"), "[it's][3][two words][x]");
    // Fill moves the block like any reference, and a row delete shrinks it.
    e.set("C1", "$ echo {A1:A2} | wc -w", Actor::Cli).unwrap();
    e.fill("C1", "C2", Fill::Down, Actor::Human).unwrap();
    assert_eq!(
        e.cells["C2"].source.as_deref(),
        Some("$ echo {A2:A3} | wc -w")
    );
    e.drain().await.unwrap();
    e.delete(None, Axis::Rows, 2, 1, Actor::Human).unwrap();
    e.drain().await.unwrap();
    assert_eq!(
        e.cells["C1"].source.as_deref(),
        Some("$ echo {A1:A1} | wc -w")
    );
    assert_eq!(value(&e, "C1").trim(), "1");
}

#[tokio::test]
async fn delete_rows_closes_the_gap_and_shrinks_ranges() {
    let (_d, mut e) = engine();
    for (n, v) in [("A1", "1"), ("A2", "2"), ("A3", "3"), ("A4", "4")] {
        e.set(n, v, Actor::Cli).unwrap();
    }
    e.set("B1", "= sum({A1:A4})", Actor::Cli).unwrap();
    e.set("C1", "= {A3}", Actor::Cli).unwrap();
    e.set("D1", "= {A4}", Actor::Cli).unwrap();
    e.delete(None, Axis::Rows, 2, 2, Actor::Human).unwrap();
    assert_eq!(value(&e, "A1"), "1");
    assert_eq!(value(&e, "A2"), "4");
    assert!(e.cell("A3").is_none() && e.cell("A4").is_none());
    // The range lost two rows, the ref to A4 followed it, and the ref to
    // deleted A3 is #REF!.
    assert_eq!(e.cells["B1"].source.as_deref(), Some("= sum({A1:A2})"));
    assert_eq!(e.cells["D1"].source.as_deref(), Some("= {A2}"));
    assert_eq!(e.cells["C1"].source.as_deref(), Some("= {#REF!}"));
    // The rewritten formulas computed again with the delete itself.
    assert_eq!(value(&e, "B1"), "5");
    assert_eq!(value(&e, "D1"), "4");
    assert!(
        matches!(e.cells["C1"].state, CellState::Error(_)),
        "{:?}",
        e.cells["C1"].state
    );
    // Writing a new A3 doesn't revive the reference.
    e.set("A3", "later", Actor::Cli).unwrap();
    assert_eq!(
        e.cells["C1"].source.as_deref(),
        Some("= {#REF!}"),
        "a new A3 is not the deleted one"
    );
    e.set("A2", "40", Actor::Cli).unwrap();
    assert_eq!(value(&e, "B1"), "41");
    assert_eq!(value(&e, "D1"), "40");
}

#[tokio::test]
async fn a_command_or_prompt_reading_a_deleted_cell_refuses_to_run() {
    let (_d, mut e) = engine();
    e.set("A2", "doc.md", Actor::Cli).unwrap();
    e.set("cmd", "$ echo {A2}", Actor::Cli).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "cmd"), "doc.md");
    e.delete(None, Axis::Rows, 2, 1, Actor::Human).unwrap();
    e.drain().await.unwrap();
    assert_eq!(e.cells["cmd"].source.as_deref(), Some("$ echo {#REF!}"));
    assert!(
        matches!(&e.cells["cmd"].state, CellState::Error(m) if m.contains("deleted")),
        "{:?}",
        e.cells["cmd"].state
    );
    assert!(e.trigger("cmd", Actor::Human).is_err());
}

#[tokio::test]
async fn insert_columns_and_refusal_while_running() {
    let (_d, mut e) = engine_with_agents("[agents]\nslow = \"sleep 30\"\n");
    e.set("A1", "x", Actor::Cli).unwrap();
    e.set("B1", "= {A1} & 'y'", Actor::Cli).unwrap();
    e.set("named", "= {B1}", Actor::Cli).unwrap();
    e.insert(None, Axis::Cols, 1, 1, Actor::Human).unwrap();
    assert_eq!(value(&e, "B1"), "x");
    assert_eq!(e.cells["C1"].source.as_deref(), Some("= {B1} & 'y'"));
    assert_eq!(e.cells["named"].source.as_deref(), Some("= {C1}"));
    assert_eq!(value(&e, "named"), "xy");
    e.delete(None, Axis::Cols, 1, 1, Actor::Human).unwrap();
    assert_eq!(e.cells["named"].source.as_deref(), Some("= {B1}"));

    e.set("run", "@slow('go')", Actor::Cli).unwrap();
    e.trigger("run", Actor::Human).unwrap();
    let err = e
        .insert(None, Axis::Rows, 1, 1, Actor::Human)
        .unwrap_err()
        .to_string();
    assert!(err.contains("still running"), "{err}");
    e.stop_all(Actor::Human).unwrap();
    e.drain().await.unwrap();
    assert!(e.insert(None, Axis::Rows, 1, 1, Actor::Human).is_ok());
    assert!(e.insert(None, Axis::Rows, 0, 1, Actor::Human).is_err());
}

#[tokio::test]
async fn sort_rows_permutes_data_rows_and_keeps_ranges() {
    let (_d, mut e) = engine();
    e.set("A1", "name", Actor::Cli).unwrap();
    e.set("B1", "score", Actor::Cli).unwrap();
    for (r, (n, v)) in [("carol", "7"), ("alice", ""), ("bob", "12"), ("dave", "x")]
        .iter()
        .enumerate()
    {
        let row = r as u32 + 2;
        e.set(&a1_name(1, row), n, Actor::Cli).unwrap();
        e.set(&a1_name(2, row), v, Actor::Cli).unwrap();
        e.set(&a1_name(3, row), &format!("= {{B{row}}} + 1"), Actor::Cli)
            .unwrap();
    }
    e.set("total", "= sum({B2:B5})", Actor::Cli).unwrap();
    e.set("top", "= {A2}", Actor::Cli).unwrap();
    assert_eq!(value(&e, "total"), "19");

    e.sort_rows(None, 2, 2, 5, false, Actor::Human).unwrap();
    // Numbers ascending, then text, blanks last.
    let names: Vec<String> = (2..=5).map(|r| value(&e, &a1_name(1, r))).collect();
    assert_eq!(names, ["carol", "bob", "dave", "alice"]);
    // Row-local formulas moved with their rows and still point at them.
    assert_eq!(e.cells["C3"].source.as_deref(), Some("= {B3} + 1"));
    assert_eq!(value(&e, "C3"), "13");
    // A range over the block is untouched; a ref into a moved row follows it.
    assert_eq!(e.cells["total"].source.as_deref(), Some("= sum({B2:B5})"));
    assert_eq!(value(&e, "total"), "19");
    // carol was already first, so A2 didn't move and neither did the ref.
    assert_eq!(e.cells["top"].source.as_deref(), Some("= {A2}"));
    assert_eq!(value(&e, "top"), "carol");

    e.sort_rows(None, 2, 2, 5, true, Actor::Human).unwrap();
    let names: Vec<String> = (2..=5).map(|r| value(&e, &a1_name(1, r))).collect();
    assert_eq!(
        names,
        ["dave", "bob", "carol", "alice"],
        "descending, blanks still last"
    );
    // carol moved from row 2 to row 4; the ref followed her.
    assert_eq!(e.cells["top"].source.as_deref(), Some("= {A4}"));
    assert_eq!(value(&e, "top"), "carol");
    // Sorting an already-sorted block is a no-op that doesn't touch disk.
    e.take_changed();
    e.sort_rows(None, 2, 2, 5, true, Actor::Human).unwrap();
    assert!(e.take_changed().is_empty());
    assert!(e.sort_rows(None, 2, 0, 5, true, Actor::Human).is_err());
}

#[tokio::test]
async fn formats_persist_survive_writes_and_move() {
    let (d, mut e) = engine();
    let bold = Format {
        bold: true,
        align: Some(crate::model::Align::Right),
        num: Some(crate::model::NumFormat::Currency),
        ..Format::default()
    };
    e.set_format("B2", Some(bold.clone())).unwrap();
    assert_eq!(
        e.cells["B2"].format,
        Some(bold.clone()),
        "formatting an empty cell creates it"
    );
    e.set("B2", "3500", Actor::Agent("a1".into())).unwrap();
    assert_eq!(
        e.cells["B2"].format,
        Some(bold.clone()),
        "a value write keeps the format"
    );
    e.insert(None, Axis::Rows, 1, 1, Actor::Human).unwrap();
    assert_eq!(
        e.cells["B3"].format,
        Some(bold.clone()),
        "the format moves with the cell"
    );
    let store = Store::open(d.path()).unwrap();
    assert_eq!(store.get("B3").unwrap().unwrap().format, Some(bold));
    // Clearing to plain drops it; vocabulary outside the enums doesn't parse.
    e.set_format("B3", Some(Format::default())).unwrap();
    assert!(e.cells["B3"].format.is_none());
    assert!(serde_json::from_str::<Format>(r#"{"num": "hex"}"#).is_err());
}

#[test]
fn remap_refs_keeps_anchors_suffixes_and_shell_syntax() {
    let down = |c: u32, r: u32| Some((c, if r >= 2 { r + 1 } else { r }));
    let corner = |c: u32, r: u32, _: bool, _: bool| (c, if r >= 2 { r + 1 } else { r });
    assert_eq!(
        remap_refs(
            "$ cat {A2:file} {$B$2} {A1} ${HOME} {A2.code} {A1:C5}",
            &down,
            &corner,
            &|_| true
        ),
        "$ cat {A3:file} {$B$3} {A1} ${HOME} {A3.code} {A1:C6}"
    );
}

#[test]
fn dependents_index_tracks_installs_rewrites_and_removals() {
    let (d, mut e) = engine();
    e.set("a", "1", Actor::Cli).unwrap();
    e.set("b", "= {a}", Actor::Cli).unwrap();
    e.set("c", "= {a} + {b}", Actor::Cli).unwrap();
    assert_eq!(e.dependents_of("a"), ["b", "c"]);
    e.set("c", "= {b}", Actor::Cli).unwrap();
    assert_eq!(e.dependents_of("a"), ["b"]);
    e.set("b", "5", Actor::Cli).unwrap(); // pinned: no deps
    assert!(e.dependents_of("a").is_empty());
    assert_eq!(value(&e, "c"), "5");
    std::fs::remove_file(d.path().join(".recalc/cells/c")).unwrap();
    std::fs::remove_file(d.path().join(".recalc/defs/c")).unwrap();
    e.reconcile("c").unwrap();
    assert!(e.dependents_of("b").is_empty());
}

mod perf_probe {
    // Timing only: `cargo test --release --lib time_structural -- --ignored --nocapture`.
    use super::super::*;
    #[tokio::test]
    #[ignore]
    async fn time_structural_edits_on_1000_rows() {
        let dir = tempfile::tempdir().unwrap();
        let mut e = Engine::open(dir.path()).unwrap();
        let mut entries = Vec::new();
        for r in 2..=1001u32 {
            entries.push((format!("A{r}"), format!("docs/file-{r}.md")));
            entries.push((format!("B{r}"), r.to_string()));
            entries.push((format!("C{r}"), (r * 2).to_string()));
            entries.push((format!("D{r}"), format!("note {r} lorem ipsum")));
            entries.push((format!("E{r}"), format!("= {{B{r}}} + {{C{r}}}")));
        }
        e.set_many(entries, Actor::Cli).unwrap();
        e.drain().await.unwrap();
        let t = std::time::Instant::now();
        e.sort_rows(None, 2, 2, 1001, true, Actor::Human).unwrap();
        eprintln!("sort 1000 rows: {:?}", t.elapsed());
        let t = std::time::Instant::now();
        e.delete(None, Axis::Rows, 2, 100, Actor::Human).unwrap();
        eprintln!("delete 100 rows: {:?}", t.elapsed());
    }
}

mod history_moves {
    use super::super::*;
    #[tokio::test]
    async fn a_sort_or_delete_keeps_each_rows_own_history() {
        let dir = tempfile::tempdir().unwrap();
        let mut e = Engine::open(dir.path()).unwrap();
        for v in ["1", "2"] {
            for (r, row) in [(2, "a"), (3, "b"), (4, "c")] {
                e.set(&format!("B{r}"), &format!("{row}{v}"), Actor::Cli)
                    .unwrap();
            }
        }
        let history = |e: &Engine, n: &str| -> Vec<String> {
            e.history(n, 10)
                .unwrap()
                .into_iter()
                .map(|(_, v)| v)
                .collect()
        };
        e.sort_rows(None, 2, 2, 4, true, Actor::Human).unwrap();
        // Descending: c, b, a. Each row's past went with it.
        assert_eq!(history(&e, "B2"), ["c1", "c2"]);
        assert_eq!(history(&e, "B3"), ["b1", "b2"]);
        assert_eq!(history(&e, "B4"), ["a1", "a2"]);
        // A deleted row's history goes with it, and the row below moves up
        // with its own.
        e.delete(None, Axis::Rows, 3, 1, Actor::Human).unwrap();
        assert_eq!(history(&e, "B3"), ["a1", "a2"]);
        assert!(
            history(&e, "B4").is_empty(),
            "nothing left at the old last row"
        );
    }
}

#[tokio::test]
async fn a_commands_json_becomes_rows_that_stay_matched_by_key() {
    let (d, mut e) = engine();
    // A cell nothing was written to reads as empty.
    let value = |e: &Engine, n: &str| e.cell(n).map(|c| c.value.clone()).unwrap_or_default();
    let data = d.path().join("prs.json");
    std::fs::write(
        &data,
        r#"[{"n":7,"t":"fix login"},{"n":9,"t":"add cache"}]"#,
    )
    .unwrap();
    e.set("A1", "PR", Actor::Human).unwrap();
    e.set(
        "prs",
        "$ cat prs.json # rows: A2 key=n cols=n,t gone=D",
        Actor::Human,
    )
    .unwrap();
    e.drain().await.unwrap();
    assert_eq!(
        (value(&e, "A2"), value(&e, "B2")),
        ("7".into(), "fix login".into())
    );
    assert_eq!(value(&e, "A3"), "9");
    // An answer column beside the rows, and a mark on one answer.
    e.set("C2", "= {A2} * 10", Actor::Human).unwrap();
    e.set("C3", "= {A3} * 10", Actor::Human).unwrap();
    // A blank in the row above doesn't stop the fill: F is past an empty E.
    e.set("F3", "= {A3} + 1", Actor::Human).unwrap();
    e.set("note", "keep", Actor::Human).unwrap();

    // 9 changes title and moves first, 12 arrives, 7 stays.
    std::fs::write(
        &data,
        r#"[{"n":9,"t":"add LRU cache"},{"n":12,"t":"bump deps"},{"n":7,"t":"fix login"}]"#,
    )
    .unwrap();
    e.trigger("prs", Actor::Human).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "A2"), "7", "rows keep their place");
    assert_eq!(
        value(&e, "B3"),
        "add LRU cache",
        "a field follows its record"
    );
    assert_eq!(
        (value(&e, "A4"), value(&e, "B4")),
        ("12".into(), "bump deps".into())
    );
    assert_eq!(
        value(&e, "C4"),
        "120",
        "a new row takes the formulas of the row above"
    );
    assert_eq!(value(&e, "F4"), "13", "past a blank cell too");

    // 7 leaves: its row stays, marked, with its answer.
    std::fs::write(
        &data,
        r#"[{"n":9,"t":"add LRU cache"},{"n":12,"t":"bump deps"}]"#,
    )
    .unwrap();
    e.trigger("prs", Actor::Human).unwrap();
    e.drain().await.unwrap();
    assert_eq!(
        (value(&e, "A2"), value(&e, "C2"), value(&e, "D2")),
        ("7".into(), "70".into(), "gone".into())
    );
    assert_eq!(value(&e, "D3"), "");
    assert_eq!(
        e.cell("A2").unwrap().format.as_ref().and_then(|f| f.fill),
        Some(crate::model::Fill::Gray)
    );

    // A failed run leaves the rows alone instead of marking them all gone.
    std::fs::remove_file(&data).unwrap();
    e.trigger("prs", Actor::Human).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "D3"), "");
    // Back again: no longer gone.
    std::fs::write(&data, r#"[{"n":7,"t":"fix login"}]"#).unwrap();
    e.trigger("prs", Actor::Human).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "D2"), "");
    assert_eq!(e.cell("A2").unwrap().format, None);
    assert_eq!(value(&e, "D3"), "gone");
}

#[tokio::test]
async fn a_formula_that_stopped_early_still_hears_from_every_cell_it_names() {
    // `and` stops at the first false, and erred on an empty input part-way:
    // its later inputs must still wake it.
    let (_d, mut e) = engine();
    e.set("A", "false", Actor::Human).unwrap();
    e.set("ready", "= and({A}, {B}, {C})", Actor::Human)
        .unwrap();
    assert_eq!(value(&e, "ready"), "false");
    e.set("A", "true", Actor::Human).unwrap(); // reads B, which is empty: an error
    assert!(matches!(
        e.cell("ready").unwrap().state,
        CellState::Error(_)
    ));
    e.set("B", "true", Actor::Human).unwrap();
    e.set("C", "true", Actor::Human).unwrap();
    assert_eq!(value(&e, "ready"), "true");
    assert_eq!(e.cell("ready").unwrap().state, CellState::Ok);
}

#[test]
fn the_driver_resumes_its_conversation_and_a_new_agent_starts_over() {
    let (_d, mut e) = engine();
    e.store.set_driver_session("d-1").unwrap();
    let (cmd, _) = e.driver_resume_info("d-1").unwrap();
    assert!(
        cmd.starts_with("export RECALC_AGENT='driver'; claude --resume 'd-1'"),
        "{cmd}"
    );
    assert!(
        cmd.contains("--append-system-prompt-file"),
        "keeps its role: {cmd}"
    );
    assert!(e.driver_takes_id());
    // Codex can't resume Claude's conversation: switching forgets it.
    e.set_driver("codex", Actor::Human).unwrap();
    assert_eq!(e.driver_session(), None);
    assert!(!e.driver_takes_id(), "Codex picks its own id");
    let (cmd, _) = e.driver_resume_info("c-9").unwrap();
    assert!(
        cmd.contains("codex resume 'c-9'") && cmd.contains("developer_instructions"),
        "{cmd}"
    );
    // Seating the same agent again keeps it.
    e.store.set_driver_session("c-9").unwrap();
    e.set_driver("codex", Actor::Human).unwrap();
    assert_eq!(e.driver_session().as_deref(), Some("c-9"));
}

#[test]
fn a_custom_claude_driver_resumes_as_its_own_template() {
    // FDA Bench's Driver: Opus, with the web and a shell, under its own id.
    let (_d, e) = engine_with_agents(
        "driver = \"mine\"\n[agents]\nmine = \"claude --model claude-opus-5-5 --session-id {session} --mcp-config {mcp} --append-system-prompt-file {prompt} --allowedTools WebFetch\"\nbare = \"claude {task}\"\nother = \"tool {task}\"\n[resume]\nother = \"tool --again {session}\"\n",
    );
    // Only templates that can reach the board are offered for the seat.
    assert_eq!(e.driver_choices(), ["claude", "codex", "pi", "mine"]);
    let (cmd, _) = e.driver_resume_info("d-1").unwrap();
    assert!(
        cmd.starts_with("export RECALC_AGENT='driver'; claude --model claude-opus-5-5 --resume 'd-1' --mcp-config "),
        "its model, tools and board connection carry over: {cmd}"
    );
    assert!(
        cmd.contains("--allowedTools WebFetch") && !cmd.contains("--session-id"),
        "{cmd}"
    );
    // One that names no conversation can't be resumed unless told how.
    let (_d, e) = engine_with_agents("driver = \"bare\"\n[agents]\nbare = \"claude {task}\"\n");
    assert!(e
        .driver_resume_info("d-1")
        .unwrap_err()
        .contains("[resume]"));
    let (_d, e) = engine_with_agents(
        "driver = \"other\"\n[agents]\nother = \"tool {task}\"\n[resume]\nother = \"tool --again {session}\"\n",
    );
    assert!(e
        .driver_resume_info("d-1")
        .unwrap()
        .0
        .ends_with("tool --again 'd-1'"));
}

#[tokio::test]
async fn a_check_that_reads_its_watched_file_runs_once() {
    // On Linux, opening a file is an event too; it must not count as a change.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("note.txt"), "hello\n").unwrap();
    let mut e = Engine::open(dir.path()).unwrap();
    let mut watch = e.store.watch().unwrap();
    e.set("c", "$ cat note.txt # watch: note.txt", Actor::Cli)
        .unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "c"), "hello");
    e.pump(&mut watch).unwrap();
    e.drain().await.unwrap();
    let ran_at = e.cells["c"].provenance.at;
    for _ in 0..30 {
        e.pump(&mut watch).unwrap();
        e.drain().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(
        e.cells["c"].provenance.at, ran_at,
        "reading the file re-ran the check"
    );
    // A real change still re-runs it.
    std::fs::write(dir.path().join("note.txt"), "changed\n").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while value(&e, "c") != "changed" {
        assert!(
            std::time::Instant::now() < deadline,
            "the change never re-ran it"
        );
        e.pump(&mut watch).unwrap();
        e.drain().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn a_cell_agent_answering_in_its_own_cell_keeps_the_prompt() {
    let (_d, mut e) = engine();
    e.set("B2", "@codex('Pick a number')", Actor::Cli).unwrap();
    e.set("C2", "= {B2}", Actor::Cli).unwrap();
    // A live session's agent answers in its own cell.
    e.set_noted("B2", "9371", Actor::Agent("B2".into()), None)
        .unwrap();
    let b2 = e.cell("B2").unwrap();
    assert_eq!(b2.value, "9371");
    assert_eq!(b2.kind, CellKind::AgentCall, "still an agent cell");
    assert_eq!(b2.source.as_deref(), Some("@codex('Pick a number')"));
    assert_eq!(b2.state, CellState::Ok);
    assert_eq!(value(&e, "C2"), "9371", "what reads it sees the answer");
    // It's kept on disk too: a reopened board still has the prompt.
    let again = Engine::open(_d.path()).unwrap();
    assert_eq!(
        again.cell("B2").unwrap().source.as_deref(),
        Some("@codex('Pick a number')")
    );
    assert_eq!(again.cell("B2").unwrap().value, "9371");
    // A person typing a value over it still replaces the prompt.
    e.set("B2", "42", Actor::Human).unwrap();
    assert_eq!(e.cell("B2").unwrap().kind, CellKind::Literal);
}

#[test]
fn a_live_session_is_told_to_set_its_answer_and_a_run_to_print_it() {
    let (_d, mut e) = engine();
    e.set("B2", "@codex('Pick a number')", Actor::Cli).unwrap();
    let call = agent::parse(def_body("@codex('Pick a number')")).unwrap();
    let live = e.agent_task("B2", &call, true);
    let run = e.agent_task("B2", &call, false);
    assert!(
        live.contains("what you print isn't saved") && live.contains("set_cell, name=\"B2\""),
        "{live}"
    );
    assert!(run.contains("what you print becomes its value"), "{run}");
    assert!(!live.contains("{answer}") && !run.contains("{answer}"));
}

#[tokio::test]
async fn a_sessions_answer_while_its_cell_runs_elsewhere_doesnt_leave_it_computing() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".recalc")).unwrap();
    std::fs::write(
        dir.path().join(".recalc/config.toml"),
        "[agents]\nslow = \"sleep 0.5 && echo late\"\n",
    )
    .unwrap();
    let mut app = Engine::open(dir.path()).unwrap();
    let mut watch = app.store.watch().unwrap();
    app.set("B2", "@slow('go')", Actor::Cli).unwrap();
    app.trigger("B2", Actor::Human).unwrap();
    assert_eq!(app.cell("B2").unwrap().state, CellState::Computing);
    // The cell's live session answers through its MCP server, another process.
    let mut session = Engine::open(dir.path()).unwrap();
    session
        .set_noted("B2", "9371", Actor::Agent("B2".into()), None)
        .unwrap();
    for _ in 0..40 {
        app.pump(&mut watch).unwrap();
        if app.cell("B2").unwrap().value == "9371" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    app.drain().await.unwrap();
    let b2 = app.cell("B2").unwrap();
    assert_eq!(b2.value, "9371", "the session's answer stands");
    assert_eq!(b2.state, CellState::Ok, "not left computing");
    assert_eq!(b2.source.as_deref(), Some("@slow('go')"));
    assert!(
        !dir.path().join(".recalc/running/B2").exists(),
        "no run marker left behind"
    );
}

#[tokio::test]
async fn a_value_written_elsewhere_over_a_queued_agent_cell_isnt_left_queued() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".recalc")).unwrap();
    std::fs::write(
        dir.path().join(".recalc/config.toml"),
        "max_agents = 1\n[agents]\nslow = \"sleep 0.6 && echo late\"\n",
    )
    .unwrap();
    let mut app = Engine::open(dir.path()).unwrap();
    let mut watch = app.store.watch().unwrap();
    for n in ["K2", "K3", "K5"] {
        app.set(n, "@slow('review')", Actor::Cli).unwrap();
    }
    // The driver's MCP server, another process, queues the column, then
    // fills it with values.
    let mut driver = Engine::open(dir.path()).unwrap();
    for n in ["K2", "K3", "K5"] {
        driver.trigger(n, Actor::Agent("driver".into())).unwrap();
    }
    for _ in 0..20 {
        app.pump(&mut watch).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    driver
        .set("K3", "no", Actor::Agent("driver".into()))
        .unwrap();
    driver
        .set("K5", "no", Actor::Agent("driver".into()))
        .unwrap();
    for _ in 0..40 {
        app.pump(&mut watch).unwrap();
        if app.cell("K5").is_some_and(|c| c.value == "no") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    app.drain().await.unwrap();
    for n in ["K3", "K5"] {
        let c = app.cell(n).unwrap();
        assert_eq!(c.value, "no", "{n}");
        assert!(
            !matches!(c.state, CellState::Queued | CellState::Computing),
            "{n} is a value now, not {:?}",
            c.state
        );
    }
}

#[test]
fn highlights_match_values_and_formats_refuse_what_cant_display() {
    use crate::model::{Fill, Format, Highlight, When};
    let rule = |when, value: &str| Highlight {
        when,
        value: value.into(),
        fill: Fill::Red,
    };
    assert!(rule(When::Is, "fail").matches(" FAIL "));
    assert!(!rule(When::Is, "fail").matches("failed"));
    assert!(rule(When::Contains, "error").matches("Parse error at line 3"));
    assert!(
        !rule(When::Contains, "").matches("anything"),
        "an empty contains matches nothing"
    );
    assert!(rule(When::Above, "90").matches("$1,000"));
    assert!(
        !rule(When::Below, "0.5").matches("25%"),
        "25 is not below 0.5"
    );
    assert!(!rule(When::Above, "90").matches("n/a"));
    let f = Format {
        fill: Some(Fill::Gray),
        highlight: vec![
            rule(When::Is, "fail"),
            Highlight {
                when: When::Contains,
                value: "fail".into(),
                fill: Fill::Yellow,
            },
        ],
        ..Format::default()
    };
    assert_eq!(f.fill_for("fail"), Some(Fill::Red), "the first match wins");
    assert_eq!(f.fill_for("failed twice"), Some(Fill::Yellow));
    assert_eq!(
        f.fill_for("pass"),
        Some(Fill::Gray),
        "no match: the fixed fill"
    );
    let (_d, mut e) = engine();
    let mut bad = |f: Format| e_set(&mut e, f);
    fn e_set(e: &mut Engine, f: Format) -> String {
        e.set_format("A1", Some(f)).unwrap_err().to_string()
    }
    assert!(bad(Format {
        currency: Some("euro".into()),
        ..Format::default()
    })
    .contains("ISO code"));
    assert!(bad(Format {
        decimals: Some(11),
        ..Format::default()
    })
    .contains("0 to 10"));
    assert!(bad(Format {
        highlight: vec![rule(When::Above, "lots")],
        ..Format::default()
    })
    .contains("needs a number"));
}

#[tokio::test]
async fn the_driver_answers_an_agent_cell_and_its_prompt_stays() {
    let (_d, mut e) = engine();
    e.set("B2", "@claude('Governing law?')", Actor::Cli)
        .unwrap();
    e.set("C2", "= {B2}", Actor::Cli).unwrap();
    e.answer_cell(
        "B2",
        "Delaware",
        Actor::Agent("driver".into()),
        Some("from §12".into()),
    )
    .unwrap();
    let b2 = e.cell("B2").unwrap();
    assert_eq!(b2.value, "Delaware");
    assert_eq!(
        b2.source.as_deref(),
        Some("@claude('Governing law?')"),
        "the prompt stays"
    );
    assert_eq!(b2.provenance.by, Actor::Agent("driver".into()));
    assert_eq!(b2.state, CellState::Ok);
    assert_eq!(value(&e, "C2"), "Delaware");
    // Not for plain cells or sources; a verified cell takes it as a suggestion.
    e.set("D2", "plain", Actor::Cli).unwrap();
    assert!(e
        .answer_cell("D2", "x", Actor::Agent("driver".into()), None)
        .unwrap_err()
        .to_string()
        .contains("isn't an agent cell"));
    assert!(e
        .answer_cell("B2", "= 1", Actor::Agent("driver".into()), None)
        .unwrap_err()
        .to_string()
        .contains("an answer is a value"));
    e.set_mark(
        "B2",
        Some(crate::model::Mark {
            kind: crate::model::MarkKind::Verified,
            note: None,
            by: Actor::Human,
            at: 1,
        }),
    )
    .unwrap();
    e.answer_cell("B2", "New York", Actor::Agent("driver".into()), None)
        .unwrap();
    assert_eq!(
        e.cell("B2").unwrap().value,
        "Delaware",
        "verified: held as a suggestion"
    );
    assert_eq!(e.cell("B2").unwrap().pending_suggestions.len(), 1);
    // The next write is an ordinary one again: answering marks one write only.
    e.set("E2", "@claude('x')", Actor::Cli).unwrap();
    e.set("E2", "plain now", Actor::Agent("driver".into()))
        .unwrap();
    assert_eq!(e.cell("E2").unwrap().kind, CellKind::Literal);
}

#[tokio::test]
async fn a_shut_down_engine_never_takes_its_board_back() {
    // The window shuts a board's engine before moving the folder, and its
    // pump can reach that engine once more. Taking over the board it let go
    // of re-ran a stopped command and recreated the old folder.
    let (d, mut e) = engine();
    let mut watch = e.store.watch().unwrap();
    e.set("slow", "$ sleep 30", Actor::Human).unwrap();
    assert_eq!(e.cells["slow"].state, CellState::Computing);
    e.shutdown();
    assert_eq!(e.cells["slow"].state, CellState::Stale);
    // Past the election interval, when a passive engine would take over.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    e.pump(&mut watch).unwrap();
    assert!(!e.is_active(), "it doesn't claim the board again");
    assert_eq!(e.cells["slow"].state, CellState::Stale, "nothing re-runs");
    assert!(
        !d.path().join(".recalc/running/slow").exists(),
        "no run marker written"
    );
}

#[test]
fn an_edited_config_applies_without_reopening_and_a_broken_one_keeps_the_last() {
    let (d, mut e) = engine();
    let mut watch = e.store.watch().unwrap();
    assert!(!e.config().agents.contains_key("mine"));
    std::fs::write(
        d.path().join(".recalc/config.toml"),
        "max_agents = 2\n[agents]\nmine = \"echo {task}\"\n",
    )
    .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(600));
    e.pump(&mut watch).unwrap();
    assert_eq!(e.config().max_agents, 2);
    assert!(
        e.config().agents.contains_key("mine"),
        "picked up without reopening"
    );
    assert!(e.activity().any(|a| a.text.contains("settings reloaded")));

    std::fs::write(d.path().join(".recalc/config.toml"), "max_agents = [oops\n").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(600));
    e.pump(&mut watch).unwrap();
    assert_eq!(
        e.config().max_agents,
        2,
        "a broken file keeps what was in force"
    );
    assert!(e
        .activity()
        .any(|a| a.text.contains("config.toml didn't load")));

    // The engine's own writes aren't news.
    std::fs::write(d.path().join(".recalc/config.toml"), "max_agents = 2\n").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(600));
    e.pump(&mut watch).unwrap();
    let reloads = |e: &Engine| {
        e.activity()
            .filter(|a| a.text.contains("settings reloaded"))
            .count()
    };
    let before = reloads(&e);
    e.set_budget(Some(1.0), Actor::Human).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(600));
    e.pump(&mut watch).unwrap();
    assert_eq!(
        reloads(&e),
        before,
        "a budget set from the app isn't logged as a reload"
    );
    assert_eq!(e.config().budget_usd, Some(1.0));
}

#[test]
fn an_agent_without_the_board_tools_isnt_told_to_use_them() {
    let (_d, mut e) = engine_with_agents(
        "[agents]\nplain = \"mine -p {task}\"\nwired = \"mine --mcp {mcp} {task}\"\n",
    );
    e.set("A1", "Status", Actor::Human).unwrap();
    for (agent, wants_tools) in [("plain", false), ("wired", true), ("claude", true)] {
        let cell = format!("{agent}_cell");
        e.set(&cell, &format!("@{agent}('Report status.')"), Actor::Human)
            .unwrap();
        e.set_answer_type(
            &cell,
            Some(crate::model::AnswerType {
                kind: crate::model::AnswerKind::Choice,
                options: vec!["done".into(), "partial".into(), "failed".into()],
                strict: true,
                allows_not_found: true,
            }),
        )
        .unwrap();
        let call = crate::agent::parse(&format!("{agent}('Report status.')")).unwrap();
        let task = e.agent_task(&cell, &call, false);
        for word in ["cite_cell", "get_cell"] {
            assert_eq!(
                task.contains(word),
                wants_tools,
                "{agent}: {word} in {task:?}"
            );
        }
        assert!(
            task.contains("print only the answer"),
            "{agent}: still told how to answer"
        );
        assert!(
            task.contains("exactly one of: done, partial, failed"),
            "{agent}: still told the answer type: {task:?}"
        );
    }
}

#[tokio::test]
async fn model_on_a_call_reaches_the_agent_and_the_model_that_ran_is_recorded() {
    let tools = tempfile::tempdir().unwrap();
    use std::os::unix::fs::PermissionsExt;
    // A claude that reports the model it was given, as Claude Code's modelUsage does.
    let claude = tools.path().join("claude");
    std::fs::write(&claude, "#!/bin/sh\nread -r line\nm=default\nwhile [ $# -gt 0 ]; do [ \"$1\" = --model ] && m=\"$2\"; shift; done\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"ran on %s\",\"total_cost_usd\":0.01,\"num_turns\":1,\"usage\":{\"input_tokens\":1,\"output_tokens\":1},\"modelUsage\":{\"%s\":{\"costUSD\":0.01}}}\\n' \"$m\" \"$m\"\n").unwrap();
    // A codex that doesn't say which model it ran.
    let codex = tools.path().join("codex");
    std::fs::write(&codex, "#!/bin/sh\ncat >/dev/null\nm=default\nwhile [ $# -gt 0 ]; do [ \"$1\" = --model ] && m=\"$2\"; shift; done\nprintf '{\"type\":\"thread.started\",\"thread_id\":\"t1\"}\\n{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"ran on %s\"}}\\n{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":1,\"output_tokens\":1}}\\n' \"$m\"\n").unwrap();
    for f in [&claude, &codex] {
        std::fs::set_permissions(f, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let (_d, mut e) = engine_with_agents(&format!(
        "[paths]\nclaude = \"{}\"\ncodex = \"{}\"\n[models]\nfast = \"claude-haiku-5-5\"\n",
        claude.display(),
        codex.display()
    ));
    e.set("B2", "@claude('Say hi.', model='fast')", Actor::Human)
        .unwrap();
    e.set(
        "B3",
        "@codex('Say hi.', model='gpt-5.6-luna')",
        Actor::Human,
    )
    .unwrap();
    e.set("B4", "@claude('Say hi.')", Actor::Human).unwrap();
    e.set("C2", "= {B2.model}", Actor::Human).unwrap();
    for n in ["B2", "B3", "B4"] {
        e.trigger(n, Actor::Human).unwrap();
    }
    e.drain().await.unwrap();
    assert_eq!(
        value(&e, "B2"),
        "ran on claude-haiku-5-5",
        "the alias resolved and reached claude"
    );
    assert_eq!(
        e.cells["B2"].usage.as_ref().unwrap().model.as_deref(),
        Some("claude-haiku-5-5")
    );
    assert_eq!(
        value(&e, "C2"),
        "claude-haiku-5-5",
        "a formula reads it as .model"
    );
    assert_eq!(value(&e, "B3"), "ran on gpt-5.6-luna");
    assert_eq!(
        e.cells["B3"].usage.as_ref().unwrap().model.as_deref(),
        Some("gpt-5.6-luna"),
        "an agent that doesn't report its model is recorded with the one asked for"
    );
    assert_eq!(value(&e, "B4"), "ran on default", "no model=, no flag");
}

#[tokio::test]
async fn a_watch_of_several_globs_reruns_on_any_of_them() {
    // `# watch: a b` was one glob with a space in it: it matched nothing and
    // the cell silently never re-ran.
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("dossiers/C01")).unwrap();
    std::fs::write(dir.path().join("dossiers/C01/a.md"), "one\n").unwrap();
    std::fs::write(dir.path().join("allow.txt"), "x\n").unwrap();
    let mut e = Engine::open(dir.path()).unwrap();
    let mut watch = e.store.watch().unwrap();
    e.set(
        "check",
        "$ cat dossiers/C01/a.md allow.txt | wc -l | tr -d ' ' # watch: dossiers/C01/** allow.txt",
        Actor::Cli,
    )
    .unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "check"), "2");
    e.pump(&mut watch).unwrap();
    // A change to the second glob's file re-runs it.
    std::fs::write(dir.path().join("allow.txt"), "x\ny\n").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while value(&e, "check") != "3" {
        assert!(
            std::time::Instant::now() < deadline,
            "stuck at {:?}",
            value(&e, "check")
        );
        e.pump(&mut watch).unwrap();
        e.drain().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    // A bad one among several is an error on the cell, saying which rule.
    e.set("bad", "$ true # watch: ok/** /abs/**", Actor::Cli)
        .unwrap();
    match &e.cells["bad"].state {
        CellState::Error(m) => assert!(m.contains("relative to the board"), "{m}"),
        other => panic!("expected an error, got {other:?}"),
    }
}

#[tokio::test]
async fn undoing_a_row_delete_brings_an_agents_answer_back_current() {
    let (_d, mut e) = engine_with_agents("[agents]\nfake = \"echo answered\"\n");
    e.set("A2", "one", Actor::Human).unwrap();
    e.set("A3", "two", Actor::Human).unwrap();
    e.set("B3", "@fake('about {A3}')", Actor::Human).unwrap();
    e.set("C2", "@fake('about {A3}')", Actor::Human).unwrap();
    e.trigger("B3", Actor::Human).unwrap();
    e.trigger("C2", Actor::Human).unwrap();
    e.drain().await.unwrap();
    assert_eq!(e.cells["B3"].state, CellState::Ok);
    let removed = e.delete(None, Axis::Rows, 3, 1, Actor::Human).unwrap();
    assert!(e.cells["C2"].source.as_deref().unwrap().contains("#REF!"));
    e.undelete(None, Axis::Rows, 3, 1, &removed, Actor::Human)
        .unwrap();
    // The inputs came back as they were, so neither answer is out of date.
    assert_eq!(value(&e, "B3"), "answered");
    assert_eq!(e.cells["B3"].state, CellState::Ok);
    assert_eq!(e.cells["C2"].source.as_deref(), Some("@fake('about {A3}')"));
    assert_eq!(e.cells["C2"].state, CellState::Ok);
    // A real change to the input still marks them.
    e.set("A3", "three", Actor::Human).unwrap();
    assert_eq!(e.cells["B3"].state, CellState::Stale);
    assert_eq!(e.cells["C2"].state, CellState::Stale);
}

#[test]
fn a_move_sees_what_another_process_wrote_a_moment_ago() {
    let dir = tempfile::tempdir().unwrap();
    let mut window = Engine::open(dir.path()).unwrap();
    let mut other = Engine::open(dir.path()).unwrap();
    window.set("A2", "one", Actor::Human).unwrap();
    window.set("B3", "= len({A2})", Actor::Human).unwrap();
    // `other` never pumped its watch: its mirror has neither cell.
    assert!(!other.cells.contains_key("B3"));
    other.insert(None, Axis::Rows, 2, 1, Actor::Cli).unwrap();
    let moved = other
        .store
        .get("B4")
        .unwrap()
        .expect("the cell moved, not lost");
    assert_eq!(moved.source.as_deref(), Some("= len({A3})"));
    assert_eq!(other.store.get("A3").unwrap().unwrap().value, "one");
    assert!(other.store.get("B3").unwrap().is_none());
}

#[test]
fn a_dead_sessions_status_doesnt_block_a_move() {
    let (_d, mut e) = engine_with_agents("[agents]\nfake = \"echo answered\"\n");
    e.set("B2", "@fake('x')", Actor::Human).unwrap();
    e.set("B2_status", "ended", Actor::System).unwrap();
    assert_eq!(e.live_session(), None);
    e.insert(None, Axis::Rows, 1, 1, Actor::Human).unwrap();
    assert!(e.cells.contains_key("B3"));
    if !crate::session::available() {
        // Without tmux nothing can vouch for the session, so the status stands.
        e.set("B3_status", "running", Actor::System).unwrap();
        assert_eq!(e.live_session().as_deref(), Some("B3"));
        let err = e.insert(None, Axis::Rows, 1, 1, Actor::Human).unwrap_err();
        assert!(err.to_string().contains("live session"), "{err}");
    }
}

// ---- refresh and review ----

/// A board whose agent `w` prints `<cell>.txt` from the board's folder.
fn refresh_board() -> (tempfile::TempDir, Engine) {
    engine_with_agents("[agents]\nw = \"cat $RECALC_AGENT.txt\"\n")
}

fn says(dir: &tempfile::TempDir, cell: &str, answer: &str) {
    std::fs::write(dir.path().join(format!("{cell}.txt")), answer).unwrap();
}

async fn refresh(e: &mut Engine, names: &[&str]) -> RunSelection {
    let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
    let out = if names.iter().any(|n| e.cell(n).unwrap().value.is_empty()) {
        // A first run: nothing to check yet.
        e.trigger_many(&names, Actor::Human, true)
    } else {
        e.check_many(&names, Actor::Human)
    };
    e.drain().await.unwrap();
    out
}

fn outcome(e: &Engine, name: &str) -> Outcome {
    e.last_refresh().unwrap().cells[name]
}

fn passage(file: &str, quote: &str) -> Cite {
    Cite {
        file: file.into(),
        quote: quote.into(),
        location: None,
        by: Actor::Agent("w".into()),
        at: 1,
        found: None,
    }
}

fn mark(kind: crate::model::MarkKind) -> Option<crate::model::Mark> {
    Some(crate::model::Mark {
        kind,
        note: None,
        by: Actor::Human,
        at: 1,
    })
}

#[test]
fn answers_that_only_look_different_are_the_same() {
    use super::refresh::same_answer as same;
    assert!(same("the parties\u{2019} notice", "the parties' notice."));
    assert!(same("one  \ntwo\n", "one\ntwo"));
    for (a, b) in [
        ("30 days", "60 days"),
        ("-5", "5"),
        ("- 5", "5"),
        ("C#", "C"),
        ("a_b", "ab"),
        ("10*3", "103"),
        ("#1", "1"),
        ("", "Yes"),
        ("1.5", "15"),
        ("ABC", "abc"),
        ("x**2", "x2"),
        ("`id`", "id"),
        ("  return t", "return t"),
        ("wait...", "wait.."),
    ] {
        assert!(!same(a, b), "{a:?} and {b:?} differ");
    }
}

#[tokio::test]
async fn a_refresh_keeps_what_stands_and_sets_the_old_answer_beside_a_new_one() {
    let (dir, mut e) = refresh_board();
    std::fs::write(dir.path().join("a.md"), "Notice is 30 days.").unwrap();
    for n in ["B2", "B3", "B4"] {
        says(&dir, n, "30 days");
        e.set(n, "@w('Notice?')", Actor::Cli).unwrap();
    }
    e.set("sum", "= {B2} & '/' & {B3}", Actor::Cli).unwrap();
    e.set("next", "@w('So? {B2}')", Actor::Cli).unwrap();
    says(&dir, "next", "fine");
    // Nothing to compare the first time: an ordinary run.
    refresh(&mut e, &["B2", "B3", "next"]).await;
    assert!(e.cell("B2").unwrap().before.is_none());
    assert!(e.last_refresh().is_none());
    e.set_cite("B2", Some(passage("a.md", "Notice is 30 days")))
        .unwrap();
    e.set_cite("B3", Some(passage("a.md", "Notice is 30 days")))
        .unwrap();
    let first = e.cell("B3").unwrap().provenance.clone();

    // Same words dressed up: the old text and passage stay, readers are current.
    says(&dir, "B2", "30 days.");
    says(&dir, "B3", "60 days");
    refresh(&mut e, &["B2"]).await;
    let b2 = e.cell("B2").unwrap();
    assert_eq!(b2.value, "30 days");
    assert_eq!(b2.cite.as_ref().unwrap().found, Some(true));
    assert!(b2.before.is_none() && b2.refreshing.is_none());
    assert_eq!(outcome(&e, "B2"), Outcome::Unchanged);
    assert_eq!(e.cell("next").unwrap().state, CellState::Ok);

    refresh(&mut e, &["B3"]).await;
    let b3 = e.cell("B3").unwrap();
    assert_eq!(b3.value, "60 days");
    assert!(b3.cite.is_none(), "the old passage doesn't back it");
    let before = b3.before.clone().unwrap();
    assert_eq!(before.value, "30 days");
    assert_eq!(before.cite.unwrap().file, "a.md");
    assert_eq!(before.provenance, first);
    assert_eq!(outcome(&e, "B3"), Outcome::Changed);
    assert_eq!(value(&e, "sum"), "30 days/60 days");

    // It survives a restart, and Put Back brings all of it back.
    drop(e);
    let mut e = Engine::open(dir.path()).unwrap();
    assert_eq!(
        e.cell("B3").unwrap().before.as_ref().unwrap().value,
        "30 days"
    );
    e.put_back("B3", Actor::Human).unwrap();
    let b3 = e.cell("B3").unwrap();
    assert_eq!((b3.value.as_str(), &b3.provenance), ("30 days", &first));
    assert_eq!(b3.cite.as_ref().unwrap().quote, "Notice is 30 days");
    let other = b3.before.clone().unwrap();
    assert_eq!((other.value.as_str(), other.restored), ("60 days", true));
    assert_eq!(value(&e, "sum"), "30 days/30 days");
    // Until it's settled, the new answer can come back the same way.
    e.put_back("B3", Actor::Human).unwrap();
    assert_eq!(value(&e, "sum"), "30 days/60 days");
    assert!(!e.cell("B3").unwrap().before.as_ref().unwrap().restored);
    e.put_back("B3", Actor::Human).unwrap();
    // Asked again after that, it's measured from the answer put back.
    says(&dir, "B3", "90 days");
    refresh(&mut e, &["B3"]).await;
    let b3 = e.cell("B3").unwrap();
    let before = b3.before.clone().unwrap();
    assert_eq!((before.value.as_str(), before.restored), ("30 days", false));
    e.keep_change("B3", Actor::Human).unwrap();
    assert!(e.cell("B3").unwrap().before.is_none());
    assert!(e.put_back("B3", Actor::Human).is_err());
    assert!(e.keep_change("B2", Actor::Human).is_err());
}

#[tokio::test]
async fn a_second_refresh_compares_with_the_answer_last_reviewed() {
    let (dir, mut e) = refresh_board();
    says(&dir, "B2", "one");
    e.set("B2", "@w('q')", Actor::Cli).unwrap();
    e.set("copy", "= {B2}", Actor::Cli).unwrap();
    refresh(&mut e, &["B2"]).await;
    says(&dir, "B2", "two");
    refresh(&mut e, &["B2"]).await;
    says(&dir, "B2", "three");
    refresh(&mut e, &["B2"]).await;
    assert_eq!(e.cell("B2").unwrap().before.as_ref().unwrap().value, "one");
    // Back to where it started: nothing to review, and readers follow.
    says(&dir, "B2", "one.");
    refresh(&mut e, &["B2"]).await;
    let c = e.cell("B2").unwrap();
    assert_eq!((c.value.as_str(), c.before.is_none()), ("one", true));
    assert_eq!(value(&e, "copy"), "one");
    // Undo of a decision returns to the open review.
    says(&dir, "B2", "four");
    refresh(&mut e, &["B2"]).await;
    let open = e.answer_state("B2").unwrap();
    e.put_back("B2", Actor::Human).unwrap();
    assert_eq!(value(&e, "copy"), "one");
    e.set_answer_state("B2", open).unwrap();
    let c = e.cell("B2").unwrap();
    assert_eq!(c.before.as_ref().unwrap().value, "one");
    assert_eq!(value(&e, "copy"), "four");
    e.keep_change("B2", Actor::Human).unwrap();
    assert_eq!(value(&e, "B2"), "four");
    assert!(e.cell("B2").unwrap().before.is_none());
    // A new question has no old answer to compare with.
    says(&dir, "B2", "five");
    refresh(&mut e, &["B2"]).await;
    e.set("B2", "@w('another question')", Actor::Human).unwrap();
    assert!(e.cell("B2").unwrap().before.is_none());
}

#[tokio::test]
async fn a_refresh_asks_verified_cells_but_holds_what_they_say() {
    use crate::model::MarkKind::Verified;
    let (dir, mut e) = refresh_board();
    std::fs::write(dir.path().join("a.md"), "Cap is 5.").unwrap();
    says(&dir, "B2", "5");
    e.set("B2", "@w('cap')", Actor::Cli).unwrap();
    refresh(&mut e, &["B2"]).await;
    e.set_cite("B2", Some(passage("a.md", "Cap is 5"))).unwrap();
    e.set_mark("B2", mark(Verified)).unwrap();
    refresh(&mut e, &["B2"]).await;
    assert_eq!(outcome(&e, "B2"), Outcome::Unchanged);
    says(&dir, "B2", "7");
    refresh(&mut e, &["B2"]).await;
    refresh(&mut e, &["B2"]).await; // asked twice, suggested once
    let c = e.cell("B2").unwrap();
    assert_eq!((c.value.as_str(), &c.state), ("5", &CellState::Ok));
    assert_eq!(c.cite.as_ref().unwrap().quote, "Cap is 5");
    assert!(c.before.is_none() && c.verified());
    assert_eq!(c.pending_suggestions.len(), 1);
    assert_eq!(outcome(&e, "B2"), Outcome::Held);
    // Adopting it keeps the prompt, so the cell can be asked again.
    e.adopt_suggestion("B2", "7", Actor::Human).unwrap();
    let c = e.cell("B2").unwrap();
    assert_eq!(c.value, "7");
    assert_eq!(c.source.as_deref(), Some("@w('cap')"));
    assert!(c.pending_suggestions.is_empty());
}

#[tokio::test]
async fn a_run_that_fails_or_is_stopped_keeps_the_answer_and_its_passage() {
    let (dir, mut e) = engine_with_agents(
        "[agents]\nw = \"cat $RECALC_AGENT.txt\"\nslow = \"sleep 30; echo late\"\n",
    );
    std::fs::write(dir.path().join("a.md"), "Cap is 5.").unwrap();
    says(&dir, "B2", "5");
    e.set("B2", "@w('cap')", Actor::Cli).unwrap();
    refresh(&mut e, &["B2"]).await;
    e.set_cite("B2", Some(passage("a.md", "Cap is 5"))).unwrap();
    std::fs::remove_file(dir.path().join("B2.txt")).unwrap();
    for plain in [true, false] {
        if plain {
            e.trigger("B2", Actor::Human).unwrap();
            e.drain().await.unwrap();
        } else {
            refresh(&mut e, &["B2"]).await;
            assert_eq!(outcome(&e, "B2"), Outcome::Failed);
        }
        let c = e.cell("B2").unwrap();
        assert!(matches!(c.state, CellState::Error(_)), "{:?}", c.state);
        assert_eq!(c.value, "5");
        assert_eq!(c.cite.as_ref().unwrap().quote, "Cap is 5");
        assert!(c.before.is_none() && c.refreshing.is_none());
    }
    // Stopped mid-run, in this process or with it.
    let mut meta = e.cell("B2").unwrap().clone();
    meta.source = Some("@slow('cap')".into());
    meta.state = CellState::Ok;
    std::fs::write(dir.path().join(".recalc/defs/B2"), "@slow('cap')").unwrap();
    e.store.set_state(&meta).unwrap();
    e.put(meta);
    e.trigger("B2", Actor::Human).unwrap();
    assert_eq!(e.cell("B2").unwrap().state, CellState::Computing);
    assert!(e.cell("B2").unwrap().cite.is_none());
    e.stop("B2", Actor::Human).unwrap();
    let on_disk = e.store.get("B2").unwrap().unwrap();
    for c in [e.cell("B2").unwrap(), &on_disk] {
        assert_eq!(c.value, "5");
        assert_eq!(c.cite.as_ref().unwrap().quote, "Cap is 5");
        assert!(c.refreshing.is_none());
    }
    assert_eq!(outcome(&e, "B2"), Outcome::Stopped);
    let mut c = on_disk;
    c.state = CellState::Computing;
    c.refreshing = Some(crate::model::Refreshing {
        at: 1,
        shown: true,
        cite: c.cite.take(),
    });
    e.store.set_state(&c).unwrap();
    drop(e);
    std::fs::create_dir_all(dir.path().join(".recalc/running")).unwrap();
    std::fs::write(dir.path().join(".recalc/running/B2"), "999999").unwrap();
    let e = Engine::open(dir.path()).unwrap();
    let c = e.cell("B2").unwrap();
    assert_eq!(c.state, CellState::Stale);
    assert!(c.refreshing.is_none());
    assert_eq!(c.cite.as_ref().unwrap().quote, "Cap is 5");
}

#[tokio::test]
async fn a_refreshed_chain_answers_from_the_new_values() {
    let (dir, mut e) = engine_with_agents(
        "[agents]\nw = \"cat $RECALC_AGENT.txt\"\necho = \"cat .recalc/cells/A1\"\n",
    );
    says(&dir, "A1", "old");
    e.set("A1", "@w('q')", Actor::Cli).unwrap();
    e.set("B1", "@echo('{A1}')", Actor::Cli).unwrap();
    refresh(&mut e, &["B1", "A1"]).await;
    assert_eq!(value(&e, "B1"), "old");
    says(&dir, "A1", "new");
    refresh(&mut e, &["B1", "A1"]).await;
    assert_eq!(value(&e, "B1"), "new");
    assert_eq!(e.cell("B1").unwrap().before.as_ref().unwrap().value, "old");
    // Putting the first back leaves the one built on it out of date.
    e.put_back("A1", Actor::Human).unwrap();
    assert_eq!(e.cell("B1").unwrap().state, CellState::Stale);
}

#[tokio::test]
async fn only_a_check_shows_the_agent_its_last_answer() {
    let (dir, mut e) = refresh_board();
    says(&dir, "B2", "30 days");
    e.set("B2", "@w('Notice?')", Actor::Cli).unwrap();
    refresh(&mut e, &["B2"]).await;
    let call = crate::agent::parse("w('Notice?')").unwrap();
    assert!(!e
        .agent_task("B2", &call, false)
        .contains("Recorded answer:"));
    e.cells.get_mut("B2").unwrap().refreshing = Some(crate::model::Refreshing {
        at: 1,
        shown: true,
        cite: None,
    });
    assert!(e
        .agent_task("B2", &call, false)
        .contains("Recorded answer: 30 days"));
    assert!(!e.agent_task("B2", &call, true).contains("Recorded answer:"));
    // A plain run is the prompt as written, though the answers are compared.
    // So is a check when the question or its inputs have moved on.
    for stale in [false, true] {
        says(&dir, "B2", if stale { "90 days" } else { "60 days" });
        let cell = e.cells.get_mut("B2").unwrap();
        cell.refreshing = None;
        if stale {
            cell.state = CellState::Stale;
            e.check_many(&["B2".to_string()], Actor::Human);
        } else {
            e.trigger("B2", Actor::Human).unwrap();
        }
        assert!(!e
            .agent_task("B2", &call, false)
            .contains("Recorded answer:"));
        e.drain().await.unwrap();
        assert_eq!(
            e.cell("B2").unwrap().before.as_ref().unwrap().value,
            "30 days"
        );
    }
    e.check_many(&["B2".to_string()], Actor::Human);
    assert!(e
        .agent_task("B2", &call, false)
        .contains("Recorded answer: 90 days"));
    e.drain().await.unwrap();
    // A flag already asks for another look; "repeat it if right" would undercut it.
    e.cells.get_mut("B2").unwrap().mark = mark(crate::model::MarkKind::Flagged);
    let task = e.agent_task("B2", &call, false);
    assert!(task.contains("flagged") && !task.contains("Recorded answer:"));
}

#[tokio::test]
async fn an_agent_that_answers_its_own_cell_during_a_refresh_settles_it() {
    for verified in [false, true] {
        for (answer, want) in [
            ("5.", Outcome::Unchanged),
            (
                "7",
                if verified {
                    Outcome::Held
                } else {
                    Outcome::Changed
                },
            ),
        ] {
            let (dir, mut e) = engine_with_agents(
                "[agents]\nw = \"cat $RECALC_AGENT.txt; test -e wait && sleep 1; true\"\n",
            );
            says(&dir, "B2", "5");
            e.set("B2", "@w('cap')", Actor::Cli).unwrap();
            e.set("next", "@w('{B2}')", Actor::Cli).unwrap();
            says(&dir, "next", "x");
            refresh(&mut e, &["B2", "next"]).await;
            if verified {
                e.set_mark("B2", mark(crate::model::MarkKind::Verified))
                    .unwrap();
            }
            std::fs::write(dir.path().join("wait"), "").unwrap();
            says(&dir, "B2", "I have updated the cell");
            e.trigger("B2", Actor::Human).unwrap();
            // The agent's own `recalc mcp`, a second process on the board.
            let mut mcp = Engine::open(dir.path()).unwrap();
            assert!(!mcp.active);
            mcp.set("B2", answer, Actor::Agent("B2".into())).unwrap();
            e.reconcile("B2").unwrap();
            e.drain().await.unwrap();
            let c = e.cell("B2").unwrap();
            let shown = if want == Outcome::Changed { "7" } else { "5" };
            assert_eq!((c.value.as_str(), &c.state), (shown, &CellState::Ok));
            assert_eq!(outcome(&e, "B2"), want, "verified {verified}, {answer}");
            assert_eq!(c.before.is_some(), want == Outcome::Changed);
            assert_eq!(
                c.pending_suggestions.len(),
                usize::from(want == Outcome::Held)
            );
            assert!(c.refreshing.is_none());
            e.reconcile("next").unwrap();
            let next = &e.cell("next").unwrap().state;
            assert_eq!(*next == CellState::Stale, want == Outcome::Changed);
        }
    }
}

#[tokio::test]
async fn a_change_waiting_for_review_moves_with_its_row() {
    let (dir, mut e) = refresh_board();
    says(&dir, "B2", "one");
    e.set("B2", "@w('q')", Actor::Cli).unwrap();
    refresh(&mut e, &["B2"]).await;
    says(&dir, "B2", "two");
    refresh(&mut e, &["B2"]).await;
    e.insert(None, Axis::Rows, 1, 1, Actor::Human).unwrap();
    e.put_back("B3", Actor::Human).unwrap();
    assert_eq!(value(&e, "B3"), "one");
}

/// A board from somewhere else: its commands, timers, queued agents and own
/// programs all wait for the person (`trust`).
#[tokio::test]
async fn a_held_board_runs_nothing_until_allowed() {
    let dir = tempfile::tempdir().unwrap();
    {
        let mut e = Engine::open(dir.path()).unwrap();
        e.set("A1", "1", Actor::Human).unwrap();
        e.set("B1", "$ touch ran.txt; echo got {A1}", Actor::Human)
            .unwrap();
        e.set(
            "B2",
            "$ touch ticked.txt; echo t # every: 100",
            Actor::Human,
        )
        .unwrap();
        e.set("C1", "@mine('go')", Actor::Human).unwrap();
        e.drain().await.unwrap();
        // Left queued by a process that has gone: another engine would adopt it.
        let mut queued = e.cells["C1"].clone();
        queued.state = CellState::Queued;
        e.store.set_state(&queued).unwrap();
        e.shutdown();
    }
    std::fs::write(
        dir.path().join(".recalc/config.toml"),
        "[agents]\nmine = \"touch agent.txt; echo hi\"\n",
    )
    .unwrap();
    let ran = |f: &str| dir.path().join(f).exists();
    for f in ["ran.txt", "ticked.txt"] {
        let _ = std::fs::remove_file(dir.path().join(f));
    }

    let mut e = Engine::open_held(dir.path()).unwrap();
    let mut watch = e.watch().unwrap();
    assert_eq!(e.own_programs(), ["mine = touch agent.txt; echo hi"]);
    let pump = |e: &mut Engine, watch: &mut crate::store::Watch| {
        for _ in 0..8 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            e.pump(watch).unwrap();
        }
    };
    pump(&mut e, &mut watch);
    // It can be edited, and what reads the edit waits instead of running.
    e.set("A1", "2", Actor::Human).unwrap();
    e.set("B3", "$ touch new.txt", Actor::Human).unwrap();
    e.drain().await.unwrap();
    pump(&mut e, &mut watch);
    assert!(e.trigger("B1", Actor::Human).is_err());
    assert!(e.trigger("C1", Actor::Human).is_err());
    assert!(e
        .trigger_many(&["B1".into(), "C1".into()], Actor::Human, true)
        .ran
        .is_empty());
    e.drain().await.unwrap();
    assert_eq!(
        ["ran.txt", "ticked.txt", "agent.txt", "new.txt"].map(ran),
        [false; 4]
    );
    assert_eq!(e.cells["B1"].state, CellState::Stale);
    assert_eq!(e.cells["B1"].value, "got 1", "the last answer still shows");

    e.allow().unwrap();
    e.drain().await.unwrap();
    pump(&mut e, &mut watch);
    e.drain().await.unwrap();
    assert_eq!(value(&e, "B1"), "got 2", "what was waiting ran");
    assert!(ran("ticked.txt"), "its timer started");
    assert!(ran("new.txt"));
    assert!(!ran("agent.txt"), "nobody here asked for the agent run");
    assert_eq!(e.cells["C1"].state, CellState::Stale);
    e.trigger("C1", Actor::Human).unwrap();
    e.drain().await.unwrap();
    assert_eq!(value(&e, "C1"), "hi");
}

/// Undo brings an agent's answer back with everything on it, whatever the edit
/// was, and says it's current only while its inputs are what they were.
#[tokio::test]
async fn undo_brings_an_answer_back_whole() {
    let (_d, mut e) = engine_with_agents("[agents]\nmine = \"echo answer; echo x >> runs.txt\"\n");
    let runs = |e: &Engine| {
        std::fs::read_to_string(e.dir().join("runs.txt")).map_or(0, |s| s.lines().count())
    };
    e.set("A1", "lease.pdf", Actor::Human).unwrap();
    e.set("B1", "@mine('read {A1}')", Actor::Human).unwrap();
    e.set("C1", "= {B1} & '!'", Actor::Human).unwrap();
    e.trigger("B1", Actor::Human).unwrap();
    e.drain().await.unwrap();
    let flag = crate::model::Mark {
        kind: crate::model::MarkKind::Flagged,
        note: Some("check the date".into()),
        by: Actor::Human,
        at: 1,
    };
    e.set_mark("B1", Some(flag.clone())).unwrap();
    let whole = |e: &Engine, how: &str| {
        let c = &e.cells["B1"];
        assert_eq!(c.value, "answer", "{how}");
        assert_eq!(c.state, CellState::Ok, "{how}");
        assert_eq!(c.mark, Some(flag.clone()), "{how}");
        assert_eq!(c.source.as_deref(), Some("@mine('read {A1}')"), "{how}");
        assert_eq!(value(e, "C1"), "answer!", "{how}");
        // On disk too, for the next open.
        let disk = e.store.get("B1").unwrap().unwrap();
        assert_eq!((disk.value, disk.state), (c.value.clone(), c.state.clone()));
    };
    whole(&e, "to begin with");
    let block = [vec![Some("x".to_string()), Some("y".to_string())]];

    // With its input, in one edit; then by itself in each way there is.
    type Edit<'a> = (&'a str, Box<dyn Fn(&mut Engine) -> Vec<Was> + 'a>);
    let edits: Vec<Edit> = vec![
        (
            "delete both",
            Box::new(|e| {
                e.delete_many(&["A1".into(), "B1".into()], Actor::Human)
                    .unwrap()
            }),
        ),
        (
            "paste values over both",
            Box::new(|e| e.paste_values("A1", &block, Actor::Human).unwrap()),
        ),
        (
            "paste cells over both",
            Box::new(|e| e.paste_sources("A1", "A1", &block, Actor::Human).unwrap()),
        ),
        (
            "type over it",
            Box::new(|e| {
                let was = vec![e.was("B1")];
                e.set("B1", "typed", Actor::Human).unwrap();
                was
            }),
        ),
        (
            "change its question",
            Box::new(|e| {
                let was = vec![e.was("B1")];
                e.set("B1", "@mine('something else')", Actor::Human)
                    .unwrap();
                was
            }),
        ),
        (
            "fill over it",
            Box::new(|e| e.fill("A1", "B1", Fill::Right, Actor::Human).unwrap()),
        ),
    ];
    for (how, edit) in &edits {
        let was = edit(&mut e);
        let after = e.content("B1");
        assert_ne!(after.as_deref(), Some("@mine('read {A1}')"), "{how}");
        let redo = e.restore(&was, Actor::Human).unwrap();
        whole(&e, how);
        let undo = e.restore(&redo, Actor::Human).unwrap();
        assert_eq!(e.content("B1"), after, "redo: {how}");
        e.restore(&undo, Actor::Human).unwrap();
        whole(&e, how);
    }
    e.drain().await.unwrap();
    assert_eq!(runs(&e), 1, "nothing ran again");

    // Its input moved on meanwhile: the answer is back, and out of date.
    let was = e.delete_many(&["B1".into()], Actor::Human).unwrap();
    e.set("A1", "other.pdf", Actor::Cli).unwrap();
    e.restore(&was, Actor::Human).unwrap();
    assert_eq!(value(&e, "B1"), "answer");
    assert_eq!(e.cells["B1"].state, CellState::Stale);

    // Deleted while it ran: that run is gone, so it waits to be run.
    e.trigger("B1", Actor::Human).unwrap();
    let was = e.delete_many(&["B1".into()], Actor::Human).unwrap();
    e.restore(&was, Actor::Human).unwrap();
    assert_eq!(e.cells["B1"].state, CellState::Stale);
    e.drain().await.unwrap();
    assert_eq!(e.cells["B1"].state, CellState::Stale);
}

/// A sign-off belongs to the answer that was signed.
#[tokio::test]
async fn undo_does_not_carry_a_sign_off_to_another_answer() {
    let (_d, mut e) = engine();
    e.set("A1", "old", Actor::Human).unwrap();
    let was = vec![e.was("A1")];
    e.set("A1", "new", Actor::Human).unwrap();
    let verified = crate::model::Mark {
        kind: crate::model::MarkKind::Verified,
        note: None,
        by: Actor::Human,
        at: 1,
    };
    e.set_mark("A1", Some(verified)).unwrap();
    let redo = e.restore(&was, Actor::Human).unwrap();
    assert_eq!(value(&e, "A1"), "old");
    assert!(!e.cells["A1"].verified());
    e.restore(&redo, Actor::Human).unwrap();
    assert_eq!(value(&e, "A1"), "new");
    assert!(e.cells["A1"].verified(), "redo brings its sign-off back");
}

/// A range typed without braces moves exactly as one with them.
/// A share of a total and a times table: `B$9` holds its row, `$A2` its column.
#[tokio::test]
async fn half_anchored_cells_fill_and_follow_rows() {
    let (_d, mut e) = engine();
    for (n, v) in [
        ("B2", "10"),
        ("B3", "30"),
        ("B4", "=SUM(B2:B3)"),
        ("C2", "=B2/B$4"),
        ("F1", "2"),
        ("G1", "3"),
        ("E2", "5"),
        ("E3", "7"),
        ("F2", "=$E2*F$1"),
    ] {
        e.set(n, v, Actor::Human).unwrap();
    }
    e.fill("C2", "C3", Fill::Down, Actor::Human).unwrap();
    e.fill("F2", "G2", Fill::Right, Actor::Human).unwrap();
    e.fill("F2", "G3", Fill::Down, Actor::Human).unwrap();
    let get = |e: &Engine, n: &str| {
        e.cell(n)
            .map(|c| (c.source.clone().unwrap_or_default(), c.value.clone()))
            .unwrap()
    };
    assert_eq!(get(&e, "C3"), ("=B3/B$4".into(), "0.75".into()));
    assert_eq!(get(&e, "G3"), ("=$E3*G$1".into(), "21".into()));
    e.insert(None, Axis::Rows, 1, 1, Actor::Human).unwrap();
    assert_eq!(get(&e, "C4"), ("=B4/B$5".into(), "0.75".into()));
    assert_eq!(get(&e, "G4"), ("=$E4*G$2".into(), "21".into()));
}

#[test]
fn bare_ranges_move_like_braced_ones() {
    let bodies = [
        "B2:B9",
        "$B$2:C9",
        "B5:B6",
        "Notes!A5:A6",
        "'My N'!B2:$C$7",
        "B5",
        "D9",
    ];
    for body in bodies {
        for del in [true, false] {
            for (at, n) in [(1, 1), (2, 1), (5, 2), (4, 4), (9, 1), (20, 1)] {
                let cell = |c: u32, r: u32| match del {
                    true if (at..at + n).contains(&r) => None,
                    true if r >= at + n => Some((c, r - n)),
                    false if r >= at => Some((c, r + n)),
                    _ => Some((c, r)),
                };
                let corner = |c: u32, r: u32, _: bool, far: bool| match del {
                    true if r >= at + n => (c, r - n),
                    true if r >= at => (c, if far { at - 1 } else { at }),
                    false if r >= at => (c, r + n),
                    _ => (c, r),
                };
                for sheet in [None, Some("Notes")] {
                    let on = |s: Option<&str>| s == sheet;
                    let go = |src: String| remap_refs(&src, &cell, &corner, &on);
                    let braced = go(format!("=SUM({{{body}}})+1"));
                    let bare = go(format!("=SUM({body})+1"));
                    assert_eq!(
                        bare,
                        braced.replace(['{', '}'], ""),
                        "{body} {del} {at} {n}"
                    );
                }
            }
        }
        let (bare, braced) = (format!("=SUM({body})"), format!("=SUM({{{body}}})"));
        for (c, r) in [(0, 3), (2, 0), (-1, -1), (0, -9)] {
            assert_eq!(
                shift_refs(&bare, c, r),
                shift_refs(&braced, c, r).replace(['{', '}'], "")
            );
        }
        for to in [Some("Q 3"), None] {
            assert_eq!(
                structure::retarget_sheet(&bare, "notes", to),
                structure::retarget_sheet(&braced, "notes", to).replace(['{', '}'], "")
            );
        }
    }
}

#[tokio::test]
async fn excel_formulas_follow_their_cells() {
    let (_d, mut e) = engine();
    for (n, v) in [
        ("A2", "Desk"),
        ("A3", "Chair"),
        ("B2", "250"),
        ("B3", "100"),
        ("D1", "10%"),
    ] {
        e.set(n, v, Actor::Human).unwrap();
    }
    e.set("B4", "=SUM(B2:B3)*(1+$D$1)", Actor::Human).unwrap();
    e.set("C2", "=VLOOKUP(\"chair\",$A$2:$B$3,2,FALSE)", Actor::Human)
        .unwrap();
    assert_eq!(
        (value(&e, "B4"), value(&e, "C2")),
        ("385".into(), "100".into())
    );
    e.set("B3", "200", Actor::Human).unwrap();
    assert_eq!(
        (value(&e, "B4"), value(&e, "C2")),
        ("495".into(), "200".into())
    );
    // A row inside the range is in the range.
    e.insert(None, Axis::Rows, 3, 1, Actor::Human).unwrap();
    e.set("B3", "50", Actor::Human).unwrap();
    assert_eq!(e.content("B5").as_deref(), Some("=SUM(B2:B4)*(1+$D$1)"));
    assert_eq!(value(&e, "B5"), "550");
    e.fill("B5", "C5", Fill::Right, Actor::Human).unwrap();
    assert_eq!(e.content("C5").as_deref(), Some("=SUM(C2:C4)*(1+$D$1)"));
    // The rows it was over go, and it says so.
    e.delete(None, Axis::Rows, 2, 3, Actor::Human).unwrap();
    assert_eq!(e.content("B2").as_deref(), Some("=SUM(#REF!)*(1+$D$1)"));
    assert!(matches!(&e.cells["B2"].state, CellState::Error(m) if m.contains("deleted")));
}

/// IFERROR knows a formula or agent that went wrong, whatever the cell keeps.
#[tokio::test]
async fn iferror_sees_a_cell_that_went_wrong() {
    let (_d, mut e) = engine_with_agents("[agents]\nmine = \"exit 1\"\n");
    e.set("A1", "4", Actor::Human).unwrap();
    e.set("B1", "=8/A1", Actor::Human).unwrap();
    e.set("C1", "=IFERROR(B1*10, \"check\")", Actor::Human)
        .unwrap();
    assert_eq!(value(&e, "C1"), "20");
    e.set("A1", "0", Actor::Human).unwrap();
    assert_eq!(value(&e, "B1"), "2", "as ever");
    assert_eq!(value(&e, "C1"), "check");
    e.set("A1", "2", Actor::Human).unwrap();
    assert_eq!(value(&e, "C1"), "40");
    // An agent run that failed; until then, the formula waits for it.
    e.set("E1", "@mine('go')", Actor::Human).unwrap();
    e.set("F1", "=IFERROR(E1+1, \"no answer\")", Actor::Human)
        .unwrap();
    assert_eq!(e.cells["F1"].state, CellState::Stale);
    e.trigger("E1", Actor::Human).unwrap();
    e.drain().await.unwrap();
    assert!(matches!(e.cells["E1"].state, CellState::Error(_)));
    assert_eq!(value(&e, "F1"), "no answer");
}

/// Formulas over today's date move on with the day, and only when they do.
#[tokio::test]
async fn today_moves_on_with_the_day() {
    let (d, mut e) = engine();
    let mut watch = e.watch().unwrap();
    e.set("A1", "=TODAY()", Actor::Human).unwrap();
    e.set(
        "B1",
        "=IF(A1>DATE(2020,1,1),\"open\",\"shut\")",
        Actor::Human,
    )
    .unwrap();
    e.set("C1", "@claude('it is {A1}')", Actor::Human).unwrap();
    let today = expr::dates::iso(expr::dates::today());
    assert_eq!(
        (value(&e, "A1"), value(&e, "B1")),
        (today.clone(), "open".into())
    );
    // The same day: an answer that read the date stays current.
    e.cells.get_mut("C1").unwrap().state = CellState::Ok;
    e.store.set_state(&e.cells["C1"]).unwrap();
    e.pump(&mut watch).unwrap();
    assert_eq!(e.cells["C1"].state, CellState::Ok);
    e.shutdown();
    drop((e, watch));
    // Opened another day.
    std::fs::write(d.path().join(".recalc/cells/A1"), "2019-12-31").unwrap();
    let mut e = Engine::open(d.path()).unwrap();
    let mut watch = e.watch().unwrap();
    assert_eq!(value(&e, "A1"), "2019-12-31");
    e.pump(&mut watch).unwrap();
    assert_eq!(value(&e, "A1"), today);
    assert_eq!(e.cells["C1"].state, CellState::Stale);
}

/// Another process may delete a cell while it runs: an agent, `git checkout`.
#[tokio::test]
async fn a_cell_deleted_on_disk_while_it_runs_stops_quietly() {
    let (d, mut e) =
        engine_with_agents("[agents]\nmine = \"echo x >> started; sleep 2; echo late >> done\"\n");
    let mut watch = e.watch().unwrap();
    e.set("A1", "@mine('go')", Actor::Human).unwrap();
    e.set("B1", "=A1&'!'", Actor::Human).unwrap();
    e.trigger("A1", Actor::Human).unwrap();
    for _ in 0..100 {
        if d.path().join("started").exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    Store::open(d.path()).unwrap().delete("A1").unwrap();
    for _ in 0..150 {
        e.pump(&mut watch).unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(!e.cells.contains_key("A1"), "it stays deleted");
    assert_eq!(e.agents_running, 0);
    assert!(!d.path().join("done").exists(), "its run was stopped");
    // The place is free for another.
    e.set("A1", "2", Actor::Human).unwrap();
    assert_eq!(value(&e, "B1"), "2!");
}

/// An agent that logs each run and prints `answers.json` for a shared one.
/// A run of one cell gets a plain answer.
fn row_agents(extra: &str) -> (tempfile::TempDir, Engine) {
    let (dir, e) = engine_with_agents(&format!(
        "max_agents = 1\n[agents]\nrow = \"echo run >> runs.log; printf %s {{task}} > task.txt; {extra} if grep -q 'Task 2' task.txt; then cat answers.json; else echo alone; fi\"\n"
    ));
    std::fs::write(
        dir.path().join("answers.json"),
        r#"Here you go: {"B2": "Yes", "C2": 60, "D2": "Ohio"}"#,
    )
    .unwrap();
    (dir, e)
}

fn runs(dir: &tempfile::TempDir) -> usize {
    std::fs::read_to_string(dir.path().join("runs.log"))
        .unwrap_or_default()
        .lines()
        .count()
}

fn names(of: &[&str]) -> Vec<String> {
    of.iter().map(|s| s.to_string()).collect()
}

#[tokio::test]
async fn a_rows_questions_share_one_run() {
    let (dir, mut e) = row_agents("");
    e.set("A2", "a.txt", Actor::Human).unwrap();
    for (c, q) in [("B2", "first?"), ("C2", "second?"), ("D2", "third?")] {
        e.set(c, &format!("@row('{q} {{$A2}}', per='row')"), Actor::Human)
            .unwrap();
    }
    let all = names(&["B2", "C2", "D2"]);
    let ran = e.trigger_many(&all, Actor::Human, false);
    assert_eq!(ran.ran, all);
    assert_eq!(e.agent_load(), (1, 0), "one agent has all three");
    e.drain().await.unwrap();
    assert_eq!(runs(&dir), 1);
    assert_eq!(e.cells["B2"].value, "Yes");
    assert_eq!(e.cells["C2"].value, "60");
    assert_eq!(e.cells["D2"].value, "Ohio");
    let task = std::fs::read_to_string(dir.path().join("task.txt")).unwrap();
    for part in ["for cell C2:\nsecond? a.txt", "cells B2, C2, D2"] {
        assert!(task.contains(part), "{part:?} in {task}");
    }

    // One cell on its own runs as it always has.
    e.trigger("C2", Actor::Human).unwrap();
    e.drain().await.unwrap();
    assert_eq!((runs(&dir), e.cells["C2"].value.as_str()), (2, "alone"));
}

#[tokio::test]
async fn cells_without_per_row_keep_a_run_each() {
    let (dir, mut e) = row_agents("");
    for c in ["B2", "C2"] {
        e.set(c, "@row('q')", Actor::Human).unwrap();
    }
    e.set("D2", "@row('q', per='row')", Actor::Human).unwrap();
    e.set("D3", "@row('q', per='row')", Actor::Human).unwrap();
    e.trigger_many(&names(&["B2", "C2", "D2", "D3"]), Actor::Human, false);
    e.drain().await.unwrap();
    assert_eq!(runs(&dir), 4, "nothing to share, another row included");
}

#[tokio::test]
async fn an_answer_missing_from_a_rows_run_is_the_only_gap() {
    let (dir, mut e) = row_agents("");
    std::fs::write(dir.path().join("answers.json"), r#"{"B2": "Yes"}"#).unwrap();
    for c in ["B2", "C2"] {
        e.set(c, "@row('q', per='row')", Actor::Human).unwrap();
    }
    let all = names(&["B2", "C2"]);
    e.trigger_many(&all, Actor::Human, false);
    e.drain().await.unwrap();
    assert_eq!(e.cells["B2"].state, CellState::Ok);
    assert!(
        matches!(&e.cells["C2"].state, CellState::Error(m) if m.contains("not this one")),
        "{:?}",
        e.cells["C2"].state
    );
    // Running the row again asks only for what's missing.
    let again = e.trigger_many(&all, Actor::Human, false);
    assert_eq!(again.ran, names(&["C2"]));
    e.drain().await.unwrap();
    assert_eq!(e.cells["C2"].value, "alone");
}

#[tokio::test]
async fn a_question_about_another_answer_waits_for_it() {
    let (dir, mut e) = row_agents("");
    e.set("B2", "@row('q', per='row')", Actor::Human).unwrap();
    e.set("C2", "@row('q', per='row')", Actor::Human).unwrap();
    e.set("D2", "@row('is {B2} right?', per='row')", Actor::Human)
        .unwrap();
    e.trigger_many(&names(&["B2", "C2", "D2"]), Actor::Human, false);
    e.drain().await.unwrap();
    assert_eq!(runs(&dir), 2);
    assert_eq!(e.cells["D2"].value, "alone");
    let task = std::fs::read_to_string(dir.path().join("task.txt")).unwrap();
    assert!(task.contains("is Yes right?"), "{task}");
}

#[tokio::test]
async fn stopping_one_cell_of_a_shared_run_spares_the_rest() {
    let (dir, mut e) = row_agents("sleep 0.5;");
    for c in ["B2", "C2", "D2"] {
        e.set(c, "@row('q', per='row')", Actor::Human).unwrap();
    }
    let all = names(&["B2", "C2", "D2"]);
    e.trigger_many(&all, Actor::Human, false);
    // The cell the run reports under is no different from the others.
    assert!(e.stop("B2", Actor::Human).unwrap());
    e.drain().await.unwrap();
    assert_eq!(e.cells["B2"].state, CellState::Stale);
    assert_eq!(e.cells["B2"].value, "");
    assert_eq!(e.cells["C2"].value, "60");
    assert_eq!(e.cells["D2"].value, "Ohio");

    // All of them stopped, the program is too.
    let (_d, mut e) = row_agents("sleep 20;");
    for c in ["B2", "C2"] {
        e.set(c, "@row('q', per='row')", Actor::Human).unwrap();
    }
    e.trigger_many(&names(&["B2", "C2"]), Actor::Human, false);
    let started = std::time::Instant::now();
    assert_eq!(e.stop_all(Actor::Human).unwrap(), 2);
    e.drain().await.unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
    drop(dir);
}

#[tokio::test]
async fn a_shared_run_that_fails_says_so_on_every_cell() {
    let (_d, mut e) =
        engine_with_agents("[agents]\nghost = \"no-such-binary-for-recalc {task}\"\n");
    for c in ["B2", "C2"] {
        e.set(c, "@ghost('q', per='row')", Actor::Human).unwrap();
    }
    e.trigger_many(&names(&["B2", "C2"]), Actor::Human, false);
    e.drain().await.unwrap();
    for c in ["B2", "C2"] {
        assert!(
            matches!(&e.cells[c].state, CellState::Error(m) if m.contains("command not found")),
            "{:?}",
            e.cells[c].state
        );
    }
}

#[tokio::test]
async fn a_rows_run_holds_each_answer_to_its_own_type_and_splits_the_cost() {
    let (dir, mut e) = engine_with_agents("[agents]\nrow = \"cat result.json\"\n");
    std::fs::write(
        dir.path().join("result.json"),
        r#"{"type":"result","is_error":false,"result":"{\"B2\":\"yes\",\"C2\":\"about sixty\"}","session_id":"s-1","num_turns":3,"total_cost_usd":0.10,"usage":{"input_tokens":101,"output_tokens":7}}"#,
    )
    .unwrap();
    for (c, kind) in [("B2", AnswerKind::YesNo), ("C2", AnswerKind::Number)] {
        e.set(c, "@row('q', per='row')", Actor::Human).unwrap();
        e.set_answer_type(
            c,
            Some(AnswerType {
                kind,
                options: vec![],
                strict: true,
                allows_not_found: true,
            }),
        )
        .unwrap();
    }
    e.trigger_many(&names(&["B2", "C2"]), Actor::Human, false);
    e.drain().await.unwrap();
    assert_eq!(e.cells["B2"].value, "Yes");
    assert!(
        matches!(&e.cells["C2"].state, CellState::Error(m) if m.contains("answer type")),
        "{:?}",
        e.cells["C2"].state
    );
    let usage = |c: &str| e.cells[c].usage.clone().unwrap();
    assert_eq!(usage("B2").input_tokens + usage("C2").input_tokens, 101);
    assert_eq!(usage("B2").cells, Some(2));
    assert!((e.spent() - 0.10).abs() < 1e-9);
    assert_eq!(e.cells["B2"].session_id, e.cells["C2"].session_id);

    // Continued from B2, that conversation can correct C2 and keep its prompt.
    e.set("C2", "60", Actor::Agent("B2".into())).unwrap();
    assert_eq!(e.cells["C2"].value, "60");
    assert_eq!(e.cells["C2"].kind, CellKind::AgentCall);
}

#[tokio::test]
async fn a_usage_limit_puts_the_whole_row_back_in_line() {
    let fixture = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/agents/claude-2.1.280/rate-limit.synthetic.json"
    );
    let (dir, mut e) = row_agents(&format!(
        "if [ ! -f .tried ]; then touch .tried; cat {fixture}; exit; fi;"
    ));
    for c in ["B2", "C2"] {
        e.set(c, "@row('q', per='row')", Actor::Human).unwrap();
    }
    e.trigger_many(&names(&["B2", "C2"]), Actor::Human, false);
    e.drain().await.unwrap();
    assert_eq!(Vec::from(e.agent_queue.clone()), names(&["B2", "C2"]));
    e.agents_paused_until = Some(1);
    assert!(e.lift_expired_hold().unwrap());
    e.drain().await.unwrap();
    assert_eq!(runs(&dir), 2, "one run hit the limit, one answered");
    assert_eq!(e.cells["B2"].value, "Yes");
    assert_eq!(e.cells["C2"].value, "60");
}

// ---- charts and the fill handle ----

fn sheet_of(e: &mut Engine, at: &str, text: &str) {
    e.paste_text(at, &text.replace('|', "\t"), Actor::Human)
        .unwrap();
}

#[tokio::test]
async fn a_chart_follows_its_cells() {
    let (_d, mut e) = engine();
    sheet_of(&mut e, "A1", "Region|Sales\nNorth|10\nSouth|20");
    e.set("D2", "= chart('column', 'Sales', A1:B3)", Actor::Human)
        .unwrap();
    assert_eq!(value(&e, "D2"), "column chart of A1:B3");
    e.take_changed();
    e.set("B3", "35", Actor::Human).unwrap();
    assert!(e.take_changed().contains("D2"), "sent again, to redraw");
    let c = e.chart("D2").unwrap();
    assert_eq!(c.series[0].values, [Some(10.0), Some(35.0)]);
    // Rows coming and going carry it and what it draws.
    e.insert(None, Axis::Rows, 2, 1, Actor::Human).unwrap();
    assert_eq!(
        e.cells["D3"].source.as_deref(),
        Some("= chart('column', 'Sales', A1:B4)")
    );
    // Not charts: another formula, a mention of one, one in error.
    e.set("F1", "= sum(B1:B4)", Actor::Human).unwrap();
    e.set("F2", "charts", Actor::Human).unwrap();
    e.set("F3", "= chart('spider', 'x', A1:B3)", Actor::Human)
        .unwrap();
    assert!(["F1", "F2", "F3", "Z9"]
        .iter()
        .all(|n| e.chart(n).is_none()));
    assert!(e.is_chart("F3") && !e.is_chart("F2"));
}

#[tokio::test]
async fn a_chart_draws_another_sheet_and_facts_of_cells() {
    let (_d, mut e) = engine();
    sheet_of(&mut e, "Data!A1", "Month|Cost\nJan|1\nFeb|2");
    e.set("B2", "= chart('line', '', Data!A1:B3)", Actor::Human)
        .unwrap();
    let c = e.chart("B2").unwrap();
    assert_eq!(c.series[0].heading.as_deref(), Some("Data!B1"));
    assert_eq!(c.series[0].values, [Some(1.0), Some(2.0)]);
    // On that sheet, an unqualified range is its own.
    e.set("Data!D2", "= chart('line', '', A1:B3)", Actor::Human)
        .unwrap();
    assert_eq!(e.chart("Data!D2").unwrap().series, c.series);
    e.set("B9", "= chart('pie', '', {Data!A2:A3.by})", Actor::Human)
        .unwrap();
    let c = e.chart("B9").unwrap();
    assert_eq!((c.labels.join(""), c.counted), ("human".into(), true));
}

#[tokio::test]
async fn a_new_chart_finds_its_table_names_kind_and_place() {
    let (_d, mut e) = engine();
    sheet_of(
        &mut e,
        "A1",
        "Vendor|Risk|Price\nAcme|High|10\nBolt|Low|20\nCrow|High|30",
    );
    let new = |e: &Engine, a: &str, b: &str| e.new_chart(a, b, None).unwrap();
    // One cell: the whole table.
    assert_eq!(
        new(&e, "B2", "B2"),
        ("E2".into(), "= chart(\"column\", \"Price\", A1:C4)".into())
    );
    // A column of numbers takes the names; a column of words is counted.
    let priced = new(&e, "C1", "C40").1;
    assert_eq!(priced, "= chart(\"column\", \"Price\", A1:A4, C1:C4)");
    assert_eq!(
        new(&e, "B1", "B4").1,
        "= chart(\"column\", \"Risk\", B1:B4)"
    );
    // The next one goes below the last.
    e.set("E2", &priced, Actor::Human).unwrap();
    assert_eq!(e.chart("E2").unwrap().labels, ["Acme", "Bolt", "Crow"]);
    assert_eq!(new(&e, "B1", "B4").0, "E15");
    // On another sheet the formula means that sheet's cells.
    sheet_of(&mut e, "Notes!A1", "2024|1\n2025|2\n2026|3");
    assert_eq!(
        new(&e, "Notes!A1", "Notes!B3"),
        ("Notes!D2".into(), "= chart(\"line\", \"\", A1:B3)".into())
    );
    assert!(e.new_chart("J20", "K30", None).is_err(), "nothing there");
}

#[tokio::test]
async fn a_chart_is_restyled_moved_and_sorted_past() {
    let (_d, mut e) = engine();
    sheet_of(&mut e, "A1", "n|v\nb|2\na|1\nc|3");
    let src = "= chart(\"column\", \"v\", A1:B4)";
    e.set("D2", src, Actor::Human).unwrap();
    let was = e
        .restyle_chart(
            "D2",
            &crate::expr::ChartChange {
                kind: Some(crate::chart::Kind::Pie),
                size: Some((3, 8)),
                ..Default::default()
            },
            Actor::Human,
        )
        .unwrap();
    assert_eq!(
        e.content("D2").as_deref(),
        Some("= chart(\"pie\", \"v\", A1:B4, 3, 8)")
    );
    e.restore(&[was], Actor::Human).unwrap();
    assert_eq!(e.content("D2").as_deref(), Some(src));

    e.move_chart("D2", "E5", Actor::Human).unwrap();
    assert_eq!(e.content("E5").as_deref(), Some(src));
    assert!(!e.is_chart("D2"));
    assert!(e.move_chart("E5", "B2", Actor::Human).is_err(), "filled");
    let was = e.move_chart("E5", "D2", Actor::Human).unwrap();
    e.restore(&was, Actor::Human).unwrap();
    assert!(e.is_chart("E5") && !e.is_chart("D2"));
    e.move_chart("E5", "D2", Actor::Human).unwrap();

    // Sorting the rows beside it leaves it be, and what it draws re-sorts.
    let moves = e.sort_rows(None, 1, 2, 4, false, Actor::Human).unwrap();
    assert!(e.is_chart("D2"));
    assert_eq!(e.chart("D2").unwrap().labels, ["a", "b", "c"]);
    let back: Vec<(u32, u32)> = moves.iter().map(|&(a, b)| (b, a)).collect();
    e.move_rows(None, &back, Actor::Human).unwrap();
    assert!(e.is_chart("D2"));
    assert_eq!(e.chart("D2").unwrap().labels, ["b", "a", "c"]);
    // In a column of the table, it moves rather than be written over.
    e.move_chart("D2", "D4", Actor::Human).unwrap();
    e.set("D2", "x", Actor::Human).unwrap();
    e.sort_rows(None, 1, 2, 4, true, Actor::Human).unwrap();
    let kept = (2..=4).filter(|r| e.cells.contains_key(&format!("D{r}")));
    assert_eq!(kept.count(), 2, "both cells are still there");
}

#[tokio::test]
async fn charts_make_way_for_a_column() {
    let (_d, mut e) = engine();
    sheet_of(&mut e, "A1", "n|v\nb|2");
    for at in ["C2", "D2", "C20"] {
        e.set(at, "= chart('pie', '', A1:B2)", Actor::Human)
            .unwrap();
    }
    let was = e.clear_of_charts(None, 3, Actor::Human).unwrap();
    let there = |e: &Engine| -> Vec<bool> {
        ["C2", "D2", "E2", "C20", "D20"]
            .iter()
            .map(|n| e.is_chart(n))
            .collect()
    };
    assert_eq!(there(&e), [false, true, true, false, true]);
    e.restore(&was, Actor::Human).unwrap();
    assert_eq!(there(&e), [true, true, false, true, false]);
    assert!(e.clear_of_charts(None, 9, Actor::Human).unwrap().is_empty());
    // One that can't move stops the others from moving.
    e.set("D20", "a note", Actor::Human).unwrap();
    let e2 = e.clear_of_charts(None, 3, Actor::Human).unwrap_err();
    assert!(e2.to_string().contains("C20 is in the way"), "{e2}");
    assert_eq!(there(&e), [true, true, false, true, false]);
}

#[tokio::test]
async fn dragging_the_handle_goes_on_with_a_pattern() {
    let (_d, mut e) = engine();
    sheet_of(&mut e, "A1", "1|Mon|x|7\n2|Tue|y|7");
    e.set_format(
        "A2",
        Some(Format {
            bold: true,
            ..Format::default()
        }),
    )
    .unwrap();
    let was = e
        .extend(
            ("A1", "D2"),
            "D5",
            Fill::Down,
            false,
            &HashSet::new(),
            Actor::Human,
        )
        .unwrap();
    let col = |e: &Engine, c: &str| -> Vec<String> {
        (1..=5).map(|r| value(e, &format!("{c}{r}"))).collect()
    };
    assert_eq!(col(&e, "A"), ["1", "2", "3", "4", "5"]);
    assert_eq!(col(&e, "B"), ["Mon", "Tue", "Wed", "Thu", "Fri"]);
    assert_eq!(col(&e, "C"), ["x", "y", "x", "y", "x"]);
    assert!(e.cells["A4"].format.as_ref().is_some_and(|f| f.bold));
    e.restore(&was, Actor::Human).unwrap();
    assert_eq!(col(&e, "A"), ["1", "2", "", "", ""]);
    // With the key held, it repeats instead.
    e.extend(
        ("A1", "A2"),
        "A4",
        Fill::Down,
        true,
        &HashSet::new(),
        Actor::Human,
    )
    .unwrap();
    assert_eq!(col(&e, "A"), ["1", "2", "1", "2", ""]);
    // Across, on a sheet.
    sheet_of(&mut e, "Notes!A1", "Jan|Feb");
    e.extend(
        ("Notes!A1", "Notes!B1"),
        "Notes!D1",
        Fill::Right,
        false,
        &HashSet::new(),
        Actor::Human,
    )
    .unwrap();
    assert_eq!(value(&e, "Notes!D1"), "Apr");
}

#[tokio::test]
async fn dragging_formulas_shifts_each_from_its_own_source() {
    let (_d, mut e) = engine();
    sheet_of(&mut e, "A1", "1\n2\n3\n4\n5");
    e.set("B1", "= {A1} * 10", Actor::Human).unwrap();
    e.set("B2", "= {A2} * 100", Actor::Human).unwrap();
    e.set("B4", "mine", Actor::Human).unwrap();
    e.set_mark(
        "B4",
        Some(Mark {
            kind: crate::model::MarkKind::Verified,
            note: None,
            by: Actor::Human,
            at: 1,
        }),
    )
    .unwrap();
    let was = e
        .extend(
            ("B1", "B2"),
            "B5",
            Fill::Down,
            false,
            &HashSet::new(),
            Actor::Human,
        )
        .unwrap();
    assert_eq!(value(&e, "B3"), "30");
    assert_eq!(value(&e, "B4"), "mine", "a verified cell stays");
    assert_eq!(e.content("B5").as_deref(), Some("= {A5} * 10"));
    assert_eq!(was.len(), 2);
    // One formula, as it always was.
    e.extend(
        ("B1", "B1"),
        "B2",
        Fill::Down,
        false,
        &HashSet::new(),
        Actor::Human,
    )
    .unwrap();
    assert_eq!(e.content("B2").as_deref(), Some("= {A2} * 10"));
}

#[tokio::test]
async fn a_chart_is_never_lost_on_the_way() {
    let (_d, mut e) = engine();
    sheet_of(&mut e, "A1", "n|v|w\na|3|1\nb||2\nc|1|3");
    let source = "= chart('column', 'T', A1:C4)";
    e.set("E2", source, Actor::Human).unwrap();
    // B3 is blank, and one of the cells it draws.
    let refused = e.move_chart("E2", "B3", Actor::Human).unwrap_err();
    assert!(refused.to_string().contains("beside them"), "{refused}");
    assert!(e.chart("E2").is_some());
    assert_eq!(value(&e, "B3"), "");
    // Two in a column of the table: each goes with its row, and back.
    e.set("D2", source, Actor::Human).unwrap();
    e.set("D3", "= chart('pie', 'U', A1:B4)", Actor::Human)
        .unwrap();
    e.set("D4", "a note", Actor::Human).unwrap();
    let moves = e.sort_rows(None, 1, 2, 4, true, Actor::Human).unwrap();
    assert!(e.is_chart("D4") && e.is_chart("D3") && value(&e, "D2") == "a note");
    let back: Vec<(u32, u32)> = moves.iter().map(|&(a, b)| (b, a)).collect();
    e.move_rows(None, &back, Actor::Human).unwrap();
    assert!(e.is_chart("D2") && e.is_chart("D3") && value(&e, "D4") == "a note");
}

#[tokio::test]
async fn a_pasted_chart_draws_what_the_first_did() {
    let (_d, mut e) = engine();
    sheet_of(&mut e, "A1", "n|v\na|3\nb|2");
    e.add_sheet("My Notes").unwrap();
    let block = |s: &str| vec![vec![Some(s.to_string())]];
    let chart = "= chart('pie', 'A1:B2', A1:B3, {B1:B3}, 3, 9)";
    let sources = |e: &Engine, n: &str| e.cells[n].source.clone().unwrap();
    e.paste_sources("H9", "D2", &block(chart), Actor::Human)
        .unwrap();
    assert_eq!(sources(&e, "H9"), chart);
    e.paste_sources("My Notes!B2", "D2", &block(chart), Actor::Human)
        .unwrap();
    assert_eq!(
        sources(&e, "My Notes!B2"),
        "= chart('pie', 'A1:B2', Sheet1!A1:B3, {Sheet1!B1:B3}, 3, 9)"
    );
    assert_eq!(e.chart("My Notes!B2").unwrap().labels, ["a", "b"]);
    // And back again, from a sheet that says where it looks.
    let there = sources(&e, "My Notes!B2");
    e.paste_sources("H20", "My Notes!B2", &block(&there), Actor::Human)
        .unwrap();
    assert_eq!(e.chart("H20").unwrap().labels, ["a", "b"]);
    // Any other formula still shifts.
    e.paste_sources("E3", "D2", &block("= A1"), Actor::Human)
        .unwrap();
    assert_eq!(sources(&e, "E3"), "= B2");
    // Ranges of different lengths say so instead of drawing nothing.
    let _ = e.set("E9", "= chart('pie', '', A1:A3, B1:B2)", Actor::Human);
    assert!(format!("{:?}", e.cells["E9"].state).contains("same number of rows"));
}

/// A total of the top three rows is of whichever rows are there after a sort.
#[tokio::test(flavor = "multi_thread")]
async fn a_sort_recalculates_what_reads_part_of_it() {
    let (_d, mut e) = engine();
    for (n, c) in [("A2", "1"), ("A3", "2"), ("A4", "30"), ("A5", "40")] {
        e.set(n, c, Actor::Human).unwrap();
    }
    e.set("C1", "=SUM(A2:A3)", Actor::Human).unwrap();
    // One that moves with the sort itself.
    e.set("B5", "=SUM(A2:A3)", Actor::Human).unwrap();
    assert_eq!(value(&e, "C1"), "3");
    let moves = e.sort_rows(None, 1, 2, 5, true, Actor::Human).unwrap();
    assert_eq!(
        (value(&e, "C1"), value(&e, "B2")),
        ("70".into(), "70".into())
    );
    let back: Vec<(u32, u32)> = moves.iter().map(|&(from, to)| (to, from)).collect();
    e.move_rows(None, &back, Actor::Human).unwrap();
    assert_eq!((value(&e, "C1"), value(&e, "B5")), ("3".into(), "3".into()));
}

/// A blank cell is the same to a chart whether or not it once held something.
#[tokio::test(flavor = "multi_thread")]
async fn a_chart_treats_blanks_alike() {
    let (_d, mut e) = engine();
    e.set("B4", "High", Actor::Human).unwrap();
    e.set("B6", "Low", Actor::Human).unwrap();
    e.set("D1", "= chart('bar', '', B4:B6)", Actor::Human)
        .unwrap();
    let never = e.chart("D1").unwrap();
    assert_eq!(
        never.labels,
        ["High", "Low"],
        "High is an answer, not a heading"
    );
    e.set("B5", "x", Actor::Human).unwrap();
    e.set("B5", "", Actor::Human).unwrap();
    assert_eq!(e.chart("D1").unwrap(), never);
}

/// Rows a filter hides keep what they hold.
#[tokio::test(flavor = "multi_thread")]
async fn filling_and_pasting_pass_over_hidden_rows() {
    let (_d, mut e) = engine();
    let hidden = HashSet::from([3, 5]);
    for (n, c) in [("A2", "1"), ("A3", "x"), ("A4", "2"), ("A5", "y")] {
        e.set(n, c, Actor::Human).unwrap();
    }
    e.extend(("A2", "A4"), "A7", Fill::Down, false, &hidden, Actor::Human)
        .unwrap();
    let column = |e: &Engine, c: &str| -> Vec<String> {
        (2..=7).map(|r| value(e, &format!("{c}{r}"))).collect()
    };
    assert_eq!(column(&e, "A"), ["1", "x", "2", "y", "3", "4"]);
    for r in [3, 5] {
        e.set(&format!("B{r}"), "keep", Actor::Human).unwrap();
    }
    e.set("B2", "=A2*10", Actor::Human).unwrap();
    e.fill_shown("B2", "B7", Fill::Down, &hidden, Actor::Human)
        .unwrap();
    assert_eq!(column(&e, "B"), ["10", "keep", "20", "keep", "30", "40"]);
    // One cell takes the nearest row above that shows.
    e.set("C2", "a", Actor::Human).unwrap();
    e.set("C3", "b", Actor::Human).unwrap();
    e.fill_shown("C4", "C4", Fill::Down, &hidden, Actor::Human)
        .unwrap();
    assert_eq!(value(&e, "C4"), "a");
    // Rows copied from under a filter land together, each reading its own row.
    let block: Vec<Vec<Option<String>>> = [2, 4, 6]
        .iter()
        .map(|r| vec![Some(format!("=A{r}*10"))])
        .collect();
    e.paste_rows("D2", "B2", Some(&[2, 4, 6]), &block, Actor::Human)
        .unwrap();
    let sources: Vec<String> = (2..=4)
        .map(|r| e.content(&format!("D{r}")).unwrap())
        .collect();
    assert_eq!(sources, ["=C2*10", "=C3*10", "=C4*10"]);
}

/// An error reaches everything worked out from it, and goes when it does.
#[tokio::test(flavor = "multi_thread")]
async fn a_formula_in_error_is_never_a_number() {
    let (_d, mut e) = engine();
    for (n, c) in [
        ("A1", "10"),
        ("A2", "5"),
        ("A3", "x"),
        ("B1", "=A1/A2"),
        ("B2", "=A1*2"),
        ("C1", "=SUM(B1:B2)"),
        ("C2", "=C1+1"),
        ("C3", "=IFERROR(C1, \"none\")"),
        ("C4", "=IF(A3=\"x\", B2, B1)"),
        ("D1", "=COUNTIF(B1:B2, \">3\")"),
        ("D2", "=COUNTNUMBERS(B1:B2)"),
        ("D3", "=SUMIF(B1:B2, \">3\")"),
        ("D4", "=SUMIFS(B1:B2, A1:A2, 5)"),
        ("D5", "=SUMIFS(B1:B2, A1:A2, 10)"),
        ("D6", "=INDEX(B1:B2, 2)"),
        ("D7", "=INDEX(B1:B2, 1)"),
        ("D8", "=XLOOKUP(20, B1:B2, A1:A2)"),
        ("D9", "=ISBLANK(B1)"),
        ("E1", "= max(B1:B2)"),
        ("E2", "= B1 & \" each\""),
        ("E3", "= count(B1:B2)"),
        ("E4", "=SUMPRODUCT(A1:A2, B1:B2)"),
        ("E5", "=ISERROR(C2)"),
        ("F1", "= chart('bar', '', B1:B2)"),
    ] {
        e.set(n, c, Actor::Human).unwrap();
    }
    let all = |e: &Engine| -> Vec<String> {
        let mut all: Vec<String> = e
            .all_cells()
            .map(|c| format!("{} {}", c.name, c.shown()))
            .collect();
        all.sort();
        all
    };
    let before = all(&e);
    assert_eq!(value(&e, "C1"), "22");
    e.set("A2", "0", Actor::Human).unwrap();
    let why = |n: &str| e.cells[n].failed_formula().unwrap_or("fine").to_string();
    assert_eq!(why("B1"), "division by zero");
    for n in ["C1", "C2", "D5", "D7", "E1", "E2", "E4"] {
        assert_eq!(why(n), "from B1: division by zero", "{n}");
    }
    let fine = |n: &str| {
        assert_eq!(why(n), "fine", "{n}");
        value(&e, n)
    };
    assert_eq!(fine("C3"), "none");
    assert_eq!(fine("C4"), "20", "the branch not taken doesn't matter");
    assert_eq!((fine("D1"), fine("D2")), ("1".into(), "1".into()));
    assert_eq!((fine("D3"), fine("D6")), ("20".into(), "20".into()));
    assert_eq!((fine("D4"), fine("D8")), ("0".into(), "0".into()));
    assert_eq!((fine("D9"), fine("E3")), ("false".into(), "2".into()));
    assert_eq!(fine("E5"), "true");
    assert_eq!(e.chart("F1").unwrap().series[0].values, [Some(20.0)]);
    e.set("A2", "5", Actor::Human).unwrap();
    assert_eq!(all(&e), before, "and it all comes back");
}

/// An empty cell is 0 beside a number, as in Excel; a check on something that
/// has yet to run isn't passed by it.
#[tokio::test(flavor = "multi_thread")]
async fn an_empty_cell_compares_as_zero_but_no_answer_does_not() {
    let (_d, mut e) = engine();
    e.set("A1", "7", Actor::Human).unwrap();
    e.set("A2", "x", Actor::Human).unwrap();
    e.set("A2", "", Actor::Human).unwrap();
    e.set("score", "", Actor::Human).unwrap();
    e.set("T1", "$ true", Actor::Human).unwrap();
    e.drain().await.unwrap();
    for (src, want) in [
        ("=A2>2", "false"),
        ("=A9<5", "true"),
        ("=A9>=A2", "true"),
        ("=A1>A9", "true"),
        ("=IF(A9>2, \"more\", \"not\")", "not"),
        ("=IF(A9, \"yes\", \"no\")", "no"),
        ("=AND(A1>0, A9>0)", "false"),
        ("=OR(A9, A1)", "true"),
        ("=NOT(A9)", "true"),
        ("=ROUND(A9, 2)", "0"),
        ("=ABS(A9)", "0"),
    ] {
        e.set("C1", src, Actor::Human).unwrap();
        assert_eq!(
            (value(&e, "C1").as_str(), &e.cells["C1"].state),
            (want, &CellState::Ok),
            "{src}"
        );
    }
    for src in [
        "= {score} < 5",
        "= {A1.dur} < 60000",
        "= {T1} < 5",
        "= {never} <= 0",
        "= if({score}, 'y', 'n')",
        "= round({A1.cost}, 2) < 1",
        "= abs({score}) < 1",
    ] {
        e.set("C1", src, Actor::Human).unwrap();
        assert!(
            e.cells["C1"].failed_formula().is_some(),
            "{src}: {}",
            value(&e, "C1")
        );
    }
}

/// A formula another program saved, worked out before it saw a change here, is
/// put right.
#[tokio::test(flavor = "multi_thread")]
async fn a_late_answer_from_another_program_is_worked_out_again() {
    let (d, mut one) = engine();
    let mut two = Engine::open(d.path()).unwrap();
    let mut watch = one.watch().unwrap();
    assert!(one.is_active() && !two.is_active());
    one.set("A1", "2", Actor::Human).unwrap();
    one.set("B1", "=6/A1", Actor::Human).unwrap();
    // `two` hasn't looked since: to it, A1 is empty.
    two.set("B1", "=6/A1", Actor::Human).unwrap();
    assert_eq!(two.cells["B1"].failed_formula(), Some("division by zero"));
    for _ in 0..40 {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        one.pump(&mut watch).unwrap();
    }
    let disk = one.store.get("B1").unwrap().unwrap();
    assert_eq!((disk.value.as_str(), &disk.state), ("3", &CellState::Ok));
    assert_eq!(value(&one, "B1"), "3");
}

/// How a cell looks goes back alone, and a sign-off only onto what it was for.
#[tokio::test(flavor = "multi_thread")]
async fn a_look_goes_back_without_the_value() {
    let (_d, mut e) = engine();
    e.set("A1", "1", Actor::Human).unwrap();
    let was = e.look("A1");
    let bold = Format {
        bold: true,
        ..Format::default()
    };
    e.set_format("A1", Some(bold.clone())).unwrap();
    let left = e.look("A1");
    e.set("A1", "2", Actor::Human).unwrap();
    e.restore_look("A1", &was, &left).unwrap();
    assert_eq!(
        (value(&e, "A1"), &e.cells["A1"].format),
        ("2".into(), &None)
    );
    let signed = Mark {
        kind: crate::model::MarkKind::Verified,
        note: None,
        by: Actor::Human,
        at: 1,
    };
    let was = e.look("A1");
    e.set_mark("A1", Some(signed)).unwrap();
    let left = e.look("A1");
    e.restore_look("A1", &was, &left).unwrap();
    assert!(e.cells["A1"].mark.is_none());
    e.set("A1", "3", Actor::Human).unwrap();
    e.restore_look("A1", &left, &was).unwrap();
    assert!(e.cells["A1"].mark.is_none(), "3 was never signed off");
    // A fill brings its format along; taking it back takes both.
    e.set_format("A1", Some(bold)).unwrap();
    let none = HashSet::new();
    let edit = e
        .extend(("A1", "A1"), "A2", Fill::Down, true, &none, Actor::Human)
        .unwrap();
    let looks = e.reformatted(&edit);
    assert_eq!(looks.len(), 1);
    for (name, was, left) in &looks {
        e.restore_look(name, was, left).unwrap();
    }
    assert!(e.cells["A2"].format.is_none());
}
