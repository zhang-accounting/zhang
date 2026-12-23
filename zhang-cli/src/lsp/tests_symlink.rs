//! Unix symlink, alias buffer ownership, and snapshot-pinned definition regression tests.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use lsp_types::notification::{DidChangeWatchedFiles, DidCloseTextDocument, DidSaveTextDocument};
use lsp_types::{
    DidChangeWatchedFilesParams, DidCloseTextDocumentParams, DidSaveTextDocumentParams, FileChangeType, FileEvent, GotoDefinitionResponse, HoverContents,
    Position, Range, TextDocumentIdentifier,
};
use tempfile::TempDir;
use zhang_core::data_source::DataSource;
use zhang_core::data_type::Dialect as CoreDialect;
use zhang_core::ledger::Ledger;

use crate::lsp::diagnostics::SEMANTIC_SOURCE;
use crate::lsp::overlay::OverlayDataSource;
use crate::lsp::tests::{default_opts, MemoryClient};
use crate::lsp::workspace::{path_to_uri, LedgerTarget, Workspace};
use crate::lsp::ExitOutcome;

#[test]
fn root_internal_symlink_alias_shares_overlay_and_escaping_symlink_is_blocked() {
    let dir = TempDir::new().expect("tempdir");
    let ledger_dir = dir.path().join("ledger");
    let data_dir = ledger_dir.join("data");
    let outside_dir = dir.path().join("outside");
    std::fs::create_dir_all(&data_dir).expect("mkdir data");
    std::fs::create_dir_all(&outside_dir).expect("mkdir outside");

    let real_path = data_dir.join("real.zhang");
    let alias_path = ledger_dir.join("alias.zhang");
    let escape_path = ledger_dir.join("escape.zhang");
    let secret_path = outside_dir.join("secret.zhang");

    std::fs::write(&real_path, "1970-01-01 open Assets:DiskOnly\n").expect("write real");
    std::fs::write(&secret_path, "1970-01-01 open Assets:SecretOutside\n").expect("write secret");
    std::os::unix::fs::symlink(&real_path, &alias_path).expect("internal symlink");
    std::os::unix::fs::symlink(&secret_path, &escape_path).expect("escaping symlink");
    std::fs::write(ledger_dir.join("main.zhang"), "include \"data/real.zhang\"\ninclude \"*.zhang\"\n").expect("write main");

    let target = LedgerTarget::new(ledger_dir, "main.zhang".to_owned(), CoreDialect::Zhang);
    let alias_key = target.canonical_relative_key(&alias_path).expect("alias inside root");
    let real_key = target.canonical_relative_key(&real_path).expect("real inside root");
    assert_eq!(alias_key, real_key);
    assert!(target.canonical_relative_key(&escape_path).is_none(), "escaping symlink rejected");
    assert!(target.resolve_within_root("escape.zhang").is_none());

    let mut overlays: HashMap<String, Arc<str>> = HashMap::new();
    overlays.insert(alias_key, Arc::from("1970-01-01 open Assets:FromAliasOverlay\n"));
    overlays.insert("data/unsaved.zhang".to_owned(), Arc::from("1970-01-01 open Assets:Unsaved\n"));
    let source = Arc::new(OverlayDataSource::new(target.clone(), overlays));
    assert!(source.get("escape.zhang".to_owned()).is_err(), "escaping symlink must not be read");
    let root_entries = source.list(String::new(), 64).expect("list root");
    assert!(!root_entries.iter().any(|e| e.name == "escape.zhang"), "escaping symlink must not be listed");

    let ledger = Ledger::load(target.root, "main.zhang".to_owned(), source).expect("load ledger");
    let accounts: Vec<&str> = ledger
        .directives
        .iter()
        .filter_map(|d| match &d.data {
            zhang_ast::Directive::Open(open) => Some(open.account.name()),
            _ => None,
        })
        .collect();
    assert!(accounts.contains(&"Assets:FromAliasOverlay"));
    assert!(!accounts.contains(&"Assets:DiskOnly"));
    assert!(!accounts.contains(&"Assets:SecretOutside"));
}

