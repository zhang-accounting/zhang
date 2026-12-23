//! `GET /api/editor/context`: the symbols of a ledger the source editor completes, describes and jumps to. The
//! snapshot is the same for both formats, names files as `/api/files` does and never by a path of the server, and is
//! read by `zhang-lsp` as it is.

use std::path::Path;

use axum::http::{header, StatusCode};
use axum::Router;
use serde_json::{json, Value};
use zhang_ast::{Directive, SpanInfo};
use zhang_lsp::{AccountStatus, Dialect, Document, LedgerContext};
use zhang_server::routes::editor::get_editor_context;
use zhang_testkit::fixtures::data_source_for;
use zhang_testkit::http::{data, get, post, router, state, Settings};
use zhang_testkit::ledger::Scratch;

const CONTEXT: &str = "/api/editor/context";

const MAIN: &str = r#"option "operating_currency" "CNY"
option "timezone" "UTC"
include "data/accounts.EXT"
include "data/2024/01.EXT"

1970-01-01 commodity USD
  precision: 4
  group: "Cash"
2024-01-01 price USD 7 CNY
2024-01-05 price USD 7.10 CNY
2999-01-01 price USD 9 CNY
"#;

const ACCOUNTS: &str = r#"; the accounts of the ledger

1970-01-01 open Assets:Bank CNY, USD
  alias: "工资卡"
1970-01-01 open Assets:Wallet
1970-01-01 open Assets:Old
2020-06-30 close Assets:Old
2010-01-01 open Assets:Reopened
2011-01-01 close Assets:Reopened
2012-01-01 open Assets:Reopened USD
1970-01-01 open Assets:Closing
2999-12-31 close Assets:Closing
1970-01-01 open Expenses:餐饮
"#;

const JANUARY: &str = r#"2024-01-02 * "星巴克" "拿铁" #coffee ^a-1
  invoice: "1"
  Expenses:餐饮 35.50 CNY
    receipt: "2"
  Assets:Bank -35.50 CNY
2024-01-03 * "Joe's \"Diner\"" "lunch" #trip
  Expenses:餐饮 0.0000001 USD
  Assets:Bank -0.0000001 USD
2024-01-04 * "星巴克" "again" #trip
  Expenses:餐饮 1 CNY
  Assets:Bank -1 CNY
2024-01-05 note Assets:Bank "call" #noted ^n-1
"#;

/// The ledger over three files, in the format of the extension `ext`, with `extra` in its main file.
fn ledger(ext: &str, extra: &str) -> Scratch {
    let main = format!("{}{extra}", MAIN.replace("EXT", ext));
    let (name, accounts, january) = (format!("main.{ext}"), format!("data/accounts.{ext}"), format!("data/2024/01.{ext}"));
    Scratch::with_files(&name, &[(&name, &main), (&accounts, ACCOUNTS), (&january, JANUARY)])
}

async fn server(dir: &Path, main: &str, settings: &Settings) -> Router {
    router(dir, main, data_source_for(main), settings).await
}

async fn context_of(ledger: &Scratch) -> Value {
    data(get_editor_context(state(ledger.ledger().expect("the ledger loads"))).await).await
}

/// The entry of `list` with the name `name`.
fn named<'a>(list: &'a Value, name: &str) -> &'a Value {
    let mut entries = list.as_array().expect("a list").iter();
    entries.find(|it| it["name"] == name).unwrap_or_else(|| panic!("{name} in {list}"))
}

fn names(list: &Value) -> Vec<&str> {
    list.as_array().expect("a list").iter().map(|it| it["name"].as_str().expect("a name")).collect()
}

