//! Load-failure diagnostics and explicit configuration recovery regression tests.

use std::convert::TryFrom;
use std::time::Duration;

use lsp_types::notification::{DidChangeWatchedFiles, DidSaveTextDocument};
use lsp_types::{
    DiagnosticSeverity, DidChangeWatchedFilesParams, DidSaveTextDocumentParams, FileChangeType, FileEvent, MessageType, NumberOrString, Position, Range,
    TextDocumentIdentifier,
};
use serde_json::json;

use crate::lsp::diagnostics::SEMANTIC_SOURCE;
use crate::lsp::tests::{default_opts, CanonicalTempDir, MemoryClient};
use crate::lsp::workspace::path_to_uri;
use crate::lsp::{ExitOutcome, LspPluginMode};

struct LoadFailureCase {
    label: &'static str,
    extra_file: Option<(&'static str, &'static [u8])>,
    extra_dir: Option<&'static str>,
    bad_directive: &'static str,
    expected_msg_part: &'static str,
}

fn assert_load_failure_case(case: LoadFailureCase) {
    let base_body = concat!(
        "1970-01-01 open Assets:Cash CNY\n",
        "1970-01-01 open Expenses:Food\n",
        "2024-01-01 * \"Shop\"\n  Expenses:Food 10 CNY\n  Assets:Cash -5 CNY\n",
    );
    let dir = CanonicalTempDir::new();
    if let Some((name, bytes)) = case.extra_file {
        std::fs::write(dir.path().join(name), bytes).expect("write fixture file");
    }
    if let Some(sub) = case.extra_dir {
        std::fs::create_dir_all(dir.path().join(sub)).expect("mkdir subdir");
    }
    let main_path = dir.path().join("main.zhang");
    let broken_text = format!("option \"features.plugin\" \"true\"\n{}{base_body}", case.bad_directive);
    std::fs::write(&main_path, &broken_text).expect("write main");
    let main_uri = path_to_uri(&main_path).expect("main uri");

    let mut opts = default_opts(Some(dir.path().to_path_buf()), None);
    opts.plugins = LspPluginMode::Read;
    let mut client = MemoryClient::start(opts, Duration::from_millis(20));
    client.initialize(Some(dir.path()), None);

    // Cold start (before didOpen) must surface the load failure at line 0 of the entry file instead of silent empty diagnostics.
    let cold = client.wait_diagnostics(Duration::from_secs(5), |p| {
        p.uri == main_uri
            && p.diagnostics
                .iter()
                .any(|d| d.source.as_deref() == Some(SEMANTIC_SOURCE) && d.severity == Some(DiagnosticSeverity::ERROR))
    });
    let cold_err = cold
        .diagnostics
        .iter()
        .find(|d| d.source.as_deref() == Some(SEMANTIC_SOURCE))
        .expect("cold load error");
    assert_eq!(
        cold_err.code,
        Some(NumberOrString::String("LoadError".to_owned())),
        "{}: {:?}",
        case.label,
        cold_err
    );
    assert_eq!(
        cold_err.range,
        Range::new(Position::new(0, 0), Position::new(0, 0)),
        "{}: {:?}",
        case.label,
        cold_err
    );
    assert!(
        cold_err.message.contains(case.expected_msg_part),
        "{} message must name `{}`: {:?}",
        case.label,
        case.expected_msg_part,
        cold_err
    );

    // Opening the file and deleting the broken directive must clear LoadError and restore real accounting errors.
    client.open_doc(&main_uri, "zhang", 1, &broken_text);
    let open_err = client.wait_diagnostics(Duration::from_secs(5), |p| {
        p.uri == main_uri && p.version == Some(1) && p.diagnostics.iter().any(|d| d.code == Some(NumberOrString::String("LoadError".to_owned())))
    });
    assert!(!open_err.diagnostics.is_empty(), "{} open error must not be empty", case.label);

    client.change_range(&main_uri, 2, Range::new(Position::new(1, 0), Position::new(2, 0)), "");
    let recovered = client.wait_diagnostics(Duration::from_secs(5), |p| {
        p.uri == main_uri && p.version == Some(2) && p.diagnostics.iter().any(|d| d.message == "Transaction is Unbalanced")
    });
    assert!(
        !recovered
            .diagnostics
            .iter()
            .any(|d| d.code == Some(NumberOrString::String("LoadError".to_owned()))),
        "{} LoadError must clear after fix: {:?}",
        case.label,
        recovered
    );
    assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);
}