#[test]
fn wildcard_and_direct_symlink_include_deduplicates_transactions_balance_and_errors() {
    let dir = TempDir::new().expect("tempdir");
    let data_dir = dir.path().join("data");
    std::fs::create_dir_all(&data_dir).expect("mkdir data");

    let real_path = data_dir.join("real.zhang");
    let alias_path = dir.path().join("alias.zhang");
    std::fs::write(&real_path, "").expect("write empty real");
    std::os::unix::fs::symlink(&real_path, &alias_path).expect("symlink alias");
    let main_text = concat!(
        "option \"operating_currency\" \"CNY\"\n",
        "1970-01-01 open Assets:Cash CNY\n",
        "1970-01-01 open Expenses:Food\n",
        "include \"data/real.zhang\"\n",
        "include \"*.zhang\"\n",
    );
    std::fs::write(dir.path().join("main.zhang"), main_text).expect("write main");

    let overlay_text = concat!(
        "2024-01-01 * \"Cafe\"\n  Expenses:Food 10 CNY\n  Assets:Cash -10 CNY\n",
        "2024-01-02 * \"Broken\"\n  Expenses:Food 10 CNY\n  Assets:Cash -5 CNY\n",
    );
    let target = LedgerTarget::new(dir.path().to_path_buf(), "main.zhang".to_owned(), CoreDialect::Zhang);
    let mut overlays = HashMap::new();
    overlays.insert("data/real.zhang".to_owned(), Arc::from(overlay_text));
    let source = Arc::new(OverlayDataSource::new(target.clone(), overlays));
    let ledger = Ledger::load(target.root, "main.zhang".to_owned(), source).expect("load ledger");

    let txn_count = ledger
        .directives
        .iter()
        .filter(|d| matches!(d.data, zhang_ast::Directive::Transaction(_)))
        .count();
    assert_eq!(txn_count, 2, "duplicate include via alias must not double-load transactions");
    assert_eq!(ledger.errors.len(), 1, "unbalanced transaction must be reported exactly once");

    let alias_uri = path_to_uri(&alias_path).expect("alias uri");
    let mut client = MemoryClient::start(default_opts(Some(dir.path().to_path_buf()), None), Duration::from_millis(20));
    client.initialize(Some(dir.path()), None);
    let clean_tx = "2024-01-01 * \"Cafe\"\n  Expenses:Food 10 CNY\n  Assets:Cash -10 CNY\n";
    client.open_doc(&alias_uri, "zhang", 1, clean_tx);
    let HoverContents::Markup(md) = client.wait_hover(&alias_uri, Position::new(2, 5)).contents else {
        panic!("expected markup hover");
    };
    assert!(
        md.value.contains("-10 CNY") && !md.value.contains("-20 CNY"),
        "hover balance doubled: {}",
        md.value
    );
    assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);
}

