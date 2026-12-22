//! Directive keywords of both dialects: the one list the analyzer, the block
//! slicer, and editor features built on this crate read.

use crate::lex::Dialect;

/// Keyword of a directive that follows a date (`2026-01-01 open ...`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DatedKeyword {
    Open,
    Close,
    Balance,
    Pad,
    Note,
    Document,
    Commodity,
    Price,
    Event,
    Query,
    Custom,
    Budget,
    BudgetAdd,
    BudgetTransfer,
    BudgetClose,
}

impl DatedKeyword {
    /// Every dated keyword, in the order editors list them.
    pub const ALL: &'static [Self] = &[
        Self::Open,
        Self::Close,
        Self::Balance,
        Self::Pad,
        Self::Note,
        Self::Document,
        Self::Commodity,
        Self::Price,
        Self::Event,
        Self::Query,
        Self::Custom,
        Self::Budget,
        Self::BudgetAdd,
        Self::BudgetTransfer,
        Self::BudgetClose,
    ];

    /// The keyword spelled exactly `word`, whether or not a dialect accepts it.
    pub fn parse(word: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|keyword| keyword.as_str() == word)
    }

    /// The keyword as it is written in a ledger.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Close => "close",
            Self::Balance => "balance",
            Self::Pad => "pad",
            Self::Note => "note",
            Self::Document => "document",
            Self::Commodity => "commodity",
            Self::Price => "price",
            Self::Event => "event",
            Self::Query => "query",
            Self::Custom => "custom",
            Self::Budget => "budget",
            Self::BudgetAdd => "budget-add",
            Self::BudgetTransfer => "budget-transfer",
            Self::BudgetClose => "budget-close",
        }
    }

    /// Whether this is one of the `budget` directives, which beancount writes as `custom "budget" ...`.
    pub const fn is_budget(self) -> bool {
        matches!(self, Self::Budget | Self::BudgetAdd | Self::BudgetTransfer | Self::BudgetClose)
    }

    /// Whether `dialect` accepts this keyword.
    pub fn is_supported_in(self, dialect: Dialect) -> bool {
        dialect == Dialect::Zhang || !self.is_budget()
    }
}

/// Keyword of a directive that starts its line without a date (`option ...`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UndatedKeyword {
    Option,
    Include,
    Plugin,
    PushTag,
    PopTag,
    PushMeta,
    PopMeta,
}

impl UndatedKeyword {
    /// Every undated keyword, in the order editors list them.
    pub const ALL: &'static [Self] = &[
        Self::Option,
        Self::Include,
        Self::Plugin,
        Self::PushTag,
        Self::PopTag,
        Self::PushMeta,
        Self::PopMeta,
    ];

    /// The keyword spelled exactly `word`, whether or not a dialect accepts it.
    pub fn parse(word: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|keyword| keyword.as_str() == word)
    }

    /// The keyword as it is written in a ledger.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Option => "option",
            Self::Include => "include",
            Self::Plugin => "plugin",
            Self::PushTag => "pushtag",
            Self::PopTag => "poptag",
            Self::PushMeta => "pushmeta",
            Self::PopMeta => "popmeta",
        }
    }

    /// Whether `dialect` accepts this keyword: the tag and metadata stacks only exist in beancount.
    pub fn is_supported_in(self, dialect: Dialect) -> bool {
        dialect == Dialect::Beancount || matches!(self, Self::Option | Self::Include | Self::Plugin)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostics;

    /// `is_supported_in` agrees with the analyzer: a keyword it rejects is reported with "only supported in".
    #[test]
    fn supported_keywords_agree_with_the_analyzer() {
        for dialect in [Dialect::Zhang, Dialect::Beancount] {
            let dated = DatedKeyword::ALL
                .iter()
                .map(|it| (format!("2026-01-01 {}", it.as_str()), it.is_supported_in(dialect)));
            let undated = UndatedKeyword::ALL.iter().map(|it| (it.as_str().to_owned(), it.is_supported_in(dialect)));
            for (head, supported) in dated.chain(undated) {
                let rejected = diagnostics(&format!("{head} x\n"), dialect)
                    .iter()
                    .any(|it| it.message.contains("only supported in"));
                assert_eq!(rejected, !supported, "{head} in {dialect:?}");
            }
        }
    }

    #[test]
    fn keywords_read_back_from_their_spelling() {
        assert!(DatedKeyword::ALL.iter().all(|it| DatedKeyword::parse(it.as_str()) == Some(*it)));
        assert!(UndatedKeyword::ALL.iter().all(|it| UndatedKeyword::parse(it.as_str()) == Some(*it)));
        assert_eq!(DatedKeyword::parse("Open"), None);
        assert_eq!(UndatedKeyword::parse("open"), None);
    }
}
