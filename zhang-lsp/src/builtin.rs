//! What the language itself defines: the syntax and meaning of its directives, options and metadata keys.

use zhang_syntax::keywords::{DatedKeyword, UndatedKeyword};

/// The documentation of a keyword, an option or a metadata key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Builtin {
    pub name: &'static str,
    /// How it is written.
    pub syntax: &'static str,
    pub description: &'static str,
}

const fn builtin(name: &'static str, syntax: &'static str, description: &'static str) -> Builtin {
    Builtin { name, syntax, description }
}

pub(crate) const TRANSACTION: Builtin = builtin(
    "txn",
    "<date> txn \"<payee>\" \"<narration>\"",
    "A completed transaction, the same as the flag `*`.",
);

pub(crate) const WITH_PAD: Builtin = builtin(
    "with pad",
    "<date> balance <account> <number> <commodity> with pad <account>",
    "Pads the difference to the asserted balance from another account.",
);

pub(crate) const fn dated(keyword: DatedKeyword) -> Builtin {
    let (syntax, description) = match keyword {
        DatedKeyword::Open => (
            "<date> open <account> [<commodity>, ...]",
            "Opens an account, optionally limited to some commodities.",
        ),
        DatedKeyword::Close => ("<date> close <account>", "Closes an account at the end of the date."),
        DatedKeyword::Balance => (
            "<date> balance <account> <number> [~ <tolerance>] <commodity>",
            "Asserts the balance of an account and its sub-accounts.",
        ),
        DatedKeyword::Pad => (
            "<date> pad <account> <source account>",
            "Fills the difference to the next balance assertion from another account.",
        ),
        DatedKeyword::Note => ("<date> note <account> \"<text>\"", "Attaches a dated comment to an account."),
        DatedKeyword::Document => ("<date> document <account> \"<path>\"", "Links a file, such as a receipt, to an account."),
        DatedKeyword::Commodity => (
            "<date> commodity <name>",
            "Defines a commodity; its metadata sets the precision, rounding, prefix, suffix and group.",
        ),
        DatedKeyword::Price => ("<date> price <commodity> <number> <commodity>", "Records the price of one unit of a commodity."),
        DatedKeyword::Event => ("<date> event \"<name>\" \"<value>\"", "Records the value of a named event from the date on."),
        DatedKeyword::Query => ("<date> query \"<name>\" \"<query>\"", "Saves a named query in the ledger."),
        DatedKeyword::Custom => ("<date> custom \"<type>\" <value> ...", "Carries dated values for plugins and tools."),
        DatedKeyword::Budget => ("<date> budget <name> <commodity>", "Creates a budget counted in a commodity."),
        DatedKeyword::BudgetAdd => (
            "<date> budget-add <name> <number> <commodity>",
            "Assigns an amount to a budget in the month of the date.",
        ),
        DatedKeyword::BudgetTransfer => (
            "<date> budget-transfer <from> <to> <number> <commodity>",
            "Moves an assigned amount from one budget to another.",
        ),
        DatedKeyword::BudgetClose => ("<date> budget-close <name>", "Closes a budget at the end of the date."),
    };
    builtin(keyword.as_str(), syntax, description)
}

pub(crate) const fn undated(keyword: UndatedKeyword) -> Builtin {
    let (syntax, description) = match keyword {
        UndatedKeyword::Option => ("option \"<key>\" \"<value>\"", "Sets a ledger-wide setting."),
        UndatedKeyword::Include => ("include \"<path>\"", "Reads another file of the ledger; the path may hold wildcards."),
        UndatedKeyword::Plugin => ("plugin \"<module>\" [\"<config>\" ...]", "Declares a plugin that processes the ledger."),
        UndatedKeyword::PushTag => ("pushtag #<tag>", "Adds a tag to the transactions below, up to its `poptag`."),
        UndatedKeyword::PopTag => ("poptag #<tag>", "Ends a `pushtag`."),
        UndatedKeyword::PushMeta => ("pushmeta <key>: <value>", "Adds metadata to the directives below, up to its `popmeta`."),
        UndatedKeyword::PopMeta => ("popmeta <key>:", "Ends a `pushmeta`."),
    };
    builtin(keyword.as_str(), syntax, description)
}