#[test]
fn dual_uri_alias_buffers_keep_deterministic_owner_and_isolated_diagnostics() {
    let dir = TempDir::new().expect("tempdir");
    let data_dir = dir.path().join("data");
    std::fs::create_dir_all(&data_dir).expect("mkdir data");

    let real_path = data_dir.join("real.zhang");
    let alias_path = dir.path().join("alias.zhang");
    std::fs::write(&real_path, "1970-01-01 open Assets:Cash CNY\n").expect("write real");
    std::os::unix::fs::symlink(&real_path, &alias_path).expect("symlink alias");
    let main_path = dir.path().join("main.zhang");
    let main_text = "1970-01-01 open Expenses:Food\ninclude \"data/real.zhang\"\n2024-01-01 * \"Use\"\n  Expenses:Food 5 CNY\n  Assets:Cash -5 CNY\n";
    std::fs::write(&main_path, main_text).expect("write main");

    let (real_uri, alias_uri, main_uri) = (
        path_to_uri(&real_path).expect("real uri"),
        path_to_uri(&alias_path).expect("alias uri"),
        path_to_uri(&main_path).expect("main uri"),
    );
    let broken_long = concat!(
        "1970-01-01 open Assets:Cash CNY\n; pad1\n; pad2\n; pad3\n; pad4\n",
        "2024-01-02 * \"Broken\"\n  Expenses:Food 10 CNY\n  Assets:Cash -4 CNY\n",
    );
    let clean_short = "1970-01-01 open Assets:Cash CNY\n";

    let mut client = MemoryClient::start(default_opts(Some(dir.path().to_path_buf()), None), Duration::from_millis(20));
    client.initialize(Some(dir.path()), None);
    client.open_doc(&main_uri, "zhang", 1, main_text);
    client.open_doc(&real_uri, "zhang", 1, broken_long);
    client.open_doc(&alias_uri, "zhang", 1, clean_short);
    let _ = client.wait_hover(&main_uri, Position::new(4, 5));
    let _ = client.drain_publish_diagnostics(Duration::from_millis(60));

    // Edit A -> A becomes owner; collect EVERY notification across the cycle and prove B never got A's semantic error.
    client.change_range(&real_uri, 2, Range::new(Position::new(1, 0), Position::new(1, 0)), "; edited\n");
    let (a_diag, mut cycle) = client.wait_diagnostics_collecting(Duration::from_secs(5), |p| {
        p.uri == real_uri && p.version == Some(2) && p.diagnostics.iter().any(|d| d.source.as_deref() == Some(SEMANTIC_SOURCE))
    });
    assert!(a_diag.diagnostics.iter().any(|d| d.message == "Transaction is Unbalanced"));
    cycle.extend(client.drain_publish_diagnostics(Duration::from_millis(100)));
    assert!(
        !cycle
            .iter()
            .any(|p| p.uri == alias_uri && p.diagnostics.iter().any(|d| d.source.as_deref() == Some(SEMANTIC_SOURCE))),
        "mismatched alias buffer B must never receive A's semantic errors: {:?}",
        cycle
    );

    let def = client.goto_definition(&main_uri, Position::new(4, 5)).expect("definition");
    assert!(matches!(def, GotoDefinitionResponse::Link(ref l) if l[0].target_uri == real_uri));

    // Close active owner A -> falls back deterministically to remaining alias B.
    client.notify::<DidCloseTextDocument>(DidCloseTextDocumentParams {
        text_document: TextDocumentIdentifier { uri: real_uri },
    });
    let _ = client.wait_diagnostics(Duration::from_secs(5), |p| p.uri == alias_uri && p.diagnostics.is_empty());
    let def_after = client.goto_definition(&main_uri, Position::new(4, 5)).expect("definition after close");
    assert!(matches!(def_after, GotoDefinitionResponse::Link(ref l) if l[0].target_uri == alias_uri));
    assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);
}

