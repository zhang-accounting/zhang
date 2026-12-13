use serde_json::{json, Value};
use zhang_testkit::ledger::Scratch;

use super::PluginWrites;
use crate::ReloadSender;

const LEDGER: &str = "option \"operating_currency\" \"USD\"\n1970-01-01 open Assets:Cash\n1970-01-01 open Expenses:Food USD\n";

fn reload_sender() -> ReloadSender {
    let (sender, _receiver) = tokio::sync::mpsc::channel(1);
    ReloadSender::new(sender)
}

fn preview(ledger: &zhang_core::ledger::Ledger, directives: Value) -> Value {
    let writes = PluginWrites::new();
    let reload = reload_sender();
    let directives = directives.as_array().unwrap().clone();
    serde_json::to_value(super::preview(ledger, &writes, &reload, "p", &directives)).unwrap()
}

fn ok(ledger: &zhang_core::ledger::Ledger, directives: Value) -> Value {
    let answer = preview(ledger, directives);
    assert!(answer["Ok"].is_object(), "{answer}");
    answer["Ok"].clone()
}

#[test]
fn a_price_is_validated_and_checks_defined_commodities() {
    let scratch = Scratch::zhang(&format!("{LEDGER}1970-01-01 commodity JPY\n1970-01-01 commodity CNY\n"));
    let ledger = scratch.ledger().unwrap();
    let price = |fields: Value| {
        let mut object = json!({"kind": "price", "date": "2026-10-13", "currency": "JPY", "amount": "0.047525", "quote_currency": "CNY"});
        object.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
        object
    };

    let clean = ok(
        &ledger,
        json!([price(json!({"date": "2026-10-13T09:30:00", "metas": [{"key": "source", "value": "fx"}]}))]),
    );
    assert_eq!(clean["ok"], true, "{clean}");
    assert_eq!(clean["file"], "data/2026/10.zhang");
    assert_eq!(clean["entries"][0]["text"], "2026-10-13 09:30:00 price JPY 0.047525 CNY\n  source: \"fx\"");
    assert!(clean["token"].is_string(), "{clean}");

    // omitting quote_currency defaults to the ledger's operating_currency (USD)
    let default_quote = ok(&ledger, json!([{"kind": "price", "date": "2026-10-13", "currency": "JPY", "amount": "0.0067"}]));
    assert_eq!(default_quote["ok"], true, "{default_quote}");
    assert_eq!(default_quote["entries"][0]["text"], "2026-10-13 price JPY 0.0067 USD");

    // field validation: invalid date, invalid currency, non-positive/invalid amount, invalid quote_currency
    let wrong = ok(
        &ledger,
        json!([price(json!({"date": "soon", "currency": "1JPY", "amount": "0", "quote_currency": "1CNY"}))]),
    );
    assert_eq!(wrong["ok"], false);
    assert_eq!(wrong["token"], Value::Null);
    assert_eq!(wrong["entries"][0]["text"], Value::Null);
    let kinds: Vec<_> = wrong["entries"][0]["field_errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|error| (error["field"].as_str().unwrap().to_owned(), error["kind"].as_str().unwrap().to_owned()))
        .collect();
    assert_eq!(
        kinds,
        vec![
            ("date".to_owned(), "invalid_date".to_owned()),
            ("currency".to_owned(), "invalid_commodity".to_owned()),
            ("amount".to_owned(), "invalid_amount".to_owned()),
            ("quote_currency".to_owned(), "invalid_commodity".to_owned()),
        ]
    );

    // amount <= 0, non-numeric text, huge exponent, and currency == quote_currency are all refused
    for bad_amount in ["0", "0.00", "-0.047525", "abc", "1e300000000"] {
        let refused = ok(&ledger, json!([price(json!({"amount": bad_amount}))]));
        assert_eq!(refused["ok"], false, "{bad_amount}");
        assert_eq!(refused["entries"][0]["field_errors"][0]["field"], "amount", "{bad_amount}");
        assert_eq!(refused["entries"][0]["field_errors"][0]["kind"], "invalid_amount", "{bad_amount}");
    }
    let same = ok(&ledger, json!([price(json!({"currency": "CNY", "quote_currency": "CNY"}))]));
    assert_eq!(same["ok"], false);
    assert_eq!(same["entries"][0]["field_errors"][0]["field"], "quote_currency");
    assert_eq!(same["entries"][0]["field_errors"][0]["kind"], "invalid_commodity");

    // undeclared currency or quote_currency is refused with CommodityDoesNotDefine and no token
    let undeclared_currency = ok(&ledger, json!([price(json!({"currency": "EUR"}))]));
    assert_eq!(undeclared_currency["ok"], false);
    assert_eq!(undeclared_currency["token"], Value::Null);
    assert_eq!(undeclared_currency["entries"][0]["errors"][0]["error_type"], "CommodityDoesNotDefine");
    assert_eq!(undeclared_currency["entries"][0]["errors"][0]["metas"]["commodity_name"], "EUR");

    let undeclared_quote = ok(&ledger, json!([price(json!({"quote_currency": "GBP"}))]));
    assert_eq!(undeclared_quote["ok"], false);
    assert_eq!(undeclared_quote["token"], Value::Null);
    assert_eq!(undeclared_quote["entries"][0]["errors"][0]["error_type"], "CommodityDoesNotDefine");
    assert_eq!(undeclared_quote["entries"][0]["errors"][0]["metas"]["commodity_name"], "GBP");

    // export guard on a raw Price directive with a huge exponent
    let huge = zhang_ast::Directive::Price(zhang_ast::Price {
        date: zhang_ast::Date::Date(chrono::NaiveDate::from_ymd_opt(2026, 10, 13).unwrap()),
        currency: "JPY".to_owned(),
        amount: zhang_ast::amount::Amount::new("1e300000000".parse().unwrap(), "CNY"),
        meta: zhang_ast::Meta::default(),
    });
    let refused = super::text_of(&ledger, huge, &mut 0).unwrap_err();
    assert!(refused.message.contains("number out of range"), "{}", refused.message);
}
