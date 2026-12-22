//! The symbols of a ledger, as its host collected them when it loaded the ledger.

use crate::json::{json_object, JsonReader, MalformedContext, ToJson};

/// Snapshot of the symbols of a whole ledger, across all its files.
///
/// The lists keep the host's order, which completion falls back to: zhang-server
/// lists payees, tags and links by their last use.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LedgerContext {
    /// The operating currency, offered first where a commodity is expected.
    pub operating_currency: String,
    pub accounts: Vec<AccountSymbol>,
    pub commodities: Vec<CommoditySymbol>,
    pub payees: Vec<String>,
    /// Tags without their `#`.
    pub tags: Vec<String>,
    /// Links without their `^`.
    pub links: Vec<String>,
    pub meta_keys: Vec<String>,
    pub budgets: Vec<String>,
}

impl LedgerContext {
    /// Read the `data` of zhang-server's `GET /api/editor/context`. Fields it does not know are ignored and missing
    /// ones are empty, so `{}` is a snapshot without symbols.
    pub fn from_json(json: &str) -> Result<Self, MalformedContext> {
        let mut reader = JsonReader::new(json);
        let mut context = Self::default();
        reader.object(&mut |reader, key| {
            match key {
                "operating_currency" => context.operating_currency = reader.string()?,
                "accounts" => context.accounts = reader.array(AccountSymbol::read)?,
                "commodities" => context.commodities = reader.array(CommoditySymbol::read)?,
                "payees" => context.payees = reader.array(JsonReader::string)?,
                "tags" => context.tags = reader.array(JsonReader::string)?,
                "links" => context.links = reader.array(JsonReader::string)?,
                "meta_keys" => context.meta_keys = reader.array(JsonReader::string)?,
                "budgets" => context.budgets = reader.array(JsonReader::string)?,
                _ => reader.skip()?,
            }
            Ok(())
        })?;
        reader.end()?;
        Ok(context)
    }

    pub(crate) fn account(&self, name: &str) -> Option<&AccountSymbol> {
        self.accounts.iter().find(|it| it.name == name)
    }

    pub(crate) fn commodity(&self, name: &str) -> Option<&CommoditySymbol> {
        self.commodities.iter().find(|it| it.name == name)
    }
}

/// An account of the ledger.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AccountSymbol {
    pub name: String,
    /// Its status at the time of the snapshot.
    pub status: AccountStatus,
    /// `YYYY-MM-DD` of its latest `open`; `None` for an account that is only posted to.
    pub open_date: Option<String>,
    /// `YYYY-MM-DD` of the `close` after that `open`, the last day the account can be posted to.
    pub close_date: Option<String>,
    pub alias: Option<String>,
    /// The only commodities the account may hold; empty for any.
    pub currencies: Vec<String>,
    /// The account's own balance, without its sub-accounts, per commodity.
    pub balances: Vec<AmountSymbol>,
    /// Where its latest `open` is written.
    pub definition: Option<Location>,
}

impl AccountSymbol {
    fn read(reader: &mut JsonReader<'_>) -> Result<Self, MalformedContext> {
        let mut account = Self::default();
        reader.object(&mut |reader, key| {
            match key {
                "name" => account.name = reader.string()?,
                "status" => account.status = AccountStatus::parse(&reader.string()?),
                "open_date" => account.open_date = reader.optional(JsonReader::string)?,
                "close_date" => account.close_date = reader.optional(JsonReader::string)?,
                "alias" => account.alias = reader.optional(JsonReader::string)?,
                "currencies" => account.currencies = reader.array(JsonReader::string)?,
                "balances" => account.balances = reader.array(AmountSymbol::read)?,
                "definition" => account.definition = reader.optional(Location::read)?,
                _ => reader.skip()?,
            }
            Ok(())
        })?;
        Ok(account)
    }

    /// Whether the account can be posted to on `day`, or without one at the time of the snapshot.
    ///
    /// The snapshot holds the latest `open` only: a day in an earlier period of a reopened account counts as not open.
    pub(crate) fn is_open_on(&self, day: Option<CalendarDay>) -> bool {
        let day_of = |date: &Option<String>| date.as_deref().and_then(CalendarDay::parse);
        match (day, day_of(&self.open_date)) {
            (_, None) => false,
            (None, Some(_)) => self.status == AccountStatus::Open,
            (Some(day), Some(open)) => open <= day && day_of(&self.close_date).is_none_or(|close| day <= close),
        }
    }
}

/// Whether an account is open or closed, spelled as zhang-server's API does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AccountStatus {
    #[default]
    Open,
    Close,
}

impl AccountStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::Close => "Close",
        }
    }

    /// Any other text is an account that is not closed.
    fn parse(text: &str) -> Self {
        if text == Self::Close.as_str() {
            Self::Close
        } else {
            Self::Open
        }
    }
}

impl ToJson for AccountStatus {
    fn write_json(&self, out: &mut String) {
        self.as_str().write_json(out);
    }
}

/// A commodity of the ledger.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CommoditySymbol {
    pub name: String,
    /// Its number of decimals; `None` for a commodity that is used but not defined.
    pub precision: Option<i32>,
    /// Its latest price in the operating currency.
    pub latest_price: Option<PriceSymbol>,
    /// Where its latest `commodity` directive is written.
    pub definition: Option<Location>,
}