#[test]
fn symlink_repoint_and_atomic_replace_refresh_uri_index_and_diagnostics() {
    let dir = TempDir::new().expect("tempdir");
    let (a_path, b_path, alias_path, main_path) = (
        dir.path().join("a.zhang"),
        dir.path().join("b.zhang"),
        dir.path().join("alias.zhang"),
        dir.path().join("main.zhang"),
    );
    std::fs::write(&a_path, "1970-01-01 open Assets:FromA CNY\n").expect("write a");
    std::fs::write(&b_path, "1970-01-01 open Assets:FromB CNY\n").expect("write b");
    std::os::unix::fs::symlink(&a_path, &alias_path).expect("symlink a");
    let main_text =
        "include \"a.zhang\"\ninclude \"b.zhang\"\n1970-01-01 open Expenses:Food\n2024-01-01 * \"Probe\"\n  Assets:FromA 0 CNY\n  Assets:FromB 0 CNY\n";
    std::fs::write(&main_path, main_text).expect("write main");

    let (alias_uri, main_uri) = (path_to_uri(&alias_path).expect("alias uri"), path_to_uri(&main_path).expect("main uri"));
    let mut client = MemoryClient::start(default_opts(Some(dir.path().to_path_buf()), None), Duration::from_millis(20));
    client.initialize(Some(dir.path()), None);
    client.open_doc(&main_uri, "zhang", 1, main_text);
    let broken = "1970-01-01 open Assets:FromOverlay CNY\n2024-01-01 * \"Bad\"\n  Expenses:Food 9 CNY\n  Assets:FromOverlay -2 CNY\n";
    client.open_doc(&alias_uri, "zhang", 1, broken);
    let _ = client.wait_diagnostics(Duration::from_secs(5), |p| {
        p.uri == alias_uri && p.diagnostics.iter().any(|d| d.source.as_deref() == Some(SEMANTIC_SOURCE))
    });

    // 1. Repoint alias.zhang -> b.zhang: a.zhang reverts to disk (`Assets:FromA`), b.zhang takes alias overlay (`Assets:NowInB`).
    std::fs::remove_file(&alias_path).expect("rm alias");
    std::os::unix::fs::symlink(&b_path, &alias_path).expect("repoint alias to b");
    client.notify::<DidChangeWatchedFiles>(DidChangeWatchedFilesParams {
        changes: vec![FileEvent {
            uri: alias_uri.clone(),
            typ: FileChangeType::CHANGED,
        }],
    });
    client.change_range(
        &alias_uri,
        2,
        Range::new(Position::new(0, 0), Position::new(4, 0)),
        "1970-01-01 open Assets:NowInB CNY\n",
    );
    let _ = client.wait_hover_matching(&alias_uri, Position::new(0, 20), |s| s.contains("Assets:NowInB"));
    let _ = client.wait_hover_matching(&main_uri, Position::new(4, 5), |s| s.contains("opened `1970-01-01`"));
    let def_a = client
        .goto_definition(&main_uri, Position::new(4, 5))
        .expect("Assets:FromA resolves to a.zhang");
    assert!(matches!(def_a, GotoDefinitionResponse::Link(ref l) if l[0].target_uri == path_to_uri(&a_path).expect("a uri")));
    assert!(
        client.goto_definition(&main_uri, Position::new(5, 5)).is_none(),
        "Assets:FromB definition must disappear while overlaid by Assets:NowInB"
    );

    // 2. Atomically replace alias.zhang with regular file (not included) + didSave; inspect ALL buffered diagnostics in this cycle.
    let tmp_path = dir.path().join("alias.zhang.tmp");
    let atomic_text = "1970-01-01 open Assets:RegularOnly CNY\n2024-01-02 * \"Unbal\"\n  Expenses:Food 8 CNY\n  Assets:RegularOnly -1 CNY\n";
    std::fs::write(&tmp_path, atomic_text).expect("write tmp");
    std::fs::rename(&tmp_path, &alias_path).expect("atomic rename");
    let _ = client.drain_publish_diagnostics(Duration::from_millis(50));
    client.notify::<DidSaveTextDocument>(DidSaveTextDocumentParams {
        text_document: TextDocumentIdentifier { uri: alias_uri.clone() },
        text: Some(atomic_text.to_owned()),
    });
    let _ = client.wait_hover_matching(&main_uri, Position::new(5, 5), |s| s.contains("opened `1970-01-01`"));
    let def_b_restored = client
        .goto_definition(&main_uri, Position::new(5, 5))
        .expect("Assets:FromB resolves to b.zhang");
    assert!(matches!(def_b_restored, GotoDefinitionResponse::Link(ref l) if l[0].target_uri == path_to_uri(&b_path).expect("b uri")));
    let cycle_after_save = client.drain_publish_diagnostics(Duration::from_millis(80));
    assert!(
        !cycle_after_save
            .iter()
            .any(|p| p.uri == alias_uri && p.diagnostics.iter().any(|d| d.source.as_deref() == Some(SEMANTIC_SOURCE))),
        "unincluded regular alias.zhang must never receive semantic errors after atomic save: {:?}",
        cycle_after_save
    );
    assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);
}