#[tokio::test]
async fn the_symbols_of_every_file_are_listed_in_both_formats() {
    let budgets = [
        ("zhang", "2024-01-01 budget Food CNY\n2024-01-01 budget Fun CNY\n"),
        (
            "bean",
            "2024-01-01 custom \"budget\" \"Food\" \"CNY\"\n2024-01-01 custom \"budget\" \"Fun\" \"CNY\"\n",
        ),
    ];
    for (ext, extra) in budgets {
        let context = context_of(&ledger(ext, extra)).await;
        assert_eq!(context["format"], if ext == "bean" { "beancount" } else { "zhang" });
        assert_eq!(context["operating_currency"], "CNY");
        assert_eq!(
            names(&context["accounts"]),
            [
                "Assets:Bank",
                "Assets:Closing",
                "Assets:Old",
                "Assets:Reopened",
                "Assets:Wallet",
                "Expenses:餐饮"
            ],
            "{ext}"
        );
        // the last used first, then those of the other directives
        assert_eq!(context["payees"], json!(["星巴克", "Joe's \"Diner\""]), "{ext}");
        assert_eq!(context["tags"], json!(["trip", "coffee", "noted"]), "{ext}");
        assert_eq!(context["links"], json!(["a-1", "n-1"]), "{ext}");
        assert_eq!(context["budgets"], json!(["Food", "Fun"]), "{ext}");
        let keys = context["meta_keys"].as_array().expect("keys");
        for key in ["invoice", "receipt", "alias", "precision", "group"] {
            assert_eq!(keys.iter().filter(|it| *it == key).count(), 1, "{key} in {keys:?}");
        }
    }
}

#[tokio::test]
async fn an_account_has_its_state_its_exact_balances_and_its_definition() {
    for ext in ["zhang", "bean"] {
        let context = context_of(&ledger(ext, "")).await;
        let accounts = &context["accounts"];
        let file = format!("data/accounts.{ext}");
        assert_eq!(
            named(accounts, "Assets:Bank"),
            &json!({
                "name": "Assets:Bank", "status": "Open", "open_date": "1970-01-01", "close_date": null, "alias": "工资卡",
                "currencies": ["CNY", "USD"],
                "balances": [{"number": "-36.50", "commodity": "CNY"}, {"number": "-0.0000001", "commodity": "USD"}],
                "definition": {"file": file, "line": 3},
            })
        );
        let state = |name: &str| {
            let account = named(accounts, name);
            json!([account["status"], account["open_date"], account["close_date"], account["definition"]["line"]])
        };
        assert_eq!(state("Assets:Old"), json!(["Close", "1970-01-01", "2020-06-30", 6]));
        // the latest `open` counts, and a close to come has not closed the account
        assert_eq!(state("Assets:Reopened"), json!(["Open", "2012-01-01", null, 10]));
        assert_eq!(named(accounts, "Assets:Reopened")["currencies"], json!(["USD"]));
        assert_eq!(state("Assets:Closing"), json!(["Open", "1970-01-01", "2999-12-31", 11]));
        assert_eq!(named(accounts, "Assets:Wallet")["balances"], json!([]));
    }
}

#[tokio::test]
async fn a_commodity_has_its_precision_its_price_today_and_its_definition() {
    let context = context_of(&ledger("zhang", "")).await;
    let price = json!({"date": "2024-01-05", "number": "7.10", "commodity": "CNY"});
    let definition = json!({"file": "main.zhang", "line": 6});
    assert_eq!(
        named(&context["commodities"], "USD"),
        &json!({"name": "USD", "precision": 4, "latest_price": price, "definition": definition})
    );
    // the operating currency is defined by its option
    assert_eq!(
        named(&context["commodities"], "CNY"),
        &json!({"name": "CNY", "precision": 2, "latest_price": null, "definition": null})
    );
}

#[tokio::test]
async fn names_without_a_definition_are_listed_without_one() {
    let ledger = Scratch::zhang("2024-01-01 * \"\" \"no open\"\n  Assets:Typo 1 EUR\n  Assets:Other -1 EUR\n");
    let context = context_of(&ledger).await;
    for name in names(&context["accounts"]) {
        assert_eq!(named(&context["accounts"], name)["definition"], Value::Null, "{name}");
    }
    // an empty payee is none
    assert_eq!(context["payees"], json!([]));

    let empty = context_of(&Scratch::zhang("")).await;
    assert_eq!((&empty["accounts"], &empty["payees"], &empty["budgets"]), (&json!([]), &json!([]), &json!([])));
}