impl CommoditySymbol {
    fn read(reader: &mut JsonReader<'_>) -> Result<Self, MalformedContext> {
        let mut commodity = Self::default();
        reader.object(&mut |reader, key| {
            match key {
                "name" => commodity.name = reader.string()?,
                "precision" => commodity.precision = reader.optional(JsonReader::integer)?,
                "latest_price" => commodity.latest_price = reader.optional(PriceSymbol::read)?,
                "definition" => commodity.definition = reader.optional(Location::read)?,
                _ => reader.skip()?,
            }
            Ok(())
        })?;
        Ok(commodity)
    }
}

/// An exact decimal, kept as the text the host wrote it as, and its commodity.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AmountSymbol {
    pub number: String,
    pub commodity: String,
}

impl AmountSymbol {
    fn read(reader: &mut JsonReader<'_>) -> Result<Self, MalformedContext> {
        let mut amount = Self::default();
        reader.object(&mut |reader, key| {
            match key {
                "number" => amount.number = reader.string()?,
                "commodity" => amount.commodity = reader.string()?,
                _ => reader.skip()?,
            }
            Ok(())
        })?;
        Ok(amount)
    }
}

json_object!(AmountSymbol { number, commodity });

/// The price of one unit of a commodity on a day.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PriceSymbol {
    /// `YYYY-MM-DD` of the quote.
    pub date: String,
    pub number: String,
    pub commodity: String,
}

impl PriceSymbol {
    fn read(reader: &mut JsonReader<'_>) -> Result<Self, MalformedContext> {
        let mut price = Self::default();
        reader.object(&mut |reader, key| {
            match key {
                "date" => price.date = reader.string()?,
                "number" => price.number = reader.string()?,
                "commodity" => price.commodity = reader.string()?,
                _ => reader.skip()?,
            }
            Ok(())
        })?;
        Ok(price)
    }
}

json_object!(PriceSymbol { date, number, commodity });

/// Where a symbol is defined.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Location {
    /// The file by its path within the ledger, with `/` between its parts.
    pub file: String,
    /// 1-based line of the directive.
    pub line: u32,
}

impl Location {
    fn read(reader: &mut JsonReader<'_>) -> Result<Self, MalformedContext> {
        let mut location = Self::default();
        reader.object(&mut |reader, key| {
            match key {
                "file" => location.file = reader.string()?,
                "line" => location.line = reader.integer()?,
                _ => reader.skip()?,
            }
            Ok(())
        })?;
        Ok(location)
    }
}

/// A calendar day to compare dates by; a ledger may write the same day as `2026-4-1` or `2026-04-01`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct CalendarDay {
    year: u16,
    month: u8,
    day: u8,
}

impl CalendarDay {
    /// The day of a date or of a timestamp (`2026-04-01 09:30`).
    pub(crate) fn parse(date: &str) -> Option<Self> {
        let mut parts = date.split(' ').next()?.split('-');
        let (year, month, day) = (parts.next()?, parts.next()?, parts.next()?);
        Some(Self {
            year: year.parse().ok()?,
            month: month.parse().ok()?,
            day: day.parse().ok()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(open: Option<&str>, close: Option<&str>) -> AccountSymbol {
        AccountSymbol {
            open_date: open.map(str::to_owned),
            close_date: close.map(str::to_owned),
            ..AccountSymbol::default()
        }
    }

    #[test]
    fn an_account_is_open_from_its_open_through_its_close() {
        let closed = account(Some("2024-01-02"), Some("2024-12-31"));
        for (day, open) in [
            ("2024-1-1", false),
            ("2024-1-2", true),
            ("2024-12-31 23:59", true),
            ("2025-01-01", false),
            ("not a date", true),
        ] {
            assert_eq!(closed.is_open_on(CalendarDay::parse(day)), open, "{day}");
        }
        assert!(!account(None, None).is_open_on(CalendarDay::parse("2024-01-02")));
    }

    #[test]
    fn a_snapshot_may_leave_out_or_add_fields() {
        assert_eq!(LedgerContext::from_json("{}"), Ok(LedgerContext::default()));
        let json = r#"{"format":"zhang","accounts":[{"name":"Assets:A","status":"Close","alias":null,"new":[1.5]}],"tags":["a"]}"#;
        let context = LedgerContext::from_json(json).unwrap();
        assert_eq!(context.account("Assets:A").unwrap().status, AccountStatus::Close);
        assert_eq!(context.tags, ["a"]);
    }

    #[test]
    fn a_text_that_is_no_snapshot_is_refused_where_it_goes_wrong() {
        for (json, offset) in [
            ("", 0),
            ("[]", 0),
            ("{\"tags\": 1}", 9),
            ("{\"tags\": [1]}", 10),
            ("{\"accounts\": [{\"definition\": {\"line\": -1}}]}", 38),
            ("{} {}", 3),
            ("{\"tags\": [\"\\ud83d\"]}", 10),
        ] {
            assert_eq!(LedgerContext::from_json(json), Err(MalformedContext { offset }), "{json}");
        }
    }
}