#[test]
fn symlink_entry_keeps_identical_dialect_and_include_base_across_all_discovery_modes() {
    let dir = TempDir::new().expect("tempdir");
    let ledger_dir = dir.path().join("ledger");
    let data_dir = ledger_dir.join("data");
    std::fs::create_dir_all(&data_dir).expect("mkdir data");

    let book_path = data_dir.join("book.zhang");
    let entry_link = ledger_dir.join("main.bean");
    let book_text = "option \"operating_currency\" \"USD\"\ninclude \"sub.bean\"\n1970-01-01 open Expenses:Food\n2024-01-01 txn \"Market\"\n  Expenses:Food 10 USD\n  Assets:RootSub -10 USD\n";
    std::fs::write(&book_path, book_text).expect("write book");
    std::os::unix::fs::symlink(&book_path, &entry_link).expect("symlink main.bean");
    std::fs::write(ledger_dir.join("sub.bean"), "1970-01-01 open Assets:RootSub USD\n").expect("write root sub");
    std::fs::write(data_dir.join("sub.bean"), "1970-01-01 open Assets:DataSub USD\n").expect("write data sub");

    let configs = [
        (Workspace::new(None, None), vec![ledger_dir.clone()], None),
        (Workspace::new(Some(ledger_dir.clone()), None), Vec::new(), None),
        (Workspace::new(Some(ledger_dir.clone()), Some("main.bean".to_owned())), Vec::new(), None),
        (Workspace::new(None, Some(entry_link.to_string_lossy().into_owned())), Vec::new(), None),
        (Workspace::new(None, None), vec![ledger_dir.clone()], Some("main.bean".to_owned())),
    ];

    for (mut ws, roots, init_entry) in configs {
        ws.configure(roots, init_entry);
        let target = ws.target().expect("configured target").clone();
        assert_eq!(target.entry, "main.bean");
        assert_eq!(target.dialect, CoreDialect::Beancount);
        assert_eq!(target.canonical_entry_key(), "data/book.zhang");

        let mut overlays = HashMap::new();
        overlays.insert("data/book.zhang".to_owned(), Arc::from(book_text));
        let source = Arc::new(OverlayDataSource::new(target.clone(), overlays));
        let ledger = Ledger::load(target.root, target.entry, source).expect("load symlink entry");
        assert!(ledger.errors.is_empty(), "expected zero errors: {:?}", ledger.errors);
        let accounts: Vec<&str> = ledger
            .directives
            .iter()
            .filter_map(|d| match &d.data {
                zhang_ast::Directive::Open(open) => Some(open.account.name()),
                _ => None,
            })
            .collect();
        assert!(accounts.contains(&"Assets:RootSub") && !accounts.contains(&"Assets:DataSub"));
    }
}

#[test]
fn multi_hop_symlink_chain_atomic_replace_refreshes_indirect_alias() {
    let dir = TempDir::new().expect("tempdir");
    let (a_path, via_path, alias_path, main_path) = (
        dir.path().join("a.zhang"),
        dir.path().join("via.zhang"),
        dir.path().join("alias.zhang"),
        dir.path().join("main.zhang"),
    );
    std::fs::write(&a_path, "1970-01-01 open Assets:DiskA CNY\n").expect("write a");
    std::os::unix::fs::symlink(&a_path, &via_path).expect("via -> a");
    std::os::unix::fs::symlink(&via_path, &alias_path).expect("alias -> via");
    let main_text = "include \"via.zhang\"\ninclude \"a.zhang\"\n2024-01-01 * \"Probe\"\n  Assets:DiskA 0 CNY\n  Assets:UnsavedVia 0 CNY\n";
    std::fs::write(&main_path, main_text).expect("write main");

    let (via_uri, alias_uri, main_uri) = (
        path_to_uri(&via_path).expect("via uri"),
        path_to_uri(&alias_path).expect("alias uri"),
        path_to_uri(&main_path).expect("main uri"),
    );
    let mut client = MemoryClient::start(default_opts(Some(dir.path().to_path_buf()), None), Duration::from_millis(20));
    client.initialize(Some(dir.path()), None);
    client.open_doc(&main_uri, "zhang", 1, main_text);
    client.open_doc(&alias_uri, "zhang", 1, "1970-01-01 open Assets:InitialAlias CNY\n");
    let _ = client.wait_hover_matching(&alias_uri, Position::new(0, 20), |s| s.contains("Assets:InitialAlias"));

    // Atomically replace intermediate symlink `via.zhang` with a regular file and report only `via.zhang` CHANGED.
    let tmp = dir.path().join("via.zhang.tmp");
    std::fs::write(&tmp, "1970-01-01 open Assets:DiskVia CNY\n").expect("write tmp");
    std::fs::rename(&tmp, &via_path).expect("atomic replace via");
    client.notify::<DidChangeWatchedFiles>(DidChangeWatchedFilesParams {
        changes: vec![FileEvent {
            uri: via_uri,
            typ: FileChangeType::CHANGED,
        }],
    });
    client.change_range(
        &alias_uri,
        2,
        Range::new(Position::new(0, 0), Position::new(1, 0)),
        "1970-01-01 open Assets:UnsavedVia CNY\n",
    );

    let _ = client.wait_hover_matching(&main_uri, Position::new(3, 5), |s| s.contains("Assets:DiskA"));
    let _ = client.wait_hover_matching(&main_uri, Position::new(4, 5), |s| s.contains("Assets:UnsavedVia"));
    assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);
}