#[test]
fn load_failures_publish_entry_diagnostics_and_recover_on_fix() {
    let cases = [
        LoadFailureCase {
            label: "missing_plugin",
            extra_file: None,
            extra_dir: None,
            bad_directive: "plugin \"missing.lua\"\n",
            expected_msg_part: "missing.lua",
        },
        LoadFailureCase {
            label: "lua_syntax_error",
            extra_file: Some(("broken.lua", b"function (\n")),
            extra_dir: None,
            bad_directive: "plugin \"broken.lua\"\n",
            expected_msg_part: "broken.lua",
        },
        LoadFailureCase {
            label: "corrupt_wasm",
            extra_file: Some(("corrupt.wasm", b"not-valid-wasm-bytes")),
            extra_dir: None,
            bad_directive: "plugin \"corrupt.wasm\"\n",
            expected_msg_part: "corrupt.wasm",
        },
        LoadFailureCase {
            label: "uncached_remote_plugin",
            extra_file: None,
            extra_dir: None,
            bad_directive: "plugin \"https://example.invalid/uncached.wasm\"\n",
            expected_msg_part: "https://example.invalid/uncached.wasm",
        },
        LoadFailureCase {
            label: "include_directory",
            extra_file: None,
            extra_dir: Some("subdir"),
            bad_directive: "include \"subdir\"\n",
            expected_msg_part: "subdir",
        },
    ];
    for case in cases {
        assert_load_failure_case(case);
    }
}

#[test]
fn explicit_nonexistent_config_emits_show_message_and_visible_feedback() {
    let existing = CanonicalTempDir::new();
    let missing_root = existing.path().join("no_such_root");
    let sample_file = existing.path().join("sample.zhang");
    let sample_text = "1970-01-01 open Assets:Cash CNY\n";
    std::fs::write(&sample_file, sample_text).expect("write sample");
    let sample_uri = path_to_uri(&sample_file).expect("sample uri");

    // 1. Explicit non-existent --root emits window/showMessage WARNING and surfaces a ConfigError diagnostic on open.
    let mut client = MemoryClient::start(default_opts(Some(missing_root.clone()), None), Duration::from_millis(20));
    client.initialize(None, None);
    let notice = client.wait_show_message(Duration::from_secs(3));
    assert_eq!(notice.typ, MessageType::WARNING);
    assert!(notice.message.contains("does not exist"), "unexpected message: {:?}", notice);
    client.open_doc(&sample_uri, "zhang", 1, sample_text);
    let diag = client.wait_diagnostics(Duration::from_secs(3), |p| {
        p.uri == sample_uri && p.diagnostics.iter().any(|d| d.code == Some(NumberOrString::String("ConfigError".to_owned())))
    });
    assert!(!diag.diagnostics.is_empty());
    assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);

    // 2. Explicit non-existent --entry under existing --root emits window/showMessage WARNING.
    let mut client = MemoryClient::start(
        default_opts(Some(existing.path().to_path_buf()), Some("missing.zhang".to_owned())),
        Duration::from_millis(20),
    );
    client.initialize(None, None);
    let notice = client.wait_show_message(Duration::from_secs(3));
    assert_eq!(notice.typ, MessageType::WARNING);
    assert!(notice.message.contains("missing.zhang"), "unexpected message: {:?}", notice);
    assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);

    // 3. Explicit non-existent initializationOptions.entryFile emits window/showMessage WARNING.
    let mut client = MemoryClient::start(default_opts(None, None), Duration::from_millis(20));
    client.initialize(Some(existing.path()), Some(json!({ "entryFile": "absent.zhang" })));
    let notice = client.wait_show_message(Duration::from_secs(3));
    assert_eq!(notice.typ, MessageType::WARNING);
    assert!(notice.message.contains("absent.zhang"), "unexpected message: {:?}", notice);
    assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);
}

