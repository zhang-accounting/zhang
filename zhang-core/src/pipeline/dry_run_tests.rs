use std::collections::HashMap;
use std::sync::Arc;

use indoc::indoc;
use tempfile::tempdir;
use zhang_ast::error::ErrorKind;
use zhang_ast::{Directive, Price};

use crate::data_source::LocalFileSystemDataSource;
use crate::data_type::text::ZhangDataType;
use crate::data_type::DataType;
use crate::ledger::Ledger;

const LEDGER: &str = indoc! {r#"
    option "operating_currency" "USD"
    1970-01-01 commodity USD
    1970-01-01 commodity CNY
      precision: 2
    1970-01-01 commodity AAPL
      precision: 0
    1970-01-01 open Assets:Broker
    1970-01-01 open Assets:Cash
    1970-01-01 open Expenses:Food
    2023-01-01 close Expenses:Food
"#};

fn load(content: &str) -> Ledger {
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("main.zhang"), content).unwrap();
    let source = Arc::new(LocalFileSystemDataSource::new(ZhangDataType {}));
    let ledger = Ledger::load_with_data_source(dir.path().to_path_buf(), "main.zhang".to_owned(), source).unwrap();
    drop(dir);
    ledger
}

fn price(text: &str) -> Price {
    let mut directives = ZhangDataType {}.transform(text.to_owned(), None).unwrap();
    match directives.remove(0).data {
        Directive::Price(price) => price,
        other => panic!("not a price: {other:?}"),
    }
}

#[test]
fn a_price_checks_that_both_commodities_are_defined_at_its_date() {
    let ledger = load(&format!("{LEDGER}2024-06-01 commodity JPY\n"));
    let missing = |name: &str| {
        (
            ErrorKind::CommodityDoesNotDefine,
            HashMap::from([("commodity_name".to_owned(), name.to_owned())]),
        )
    };

    // both defined on or before the date (including operating_currency and same-day commodity)
    assert_eq!(ledger.check_price(&price("2024-06-01 price JPY 0.0475 CNY"), &[]), vec![]);
    assert_eq!(ledger.check_price(&price("2024-06-02 price JPY 0.0065 USD"), &[]), vec![]);
    // before JPY's commodity directive: JPY is not defined yet
    assert_eq!(ledger.check_price(&price("2024-05-31 price JPY 0.0475 CNY"), &[]), vec![missing("JPY")]);
    // undeclared currency, undeclared quote currency, and both undeclared
    assert_eq!(ledger.check_price(&price("2024-06-02 price EUR 1.10 USD"), &[]), vec![missing("EUR")]);
    assert_eq!(ledger.check_price(&price("2024-06-02 price JPY 0.0060 EUR"), &[]), vec![missing("EUR")]);
    assert_eq!(
        ledger.check_price(&price("2024-06-02 price GBP 1.15 EUR"), &[]),
        vec![missing("GBP"), missing("EUR")]
    );
}
