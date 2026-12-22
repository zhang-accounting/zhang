//! The snapshot of a ledger's symbols the source editor works with (`GET /api/editor/context`), which `zhang-lsp`
//! reads as its `LedgerContext`.
//!
//! The names and where they are defined are read from the directives; the balances and the prices come from the
//! [built-in queries](crate::builtin) of the account and commodity pages, so the editor shows the same figures. Files
//! are named by their path within the ledger, never by a path of the server's file system.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use bigdecimal::BigDecimal;
use chrono::NaiveDate;
use gotcha::Schematic;
use indexmap::{IndexMap, IndexSet};
use itertools::Itertools;
use serde::Serialize;
use zhang_ast::amount::Amount;
use zhang_ast::{Directive, Document, Note, Open, SpanInfo};
use zhang_core::data_source::loaded_file;
use zhang_core::domains::schemas::AccountStatus;
use zhang_core::ledger::Ledger;
use zhang_query::Params;

use crate::builtin::{execute, ledger_now};
use crate::cells::rows;
use crate::names::{meta_keys, Names};
use crate::ServerResult;

const BALANCES: &str = "accounts.balances";
const LATEST_PRICES: &str = "commodities.latest_prices";

/// the symbols of a ledger, across all its files
#[derive(Serialize, Schematic)]
pub struct EditorContextEntity {
    /// the ledger's file format, from its main file's extension: `beancount` or `zhang`
    pub format: String,
    pub operating_currency: String,
    /// every account with an `open` or `close` directive or with postings, by name
    pub accounts: Vec<EditorAccountEntity>,
    /// the defined commodities in the order they were first defined, then those that are only used
    pub commodities: Vec<EditorCommodityEntity>,
    /// the payees, the last used first
    pub payees: Vec<String>,
    /// the tags without their `#`, the last used first
    pub tags: Vec<String>,
    /// the links without their `^`, the last used first
    pub links: Vec<String>,
    pub meta_keys: Vec<String>,
    /// the names of the budgets, in the order they were created
    pub budgets: Vec<String>,
}

/// an account the source editor knows
#[derive(Serialize, Schematic)]
pub struct EditorAccountEntity {
    pub name: String,
    /// `Close` once a close of the account took effect, `Open` otherwise, as in the account list
    pub status: AccountStatus,
    /// the date of the latest `open`; absent for an account that is only posted to
    pub open_date: Option<NaiveDate>,
    /// the date of the `close` after that `open`
    pub close_date: Option<NaiveDate>,
    pub alias: Option<String>,
    /// the only commodities the account may hold; empty for any
    pub currencies: Vec<String>,
    /// the balance of the account's own postings, per commodity
    pub balances: Vec<Amount>,
    /// where the latest `open` is written
    pub definition: Option<EditorDefinitionEntity>,
}

/// a commodity the source editor knows
#[derive(Serialize, Schematic)]
pub struct EditorCommodityEntity {
    pub name: String,
    /// its number of decimals; absent for a commodity that is used but not defined
    pub precision: Option<i32>,
    /// its latest price in the operating currency as of today
    pub latest_price: Option<EditorPriceEntity>,
    /// where the latest `commodity` directive of it is written; absent for one only the options define
    pub definition: Option<EditorDefinitionEntity>,
}

/// the price of one unit of a commodity
#[derive(Serialize, Schematic)]
pub struct EditorPriceEntity {
    /// the date of the quote
    pub date: NaiveDate,
    #[serde(serialize_with = "zhang_shared::decimal::plain::serialize")]
    pub number: BigDecimal,
    pub commodity: String,
}

/// where a symbol is defined
#[derive(Serialize, Schematic, Clone)]
pub struct EditorDefinitionEntity {
    /// the file by its path within the ledger, as `/api/files` lists it
    pub file: String,
    /// the 1-based line of the directive
    pub line: usize,
}