/// The files are named by their path within the ledger, however the ledger's directory is given and an `include` spells
/// them; a file outside it is not read, and its symbols are not listed.
#[tokio::test]
async fn no_path_of_the_server_is_told() {
    let scratch = Scratch::with_files(
        "ledger/main.zhang",
        &[
            ("ledger/data/a.zhang", "1970-01-01 commodity CNY\n1970-01-01 open Assets:Relative\n"),
            ("ledger/data/b.zhang", "1970-01-01 open Assets:Absolute\n"),
            ("shared/c.zhang", "1970-01-01 open Assets:Outside\n"),
        ],
    );
    let root = scratch.dir().join("ledger");
    let link = scratch.dir().join("link");
    std::os::unix::fs::symlink(&root, &link).unwrap();
    for dir in [root, link] {
        let absolute = dir.join("data/b.zhang");
        let main = format!(
            "include \"./data/../data/a.zhang\"\ninclude \"{}\"\ninclude \"../shared/c.zhang\"\n",
            absolute.display()
        );
        scratch.write("ledger/main.zhang", &main);
        let router = server(&dir, "main.zhang", &Settings::default()).await;
        let reply = get(&router, CONTEXT, &[]).await;
        assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
        let accounts = &reply.body["data"]["accounts"];
        assert_eq!(names(accounts), ["Assets:Absolute", "Assets:Relative"]);
        assert_eq!(named(accounts, "Assets:Relative")["definition"], json!({"file": "data/a.zhang", "line": 2}));
        assert_eq!(named(accounts, "Assets:Absolute")["definition"], json!({"file": "data/b.zhang", "line": 1}));
        let secret = scratch.dir().to_str().expect("a UTF-8 path");
        assert!(!reply.text().contains(secret) && !reply.text().contains(".."), "{}", reply.text());

        let files = get(&router, "/api/files", &[]).await;
        assert!(files.body["data"].as_array().unwrap().contains(&json!("data/a.zhang")), "{}", files.text());
    }
}

/// A directive that is in no file of the ledger, as one a plugin makes, has no definition rather than another place.
#[tokio::test]
async fn a_directive_outside_the_files_of_the_ledger_has_no_definition() {
    let mut ledger = Scratch::zhang("1970-01-01 open Assets:Elsewhere\n1970-01-01 open Assets:Made\n")
        .ledger()
        .expect("the ledger loads");
    for directive in &mut ledger.directives {
        match &directive.data {
            Directive::Open(open) if open.account.name() == "Assets:Elsewhere" => directive.span.filename = Some("/home/user/other.zhang".into()),
            Directive::Open(_) => directive.span = SpanInfo::default(),
            _ => {}
        }
    }
    let context = data(get_editor_context(state(ledger)).await).await;
    assert_eq!(names(&context["accounts"]), ["Assets:Elsewhere", "Assets:Made"]);
    for account in context["accounts"].as_array().unwrap() {
        assert_eq!(account["definition"], Value::Null, "{account}");
    }
    assert!(!context.to_string().contains("/home"), "{context}");
}

/// A directive made for a place without text neither has a definition nor takes those of its file's directives away.
#[tokio::test]
async fn a_directive_without_a_place_leaves_the_others_of_its_file_theirs() {
    let mut ledger = Scratch::zhang("1970-01-01 open Assets:A\n1970-01-01 open Assets:B\n1970-01-01 open Assets:C\n")
        .ledger()
        .expect("the ledger loads");
    for directive in &mut ledger.directives {
        if matches!(&directive.data, Directive::Open(open) if open.account.name() != "Assets:B") {
            (directive.span.start, directive.span.end) = (0, 0);
        }
    }
    let context = data(get_editor_context(state(ledger)).await).await;
    let accounts = &context["accounts"];
    assert_eq!(named(accounts, "Assets:A")["definition"], Value::Null);
    assert_eq!(named(accounts, "Assets:B")["definition"], json!({"file": "main.zhang", "line": 2}));
    assert_eq!(named(accounts, "Assets:C")["definition"], Value::Null);
}

#[tokio::test]
async fn it_needs_a_session_when_the_server_has_a_password() {
    let ledger = ledger("zhang", "");
    let settings = Settings {
        auth_credential: Some("admin:secret".to_owned()),
        session_secret: Some("test-session-secret".to_owned()),
        ..Settings::default()
    };
    let router = server(ledger.dir(), "main.zhang", &settings).await;
    let refused = get(&router, CONTEXT, &[]).await;
    assert_eq!((refused.status, refused.json()), (StatusCode::UNAUTHORIZED, json!({"message": "unauthorized"})));

    let login = post(&router, "/api/auth/login", &[], &json!({"username": "admin", "password": "secret"})).await;
    let cookie = login.header(header::SET_COOKIE.as_str()).expect("a session cookie");
    let session = cookie.split(';').next().unwrap_or_default();
    let reply = get(&router, CONTEXT, &[("cookie", session)]).await;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    assert_eq!(reply.body["data"]["format"], "zhang");
}