#[test]
fn explicit_failed_recovers_automatically_when_entry_is_created() {
    let valid_entry =
        "1970-01-01 open Assets:Recovered CNY\n1970-01-01 open Expenses:Food\n2024-01-01 * \"Tea\"\n  Expenses:Food 5 CNY\n  Assets:Recovered -5 CNY\n";
    for trigger in ["didSave", "didChangeWatchedFiles", "didOpen"] {
        let dir = CanonicalTempDir::new();
        let entry_path = dir.path().join("late.zhang");
        let entry_uri = path_to_uri(&entry_path).expect("entry uri");
        let other_path = dir.path().join("other.zhang");
        std::fs::write(&other_path, "1970-01-01 open Assets:Other CNY\n").expect("write other");
        let other_uri = path_to_uri(&other_path).expect("other uri");

        let mut client = MemoryClient::start(default_opts(None, None), Duration::from_millis(20));
        client.initialize(Some(dir.path()), Some(json!({ "entryFile": "late.zhang" })));
        let notice = client.wait_show_message(Duration::from_secs(3));
        assert_eq!(notice.typ, MessageType::WARNING, "trigger {} expected warning", trigger);

        // Open a buffer before entry exists -> receives ConfigError warning diagnostic.
        let tracked_uri = if trigger == "didSave" { &entry_uri } else { &other_uri };
        let tracked_text = if trigger == "didSave" {
            valid_entry
        } else {
            "1970-01-01 open Assets:Other CNY\n"
        };
        client.open_doc(tracked_uri, "zhang", 1, tracked_text);
        let cfg_diag = client.wait_diagnostics(Duration::from_secs(3), |p| {
            p.uri == *tracked_uri && p.diagnostics.iter().any(|d| d.code == Some(NumberOrString::String("ConfigError".to_owned())))
        });
        assert!(!cfg_diag.diagnostics.is_empty());

        // Create the configured entry file on disk and trigger recovery.
        std::fs::write(&entry_path, valid_entry).expect("create late.zhang");
        match trigger {
            "didSave" => client.notify::<DidSaveTextDocument>(DidSaveTextDocumentParams {
                text_document: TextDocumentIdentifier { uri: entry_uri.clone() },
                text: None,
            }),
            "didChangeWatchedFiles" => client.notify::<DidChangeWatchedFiles>(DidChangeWatchedFilesParams {
                changes: vec![FileEvent {
                    uri: entry_uri.clone(),
                    typ: FileChangeType::CREATED,
                }],
            }),
            _ => client.open_doc(&entry_uri, "zhang", 1, valid_entry),
        }

        let cleared = client.wait_diagnostics(Duration::from_secs(5), |p| {
            p.uri == *tracked_uri && !p.diagnostics.iter().any(|d| d.code == Some(NumberOrString::String("ConfigError".to_owned())))
        });
        assert!(cleared.diagnostics.is_empty(), "trigger {} must clear ConfigError: {:?}", trigger, cleared);

        if trigger == "didChangeWatchedFiles" {
            client.open_doc(&entry_uri, "zhang", 1, valid_entry);
        }
        let _ = client.wait_hover_matching(&entry_uri, Position::new(4, 5), |s| s.contains("Assets:Recovered"));
        assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);
    }
}

#[test]
fn explicit_failed_refreshes_changed_error_message_before_full_recovery() {
    let valid_entry =
        "1970-01-01 open Assets:Recovered CNY\n1970-01-01 open Expenses:Food\n2024-01-01 * \"Tea\"\n  Expenses:Food 5 CNY\n  Assets:Recovered -5 CNY\n";
    let base = CanonicalTempDir::new();
    let late_root = base.path().join("late_root");
    let late_entry = late_root.join("book.zhang");
    let note_path = base.path().join("note.zhang");
    let note_text = "1970-01-01 open Assets:Note CNY\n";
    std::fs::write(&note_path, note_text).expect("write note");
    let (note_uri, root_uri, entry_uri) = (
        path_to_uri(&note_path).expect("note uri"),
        path_to_uri(&late_root).expect("root uri"),
        path_to_uri(&late_entry).expect("entry uri"),
    );

    let mut client = MemoryClient::start(default_opts(Some(late_root.clone()), Some("book.zhang".to_owned())), Duration::from_millis(20));
    client.initialize(None, None);
    let _ = client.wait_show_message(Duration::from_secs(3));
    client.open_doc(&note_uri, "zhang", 1, note_text);
    let root_err = client.wait_diagnostics(Duration::from_secs(3), |p| {
        p.uri == note_uri && p.diagnostics.iter().any(|d| d.message.contains("explicit root"))
    });
    assert!(root_err.diagnostics.iter().any(|d| d.message.contains("explicit root")));

    // Create --root while --entry is still missing -> ConfigError immediately updates from root error to entry error.
    std::fs::create_dir_all(&late_root).expect("create late_root");
    client.notify::<DidChangeWatchedFiles>(DidChangeWatchedFilesParams {
        changes: vec![FileEvent {
            uri: root_uri,
            typ: FileChangeType::CREATED,
        }],
    });
    let entry_err = client.wait_diagnostics(Duration::from_secs(3), |p| {
        p.uri == note_uri && p.diagnostics.iter().any(|d| d.message.contains("explicit entry `book.zhang`"))
    });
    assert!(entry_err.diagnostics.iter().any(|d| d.message.contains("book.zhang")));

    // Now create --entry -> ConfigError clears and the ledger loads cleanly.
    std::fs::write(&late_entry, valid_entry).expect("create book.zhang");
    client.notify::<DidChangeWatchedFiles>(DidChangeWatchedFilesParams {
        changes: vec![FileEvent {
            uri: entry_uri.clone(),
            typ: FileChangeType::CREATED,
        }],
    });
    let cleared = client.wait_diagnostics(Duration::from_secs(5), |p| p.uri == note_uri && p.diagnostics.is_empty());
    assert!(cleared.diagnostics.is_empty());
    client.open_doc(&entry_uri, "zhang", 1, valid_entry);
    let _ = client.wait_hover_matching(&entry_uri, Position::new(4, 5), |s| s.contains("Assets:Recovered"));
    assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);
}