impl EditorContextEntity {
    /// The symbols of `ledger`. This blocks: call it inside [`crate::routes::query::with_ledger`].
    pub fn of(ledger: &Ledger) -> ServerResult<Self> {
        let mut names = Names::of(ledger);
        let mut accounts = BTreeMap::new();
        let mut commodities = HashMap::new();
        let mut budgets = IndexSet::new();
        let mut definitions = Definitions::new(ledger);
        for directive in &ledger.directives {
            names.meta_keys.extend(directive.data.meta().into_iter().flat_map(meta_keys));
            match &directive.data {
                Directive::Open(open) => {
                    let opened = EditorAccountEntity::opened(open, definitions.of(&directive.span));
                    accounts.insert(opened.name.clone(), opened);
                }
                Directive::Close(close) => account_named(&mut accounts, close.account.name()).close_date = Some(close.date.naive_date()),
                Directive::Commodity(commodity) => {
                    commodities.insert(commodity.currency.as_str(), definitions.of(&directive.span));
                }
                Directive::Budget(budget) => {
                    budgets.insert(budget.name.clone());
                }
                // their tags and links are sets, sorted here so that a ledger always gives the same snapshot
                Directive::Note(Note { tags, links, .. }) | Directive::Document(Document { tags, links, .. }) => {
                    names.tags.extend(tags.iter().flatten().sorted().cloned());
                    names.links.extend(links.iter().flatten().sorted().cloned());
                }
                _ => {}
            }
        }
        Ok(EditorContextEntity {
            format: ledger.dialect.name().to_owned(),
            operating_currency: ledger.options.operating_currency.clone(),
            accounts: with_figures(ledger, accounts)?,
            commodities: editor_commodities(ledger, names.commodities, commodities)?,
            payees: names.payees.into_iter().filter(|payee| !payee.is_empty()).collect(),
            tags: names.tags.into_iter().collect(),
            links: names.links.into_iter().collect(),
            meta_keys: names.meta_keys.into_iter().collect(),
            budgets: budgets.into_iter().collect(),
        })
    }
}

impl EditorAccountEntity {
    fn named(name: &str) -> Self {
        EditorAccountEntity {
            name: name.to_owned(),
            status: AccountStatus::Open,
            open_date: None,
            close_date: None,
            alias: None,
            currencies: vec![],
            balances: vec![],
            definition: None,
        }
    }

    /// The account as `open` opens it, whatever opened or closed it before.
    fn opened(open: &Open, definition: Option<EditorDefinitionEntity>) -> Self {
        EditorAccountEntity {
            open_date: Some(open.date.naive_date()),
            alias: open.meta.get_one("alias").map(|alias| alias.as_str().to_owned()),
            currencies: open.commodities.clone(),
            definition,
            ..Self::named(open.account.name())
        }
    }
}

fn account_named<'a>(accounts: &'a mut BTreeMap<String, EditorAccountEntity>, name: &str) -> &'a mut EditorAccountEntity {
    accounts.entry(name.to_owned()).or_insert_with(|| EditorAccountEntity::named(name))
}

/// `accounts` and those only posted to, each with its status now and its balance.
fn with_figures(ledger: &Ledger, mut accounts: BTreeMap<String, EditorAccountEntity>) -> ServerResult<Vec<EditorAccountEntity>> {
    let params = Params::new().bind("operating_currency", ledger.options.operating_currency.as_str());
    for row in rows(BALANCES, &execute(ledger, BALANCES, &params, false)?) {
        let Some(name) = row.str("account")? else { continue };
        let balance = Amount::new(row.decimal("units")?.unwrap_or_default(), row.str("currency")?.unwrap_or_default());
        account_named(&mut accounts, &name).balances.push(balance);
    }
    let now = ledger_now(ledger);
    for account in accounts.values_mut() {
        account.status = ledger.account_status(&account.name, now).unwrap_or(AccountStatus::Open);
    }
    Ok(accounts.into_values().collect())
}