#[test]
fn definition_stays_consistent_with_last_successful_snapshot_on_failed_owner() {
    let dir = TempDir::new().expect("tempdir");
    let data_dir = dir.path().join("data");
    std::fs::create_dir_all(&data_dir).expect("mkdir data");
    let (real_path, alias_path, main_path) = (data_dir.join("real.zhang"), dir.path().join("alias.zhang"), dir.path().join("main.zhang"));
    std::fs::write(&real_path, "1970-01-01 open Assets:Cash CNY\n").expect("write real");
    std::os::unix::fs::symlink(&real_path, &alias_path).expect("symlink alias");
    let main_text = "include \"data/real.zhang\"\n1970-01-01 open Expenses:Food\n2024-01-01 * \"Use\"\n  Expenses:Food 5 CNY\n  Assets:Cash -5 CNY\n";
    std::fs::write(&main_path, main_text).expect("write main");

    let (real_uri, alias_uri, main_uri) = (
        path_to_uri(&real_path).expect("real uri"),
        path_to_uri(&alias_path).expect("alias uri"),
        path_to_uri(&main_path).expect("main uri"),
    );
    let mut client = MemoryClient::start(default_opts(Some(dir.path().to_path_buf()), None), Duration::from_millis(20));
    client.initialize(Some(dir.path()), None);
    client.open_doc(&main_uri, "zhang", 1, main_text);
    client.open_doc(&real_uri, "zhang", 1, "1970-01-01 open Assets:Cash CNY\n");
    let _ = client.wait_hover_matching(&main_uri, Position::new(4, 5), |s| s.contains("Assets:Cash"));

    // Open alias B with invalid line 0 -> B becomes owner and reload fails; definition must still resolve to matching A, NOT B.
    client.open_doc(&alias_uri, "zhang", 1, "BROKEN LINE ZERO !!!\n");
    let _ = client.drain_publish_diagnostics(Duration::from_millis(80));
    let def1 = client.goto_definition(&main_uri, Position::new(4, 5)).expect("def still points to A");
    assert!(matches!(def1, GotoDefinitionResponse::Link(ref l) if l[0].target_uri == real_uri && l[0].target_range.start.line == 0));

    // Close A while B stays broken -> no open buffer matches last valid snapshot -> definition must return None.
    client.notify::<DidCloseTextDocument>(DidCloseTextDocumentParams {
        text_document: TextDocumentIdentifier { uri: real_uri },
    });
    let _ = client.drain_publish_diagnostics(Duration::from_millis(80));
    assert!(client.goto_definition(&main_uri, Position::new(4, 5)).is_none(), "must not jump to broken B");

    // Fix B and move `open` to line 1 -> wait until definition reflects new line 1 on B (proving new generation succeeded).
    client.change_range(
        &alias_uri,
        2,
        Range::new(Position::new(0, 0), Position::new(1, 0)),
        "; moved\n1970-01-01 open Assets:Cash CNY\n",
    );
    let mut saw_moved_line = false;
    for _ in 0..80 {
        if let Some(GotoDefinitionResponse::Link(links)) = client.goto_definition(&main_uri, Position::new(4, 5)) {
            if links[0].target_uri == alias_uri && links[0].target_range.start.line == 1 {
                saw_moved_line = true;
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(saw_moved_line, "definition must move to line 1 of fixed B after reload completes");
    assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);
}

#[test]
fn repointing_via_symlink_to_broken_file_never_jumps_to_broken_lines() {
    let dir = TempDir::new().expect("tempdir");
    let (a_path, b_path, via_path, main_path) = (
        dir.path().join("a.zhang"),
        dir.path().join("b.zhang"),
        dir.path().join("via.zhang"),
        dir.path().join("main.zhang"),
    );
    std::fs::write(&a_path, "1970-01-01 open Assets:Cash CNY\n").expect("write a");
    let broken_b = "INVALID SYNTAX LINE ZERO {{{{\n";
    std::fs::write(&b_path, broken_b).expect("write broken b");
    std::os::unix::fs::symlink(&a_path, &via_path).expect("via -> a");
    let main_text = "include \"via.zhang\"\n1970-01-01 open Expenses:Food\n2024-01-01 * \"Use\"\n  Expenses:Food 5 CNY\n  Assets:Cash -5 CNY\n";
    std::fs::write(&main_path, main_text).expect("write main");

    let (a_uri, b_uri, via_uri, main_uri) = (
        path_to_uri(&a_path).expect("a uri"),
        path_to_uri(&b_path).expect("b uri"),
        path_to_uri(&via_path).expect("via uri"),
        path_to_uri(&main_path).expect("main uri"),
    );
    let mut client = MemoryClient::start(default_opts(Some(dir.path().to_path_buf()), None), Duration::from_millis(20));
    client.initialize(Some(dir.path()), None);
    client.open_doc(&main_uri, "zhang", 1, main_text);
    // Open broken B (unincluded) before initial load succeeds.
    client.open_doc(&b_uri, "zhang", 1, broken_b);
    let _ = client.wait_hover_matching(&main_uri, Position::new(4, 5), |s| s.contains("Assets:Cash"));

    // Repoint via.zhang -> b.zhang and notify watchedFiles so reload fails while retaining previous snapshot.
    std::fs::remove_file(&via_path).expect("rm via");
    std::os::unix::fs::symlink(&b_path, &via_path).expect("via -> b");
    client.notify::<DidChangeWatchedFiles>(DidChangeWatchedFilesParams {
        changes: vec![FileEvent {
            uri: via_uri,
            typ: FileChangeType::CHANGED,
        }],
    });
    let _ = client.drain_publish_diagnostics(Duration::from_millis(100));

    // 1. With broken B OPEN: definition must stay pinned to A (never B).
    let def_open = client.goto_definition(&main_uri, Position::new(4, 5));
    assert!(
        matches!(def_open, Some(GotoDefinitionResponse::Link(ref l)) if l[0].target_uri == a_uri),
        "must never jump to open broken B: {:?}",
        def_open
    );

    // 2. With broken B CLOSED: definition must STILL stay pinned to A (never resolve live via.zhang -> B).
    client.notify::<DidCloseTextDocument>(DidCloseTextDocumentParams {
        text_document: TextDocumentIdentifier { uri: b_uri },
    });
    let _ = client.drain_publish_diagnostics(Duration::from_millis(100));
    let def_closed = client.goto_definition(&main_uri, Position::new(4, 5));
    assert!(
        matches!(def_closed, Some(GotoDefinitionResponse::Link(ref l)) if l[0].target_uri == a_uri),
        "must never jump to closed broken B: {:?}",
        def_closed
    );
    assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);
}

#[test]
fn replacing_snapshot_target_file_with_symlink_returns_none_for_open_and_closed_target() {
    let dir = TempDir::new().expect("tempdir");
    let (a_path, b_path, via_path, main_path) = (
        dir.path().join("a.zhang"),
        dir.path().join("b.zhang"),
        dir.path().join("via.zhang"),
        dir.path().join("main.zhang"),
    );
    std::fs::write(&a_path, "1970-01-01 open Assets:Cash CNY\n").expect("write a");
    let broken_b = "INVALID SYNTAX LINE ZERO {{{{\n";
    std::fs::write(&b_path, broken_b).expect("write broken b");
    std::os::unix::fs::symlink(&a_path, &via_path).expect("via -> a");
    let main_text = "include \"via.zhang\"\n1970-01-01 open Expenses:Food\n2024-01-01 * \"Use\"\n  Expenses:Food 5 CNY\n  Assets:Cash -5 CNY\n";
    std::fs::write(&main_path, main_text).expect("write main");

    let (a_uri, b_uri, main_uri) = (
        path_to_uri(&a_path).expect("a uri"),
        path_to_uri(&b_path).expect("b uri"),
        path_to_uri(&main_path).expect("main uri"),
    );
    let mut client = MemoryClient::start(default_opts(Some(dir.path().to_path_buf()), None), Duration::from_millis(20));
    client.initialize(Some(dir.path()), None);
    // Open only main so the initial snapshot captures A from disk (A and B both closed).
    client.open_doc(&main_uri, "zhang", 1, main_text);
    let _ = client.wait_hover_matching(&main_uri, Position::new(4, 5), |s| s.contains("Assets:Cash"));

    // Keep via -> a intact, atomically replace regular file A with symlink a -> b, and reload.
    let tmp_link = dir.path().join("a.tmp.link");
    std::os::unix::fs::symlink(&b_path, &tmp_link).expect("tmp link -> b");
    std::fs::rename(&tmp_link, &a_path).expect("atomic replace a with symlink -> b");
    client.notify::<DidChangeWatchedFiles>(DidChangeWatchedFilesParams {
        changes: vec![FileEvent {
            uri: a_uri,
            typ: FileChangeType::CHANGED,
        }],
    });
    // Wait deterministically for the failed background reload to publish broken B's parse error.
    let fail_diag = client.wait_diagnostics(Duration::from_secs(5), |p| p.uri == b_uri && !p.diagnostics.is_empty());
    assert!(!fail_diag.diagnostics.is_empty(), "expected parse diagnostic for newly linked broken B");

    // 1. Open broken B after the failed reload: definition must return None (never jump to B).
    client.open_doc(&b_uri, "zhang", 1, broken_b);
    let _ = client.wait_diagnostics(Duration::from_secs(5), |p| p.uri == b_uri && p.version == Some(1) && !p.diagnostics.is_empty());
    let def_open = client.goto_definition(&main_uri, Position::new(4, 5));
    assert!(
        def_open.is_none(),
        "must return None when snapshot target A now symlinks to open B: {:?}",
        def_open
    );

    // 2. Close broken B: definition must still return None (never jump to closed B).
    client.notify::<DidCloseTextDocument>(DidCloseTextDocumentParams {
        text_document: TextDocumentIdentifier { uri: b_uri },
    });
    let _ = client.drain_publish_diagnostics(Duration::from_millis(100));
    let def_closed = client.goto_definition(&main_uri, Position::new(4, 5));
    assert!(
        def_closed.is_none(),
        "must return None when snapshot target A now symlinks to closed B: {:?}",
        def_closed
    );
    assert_eq!(client.shutdown(), ExitOutcome::CleanAfterExit);
}

#[test]
fn symlinked_parent_directory_entry_resolves_identical_relative_includes() {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path().join("ledger");
    let nested = root.join("data/2024");
    std::fs::create_dir_all(&nested).expect("mkdir nested");
    std::os::unix::fs::symlink(&nested, root.join("views")).expect("views -> data/2024");

    let book_text = "option \"operating_currency\" \"USD\"\ninclude \"../shared.bean\"\n1970-01-01 open Expenses:Food\n2024-01-01 txn \"Lunch\"\n  Expenses:Food 5 USD\n  Assets:RootShared -5 USD\n";
    std::fs::write(nested.join("book.bean"), book_text).expect("write book");
    std::fs::write(root.join("shared.bean"), "1970-01-01 open Assets:RootShared USD\n").expect("write root shared");
    std::fs::write(root.join("data/shared.bean"), "1970-01-01 open Assets:DataShared USD\n").expect("write data shared");
    let abs_logical_entry = root.join("views/book.bean").to_string_lossy().into_owned();

    let cases = [
        (Workspace::new(Some(root.clone()), Some("views/book.bean".to_owned())), Vec::new(), None),
        (Workspace::new(Some(root.clone()), Some(abs_logical_entry.clone())), Vec::new(), None),
        (Workspace::new(None, None), vec![root.clone()], Some("views/book.bean".to_owned())),
        (Workspace::new(None, None), vec![root.clone()], Some(abs_logical_entry)),
    ];
    for (mut ws, roots, entry_file) in cases {
        ws.configure(roots, entry_file);
        let target = ws.target().expect("configured target").clone();
        assert_eq!((target.entry.as_str(), target.dialect), ("views/book.bean", CoreDialect::Beancount));
        let source = Arc::new(OverlayDataSource::new(target.clone(), HashMap::new()));
        let ledger = Ledger::load(target.root, target.entry, source).expect("load ledger");
        assert!(ledger.errors.is_empty(), "unexpected errors: {:?}", ledger.errors);
        let opens: Vec<&str> = ledger
            .directives
            .iter()
            .filter_map(|d| match &d.data {
                zhang_ast::Directive::Open(open) => Some(open.account.name()),
                _ => None,
            })
            .collect();
        assert!(opens.contains(&"Assets:RootShared") && !opens.contains(&"Assets:DataShared"));
    }
}