#[test]
fn explicit_root_recovery_selects_main_entry_deterministically_among_open_buffers() {
    let base = CanonicalTempDir::new();
    let late_root = base.path().join("late_root");
    let child_path = late_root.join("child.zhang");
    let main_path = late_root.join("main.zhang");
    let (root_uri, child_uri, main_uri) = (
        path_to_uri(&late_root).expect("root uri"),
        path_to_uri(&child_path).expect("child uri"),
        path_to_uri(&main_path).expect("main uri"),
    );
    let child_text = "1970-01-01 open Assets:Child CNY\n";
    let main_text = "include \"child.zhang\"\n1970-01-01 open Assets:FromMain CNY\n1970-01-01 open Expenses:Food\n2024-01-01 * \"Meal\"\n  Expenses:Food 5 CNY\n  Assets:FromMain -5 CNY\n";

    let mut client = MemoryClient::start(default_opts(Some(late_root.clone()), None), Duration::from_millis(20));
    client.initialize(None, None);
    let _ = client.wait_show_message(Duration::from_secs(3));

    // Open child.zhang FIRST, then main.zhang SECOND before the configured --root exists on disk.
    client.open_doc(&child_uri, "zhang", 1, child_text);
    client.open_doc(&main_uri, "zhang", 1, main_text);
    let _ = client.wait_diagnostics(Duration::from_secs(3), |p| {
        p.uri == main_uri && p.diagnostics.iter().any(|d| d.code == Some(NumberOrString::String("ConfigError".to_owned())))
    });

    // Create --root as an empty directory (no main.* on disk yet) -> recovery must deterministically pick open main.zhang.
    std::fs::create_dir_all(&late_root).expect("create late_root");
    client.notify::<DidChangeWatchedFiles>(DidChangeWatchedFilesParams {
        changes: vec![FileEvent {
            uri: root_uri,
            typ: FileChangeType::CREATED,
        }],
    });
    let cleared = client.wait_diagnostics(Duration::from_secs(5), |p| p.uri == main_uri && p.diagnostics.is_empty());
    assert!(cleared.diagnostics.is_empty());
    let _ = client.wait_hover_matching(&main_uri, Position::new(5, 5), |s| s.contains("Assets:FromMain"));
    assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);
}

#[test]
fn load_errors_anchor_consistently_at_entry_line_zero_without_blaming_healthy_plugins() {
    let healthy_lua = "return { name = \"healthy\", version = \"0.1.0\", types = { \"Router\" } }\n";
    let cases = [
        ("sub/x.lua", None),
        ("my x.lua", None),
        ("a is b.lua", None),
        ("missing.lua", Some("child.zhang")),
        ("my x.lua", Some("child.zhang")),
    ];
    for (missing_plugin, child_file) in cases {
        let dir = CanonicalTempDir::new();
        std::fs::write(dir.path().join("x.lua"), healthy_lua).expect("write x.lua");
        let second_line = match child_file {
            Some(child) => {
                std::fs::write(dir.path().join(child), format!("plugin \"{missing_plugin}\"\n")).expect("write child");
                format!("include \"{child}\"")
            }
            None => format!("plugin \"{missing_plugin}\""),
        };
        let main_path = dir.path().join("main.zhang");
        let text = format!("option \"features.plugin\" \"true\"\nplugin \"x.lua\"\n{second_line}\n1970-01-01 open Assets:Cash CNY\n");
        std::fs::write(&main_path, &text).expect("write main");
        let main_uri = path_to_uri(&main_path).expect("main uri");

        let mut opts = default_opts(Some(dir.path().to_path_buf()), None);
        opts.plugins = LspPluginMode::Read;
        let mut client = MemoryClient::start(opts, Duration::from_millis(20));
        client.initialize(Some(dir.path()), None);
        let diag = client.wait_diagnostics(Duration::from_secs(5), |p| {
            p.uri == main_uri && p.diagnostics.iter().any(|d| d.code == Some(NumberOrString::String("LoadError".to_owned())))
        });
        let err = diag
            .diagnostics
            .iter()
            .find(|d| d.code == Some(NumberOrString::String("LoadError".to_owned())))
            .expect("LoadError");
        assert_eq!(err.range, Range::new(Position::new(0, 0), Position::new(0, 0)), "{}: {:?}", missing_plugin, err);
        assert!(err.message.contains(missing_plugin), "message must name `{}`: {:?}", missing_plugin, err);
        assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);
    }
}