/// The options zhang reads, in the order its reference lists them.
pub(crate) const OPTIONS: &[Builtin] = &[
    builtin("title", "option \"title\" \"<text>\"", "The name of the ledger."),
    builtin(
        "operating_currency",
        "option \"operating_currency\" \"<commodity>\"",
        "The commodity totals are shown in. Default: `CNY`.",
    ),
    builtin(
        "timezone",
        "option \"timezone\" \"<IANA name>\"",
        "The timezone of the dates and times of the ledger. Default: `TZ`, else the system's, else `UTC`.",
    ),
    builtin(
        "default_booking_method",
        "option \"default_booking_method\" \"STRICT|FIFO|LIFO\"",
        "How reductions pick lots in accounts without a `booking_method`. Default: `FIFO`.",
    ),
    builtin(
        "default_commodity_precision",
        "option \"default_commodity_precision\" \"<number>\"",
        "The decimals of commodities without a `precision`. Default: `2`.",
    ),
    builtin(
        "default_rounding",
        "option \"default_rounding\" \"RoundDown|RoundUp\"",
        "The rounding of commodities without a `rounding`. Default: `RoundDown`.",
    ),
    builtin(
        "default_balance_tolerance_precision",
        "option \"default_balance_tolerance_precision\" \"<number>\"",
        "Deprecated: use `default_commodity_precision`.",
    ),
    builtin(
        "directive_output_path",
        "option \"directive_output_path\" \"<path template>\"",
        "The file new entries are written to. Default: `data/{{year}}/{{month_str}}.{{ext}}`.",
    ),
    builtin(
        "features.plugin",
        "option \"features.plugin\" \"true|false\"",
        "Runs the plugins of the ledger. Default: `false`.",
    ),
    builtin(
        "account_previous_balances",
        "option \"account_previous_balances\" \"<account>\"",
        "The `Equity` account for the opening balances of queries. Default: `Opening-Balances`.",
    ),
    builtin(
        "account_previous_earnings",
        "option \"account_previous_earnings\" \"<account>\"",
        "The `Equity` account for the earlier earnings of queries. Default: `Earnings:Previous`.",
    ),
    builtin(
        "account_previous_conversions",
        "option \"account_previous_conversions\" \"<account>\"",
        "The `Equity` account for the earlier conversions of queries. Default: `Conversions:Previous`.",
    ),
    builtin(
        "account_current_earnings",
        "option \"account_current_earnings\" \"<account>\"",
        "The `Equity` account for the current earnings of queries. Default: `Earnings:Current`.",
    ),
    builtin(
        "account_current_conversions",
        "option \"account_current_conversions\" \"<account>\"",
        "The `Equity` account for the current conversions of queries. Default: `Conversions:Current`.",
    ),
    builtin(
        "conversion_currency",
        "option \"conversion_currency\" \"<commodity>\"",
        "The commodity of the zero price of conversion postings in queries. Default: `NOTHING`.",
    ),
];

/// The metadata keys zhang reads, in the order they are offered.
pub(crate) const META_KEYS: &[Builtin] = &[
    builtin("alias", "alias: \"<name>\"", "The display name of an account or a budget."),
    builtin("budget", "budget: <name>", "Links an account to a budget."),
    builtin(
        "booking_method",
        "booking_method: STRICT|FIFO|LIFO",
        "How reductions pick the lots of an account.",
    ),
    builtin("document", "document: \"<path>\"", "A file of a transaction or a posting, such as a receipt."),
    builtin("precision", "precision: <number>", "The decimals of a commodity."),
    builtin("rounding", "rounding: RoundDown|RoundUp", "The rounding of a commodity."),
    builtin("prefix", "prefix: \"<text>\"", "The text shown before an amount of a commodity."),
    builtin("suffix", "suffix: \"<text>\"", "The text shown after an amount of a commodity."),
    builtin("group", "group: \"<name>\"", "The heading a commodity is listed under."),
    builtin("category", "category: \"<name>\"", "The group a budget is listed under."),
];

/// The documentation of the keyword `word` of a directive.
pub(crate) fn keyword(word: &str) -> Option<Builtin> {
    if word == TRANSACTION.name {
        return Some(TRANSACTION);
    }
    DatedKeyword::parse(word).map(dated).or_else(|| UndatedKeyword::parse(word).map(undated))
}

/// The documentation of the option `name`.
pub(crate) fn option(name: &str) -> Option<Builtin> {
    OPTIONS.iter().copied().find(|it| it.name == name)
}