#[tokio::test]
async fn the_openapi_document_describes_it() {
    let ledger = ledger("zhang", "");
    let spec = get(&server(ledger.dir(), "main.zhang", &Settings::default()).await, "/openapi.json", &[])
        .await
        .json();
    let operation = &spec["paths"][CONTEXT]["get"];
    assert_eq!(operation["tags"], json!(["editor"]));
    let schema = operation["responses"]["200"]["content"]["application/json"]["schema"].to_string();
    for field in [
        "accounts",
        "open_date",
        "balances",
        "latest_price",
        "definition",
        "line",
        "meta_keys",
        "budgets",
    ] {
        assert!(schema.contains(&format!("\"{field}\"")), "{field} in {schema}");
    }
}

/// The editor's language features work on the snapshot as the server sends it.
#[tokio::test]
async fn the_language_features_read_it() {
    let context = context_of(&ledger("zhang", "")).await;
    let context = LedgerContext::from_json(&context.to_string()).expect("a snapshot zhang-lsp reads");
    let old = context.accounts.iter().find(|it| it.name == "Assets:Old").expect("the closed account");
    assert_eq!((old.status, old.close_date.as_deref()), (AccountStatus::Close, Some("2020-06-30")));

    let source = "2024-02-01 * \"星\n  Assets:Bank 1 USD\n";
    let document = Document::new(source, Dialect::Zhang);
    let payees = document.complete(15, &context).expect("payees");
    assert_eq!(payees.items[0].insert_text, "星巴克\"");
    let account = document.definition(20, &context).expect("a definition");
    assert_eq!((account.file.as_str(), account.line), ("data/accounts.zhang", 3));
    let commodity = document.definition(33, &context).expect("a definition");
    assert_eq!((commodity.file.as_str(), commodity.line), ("main.zhang", 6));
}

/// Converting `EditorContextEntity` directly into `zhang_lsp::LedgerContext` matches the JSON wire format.
#[test]
fn direct_conversion_matches_json_snapshot() {
    use zhang_server::editor_context::EditorContextEntity;

    let loaded = ledger("zhang", "2024-01-01 budget Food CNY\n").ledger().expect("the ledger loads");
    let entity = EditorContextEntity::of(&loaded).expect("editor context");
    let json = serde_json::to_string(&entity).expect("serialize editor context");
    let from_json = LedgerContext::from_json(&json).expect("parse editor context");
    let direct = LedgerContext::from(entity);
    assert_eq!(direct, from_json);
}

/// A span whose line exceeds `u32::MAX` yields no definition on both JSON and direct conversion paths.
#[test]
fn out_of_range_definition_line_is_omitted_consistently() {
    use zhang_server::editor_context::EditorContextEntity;

    let mut loaded = Scratch::zhang("1970-01-01 open Assets:Extreme\n").ledger().expect("the ledger loads");
    if usize::BITS > 32 {
        for directive in &mut loaded.directives {
            if matches!(directive.data, Directive::Open(_)) {
                directive.span.line = Some((u32::MAX as usize) + 1);
            }
        }
        let entity = EditorContextEntity::of(&loaded).expect("editor context");
        let json = serde_json::to_string(&entity).expect("serialize");
        let from_json = LedgerContext::from_json(&json).expect("parse");
        let direct = LedgerContext::from(entity);
        assert_eq!(direct, from_json);
        let account = direct.accounts.iter().find(|it| it.name == "Assets:Extreme").expect("account");
        assert_eq!(account.definition, None);
    }
}

/// `zhang-lsp` lists the options itself, as it cannot depend on `zhang-core`: it has every one the core reads.
#[test]
fn every_builtin_option_is_completed() {
    use strum::IntoEnumIterator;
    use zhang_core::options::BuiltinOption;

    let source = "option \"";
    let options = Document::new(source, Dialect::Zhang).complete(source.len() as u32, &LedgerContext::default());
    let offered = options.expect("options").items.into_iter().map(|it| it.label).collect::<Vec<_>>();
    for option in BuiltinOption::iter() {
        assert!(offered.iter().any(|it| it == option.as_ref()), "{} in {offered:?}", option.as_ref());
    }
}