#[test]
fn general_ledger_analyzer_publishes_transaction_diagnostics_in_lsp() {
    const AUDIT_LUA: &str = r#"
local d = zhang.decimal
local M = {
  name = "ledger_audit",
  version = "0.1.0",
  types = { "Analyzer" },
  analysis_abi = 1,
  diagnostics = { { kind = "BalanceMismatch" } },
}
function M.analyze()
  local rows = zhang.query(
    "SELECT id, account, meta('expected_balance'), number(only('CNY', units(account_balance))) " ..
    "WHERE meta('expected_balance') IS NOT NULL ORDER BY seq, posting_index"
  ).rows
  local diagnostics = {}
  for _, row in ipairs(rows) do
    local txn_id, account, expected_text, actual = row[1], row[2], row[3], row[4]
    local expected_num = expected_text:match("^([+-]?%d+%.?%d*)%s+CNY$")
    if expected_num ~= nil then
      local actual_num = actual == json.null and "0" or actual
      if d(actual_num) ~= d(expected_num) then
        diagnostics[#diagnostics + 1] = {
          kind = "BalanceMismatch",
          target = { txn = txn_id },
          metas = { account = account, expected = expected_num, actual = actual_num },
          message = account .. " expected " .. expected_num .. " CNY, got " .. actual_num .. " CNY",
        }
      end
    end
  end
  return { diagnostics = diagnostics }
end
return M
"#;
    let dir = CanonicalTempDir::new();
    std::fs::write(dir.path().join("ledger_audit.lua"), AUDIT_LUA).expect("write analyzer");
    let main_path = dir.path().join("main.zhang");
    let main_text = concat!(
        "option \"features.plugin\" \"true\"\n",
        "option \"operating_currency\" \"CNY\"\n",
        "plugin \"ledger_audit.lua\"\n",
        "1970-01-01 commodity CNY\n",
        "1970-01-01 open Assets:Wallet\n",
        "1970-01-01 open Expenses:Food\n",
        "2024-01-01 * \"Deposit\"\n",
        "  Assets:Wallet 100 CNY\n",
        "    expected_balance: \"100 CNY\"\n",
        "  Expenses:Food -100 CNY\n",
        "2024-01-02 * \"Lunch\"\n",
        "  Assets:Wallet -20 CNY\n",
        "    expected_balance: \"70 CNY\"\n",
        "  Expenses:Food 20 CNY\n",
    );
    std::fs::write(&main_path, main_text).expect("write main");
    let main_uri = path_to_uri(&main_path).expect("main uri");
    let lunch_line = u32::try_from(
        main_text
            .lines()
            .position(|line| line.starts_with("2024-01-02 * \"Lunch\""))
            .expect("lunch line"),
    )
    .expect("u32");

    let mut opts = default_opts(Some(dir.path().to_path_buf()), None);
    opts.plugins = LspPluginMode::Read;
    let mut client = MemoryClient::start(opts, Duration::from_millis(20));
    client.initialize(Some(dir.path()), None);
    client.open_doc(&main_uri, "zhang", 1, main_text);

    let published = client.wait_diagnostics(Duration::from_secs(15), |p| {
        p.uri == main_uri
            && p.diagnostics
                .iter()
                .any(|d| d.source.as_deref() == Some(SEMANTIC_SOURCE) && d.code == Some(NumberOrString::String("PluginError".to_owned())))
    });
    let diag = published
        .diagnostics
        .iter()
        .find(|d| d.source.as_deref() == Some(SEMANTIC_SOURCE) && d.code == Some(NumberOrString::String("PluginError".to_owned())))
        .expect("PluginError diagnostic");
    assert_eq!(diag.severity, Some(DiagnosticSeverity::ERROR));
    assert_eq!(diag.range.start.line, lunch_line, "{diag:?}");
    assert_eq!(diag.message, "Plugin ledger_audit: Assets:Wallet expected 70 CNY, got 80 CNY");
    assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);
}