/// The commodities `ledger` defines, then the others of `used`, with their latest prices and where they are defined.
fn editor_commodities(
    ledger: &Ledger, used: IndexSet<String>, mut definitions: HashMap<&str, Option<EditorDefinitionEntity>>,
) -> ServerResult<Vec<EditorCommodityEntity>> {
    let currency = ledger.options.operating_currency.as_str();
    let mut prices = HashMap::new();
    for row in rows(
        LATEST_PRICES,
        &execute(ledger, LATEST_PRICES, &Params::new().bind("currency", currency), false)?,
    ) {
        if let (Some(name), Some(date), Some(number)) = (row.str("currency")?, row.date("date")?, row.decimal("rate")?) {
            let commodity = currency.to_owned();
            prices.insert(name, EditorPriceEntity { date, number, commodity });
        }
    }
    let mut precisions = ledger
        .commodities()
        .into_iter()
        .map(|(commodity, _)| (commodity.name, Some(commodity.precision)))
        .collect::<IndexMap<_, _>>();
    for name in used {
        precisions.entry(name).or_insert(None);
    }
    let commodities = precisions.into_iter().map(|(name, precision)| EditorCommodityEntity {
        precision,
        latest_price: prices.remove(&name),
        definition: definitions.remove(name.as_str()).flatten(),
        name,
    });
    Ok(commodities.collect())
}

/// Where the directives of a ledger are written, naming each of its files once.
struct Definitions<'a> {
    ledger: &'a Ledger,
    files: HashMap<&'a Path, Option<String>>,
}

impl<'a> Definitions<'a> {
    fn new(ledger: &'a Ledger) -> Self {
        Definitions { ledger, files: HashMap::new() }
    }

    /// The place of the directive at `span`; `None` for one that is in no file of the ledger, such as one a plugin made
    /// ([`loaded_file`]), so a path outside the ledger's directory is never told.
    fn of(&mut self, span: &'a SpanInfo) -> Option<EditorDefinitionEntity> {
        // it is the span that holds no text, not its file: what is kept for the file must not depend on it
        if span.start >= span.end || span.content.is_empty() {
            return None;
        }
        let file = self.files.entry(span.filename.as_deref()?).or_insert_with(|| loaded_file(self.ledger, span));
        Some(EditorDefinitionEntity {
            file: file.clone()?,
            line: span.line?,
        })
    }
}

impl From<EditorDefinitionEntity> for zhang_lsp::Location {
    fn from(definition: EditorDefinitionEntity) -> Self {
        Self {
            file: definition.file,
            line: u32::try_from(definition.line).unwrap_or(u32::MAX),
        }
    }
}

impl From<EditorPriceEntity> for zhang_lsp::PriceSymbol {
    fn from(price: EditorPriceEntity) -> Self {
        Self {
            date: price.date.to_string(),
            number: zhang_shared::decimal::plain_decimal(&price.number),
            commodity: price.commodity,
        }
    }
}

impl From<EditorAccountEntity> for zhang_lsp::AccountSymbol {
    fn from(account: EditorAccountEntity) -> Self {
        let status = match account.status {
            AccountStatus::Open => zhang_lsp::AccountStatus::Open,
            AccountStatus::Close => zhang_lsp::AccountStatus::Close,
        };
        let balances = account
            .balances
            .into_iter()
            .map(|amount| zhang_lsp::AmountSymbol {
                number: zhang_shared::decimal::plain_decimal(&amount.number),
                commodity: amount.commodity,
            })
            .collect();
        Self {
            name: account.name,
            status,
            open_date: account.open_date.map(|date| date.to_string()),
            close_date: account.close_date.map(|date| date.to_string()),
            alias: account.alias,
            currencies: account.currencies,
            balances,
            definition: account.definition.map(Into::into),
        }
    }
}

impl From<EditorCommodityEntity> for zhang_lsp::CommoditySymbol {
    fn from(commodity: EditorCommodityEntity) -> Self {
        Self {
            name: commodity.name,
            precision: commodity.precision,
            latest_price: commodity.latest_price.map(Into::into),
            definition: commodity.definition.map(Into::into),
        }
    }
}

impl From<EditorContextEntity> for zhang_lsp::LedgerContext {
    fn from(entity: EditorContextEntity) -> Self {
        Self {
            operating_currency: entity.operating_currency,
            accounts: entity.accounts.into_iter().map(Into::into).collect(),
            commodities: entity.commodities.into_iter().map(Into::into).collect(),
            payees: entity.payees,
            tags: entity.tags,
            links: entity.links,
            meta_keys: entity.meta_keys,
            budgets: entity.budgets,
        }
    }
}
