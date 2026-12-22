//! The symbols that match a slot, ranked.

use zhang_syntax::keywords::{DatedKeyword, UndatedKeyword};
use zhang_syntax::lex::{meta_key, Dialect};

use super::slot::{Expected, Slot};
use super::{CompletionItem, CompletionKind};
use crate::builtin::{self, Builtin};
use crate::context::{AccountSymbol, CalendarDay, CommoditySymbol, LedgerContext};

/// The most items of one list. A list that leaves some out says so, and typing on narrows it.
const MAX_ITEMS: usize = 200;

/// A symbol that may complete the slot.
#[derive(Debug, Clone, Copy)]
enum Candidate<'c> {
    Keyword(Builtin),
    Option(Builtin),
    Account(&'c AccountSymbol, Option<CalendarDay>),
    Commodity { symbol: &'c CommoditySymbol, is_operating: bool },
    MetaKey { name: &'c str, description: Option<&'static str> },
    Payee(&'c str),
    Tag(&'c str),
    Link(&'c str),
    Budget(&'c str),
}

impl Candidate<'_> {
    /// How well the typed text matches, lower being better; `None` when it does not.
    fn tier(&self, matcher: &Matcher) -> Option<u8> {
        match self {
            Self::Account(account, _) => {
                let alias = account.alias.as_deref().and_then(|it| matcher.tier(it));
                let best = matcher.tier(&account.name).into_iter().chain(alias).min();
                // an account is long to type: `as:ca` finds `Assets:Bank:Cash`
                best.or_else(|| matcher.is_subsequence(&account.name).then_some(3))
            }
            _ => matcher.tier(self.name()),
        }
    }

    fn name(&self) -> &str {
        match self {
            Self::Keyword(it) | Self::Option(it) => it.name,
            Self::Account(it, _) => &it.name,
            Self::Commodity { symbol, .. } => &symbol.name,
            Self::MetaKey { name, .. } | Self::Payee(name) | Self::Tag(name) | Self::Link(name) | Self::Budget(name) => name,
        }
    }

    fn kind(&self) -> CompletionKind {
        match self {
            Self::Keyword(_) => CompletionKind::Keyword,
            Self::Option(_) => CompletionKind::Option,
            Self::Account(..) => CompletionKind::Account,
            Self::Commodity { .. } => CompletionKind::Commodity,
            Self::MetaKey { .. } => CompletionKind::MetaKey,
            Self::Payee(_) => CompletionKind::Payee,
            Self::Tag(_) => CompletionKind::Tag,
            Self::Link(_) => CompletionKind::Link,
            Self::Budget(_) => CompletionKind::Budget,
        }
    }

    fn detail(&self) -> Option<String> {
        match self {
            Self::Keyword(it) | Self::Option(it) => Some(it.description.to_owned()),
            Self::MetaKey { description, .. } => description.map(str::to_owned),
            Self::Account(account, day) => account_detail(account, *day),
            Self::Commodity { is_operating: true, .. } => Some("operating currency".to_owned()),
            Self::Commodity { symbol, .. } => symbol.latest_price.as_ref().map(|it| format!("{} {}", it.number, it.commodity)),
            Self::Payee(_) | Self::Tag(_) | Self::Link(_) | Self::Budget(_) => None,
        }
    }

    fn into_item(self, slot: &Slot<'_>) -> CompletionItem {
        let name = self.name();
        let (label, insert_text) = match self {
            Self::Tag(_) => (format!("#{name}"), format!("#{name}")),
            Self::Link(_) => (format!("^{name}"), format!("^{name}")),
            Self::MetaKey { .. } => {
                let key = match meta_key(name) {
                    Ok(("", _)) => name.to_owned(),
                    _ => slot.quote(name),
                };
                (name.to_owned(), if slot.colon_follows { key } else { key + ": " })
            }
            _ => (name.to_owned(), slot.write(name)),
        };
        CompletionItem {
            label,
            kind: self.kind(),
            detail: self.detail(),
            insert_text,
        }
    }
}

/// The alias and the commodities of `account`, and why it cannot be posted to on `day`.
fn account_detail(account: &AccountSymbol, day: Option<CalendarDay>) -> Option<String> {
    let currencies = (!account.currencies.is_empty()).then(|| account.currencies.join(", "));
    let is_before_open = day
        .zip(account.open_date.as_deref().and_then(CalendarDay::parse))
        .is_some_and(|(day, open)| day < open);
    let state = match (&account.open_date, &account.close_date) {
        _ if account.is_open_on(day) => None,
        (None, _) => Some("not opened".to_owned()),
        (Some(_), Some(close)) if !is_before_open => Some(format!("closed {close}")),
        (Some(open), _) => Some(format!("opens {open}")),
    };
    let parts = [account.alias.clone(), currencies, state].into_iter().flatten().collect::<Vec<_>>();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// The candidates that match the text typed at a slot.
pub(super) struct Candidates<'c> {
    matcher: Matcher,
    /// Each with its sort key: exact name match first (`0` vs `1`), then its group, how well it matches, and its place
    /// in the group.
    found: Vec<((u8, u8, u8, usize), Candidate<'c>)>,
}

impl<'c> Candidates<'c> {
    pub(super) fn of(slot: &Slot<'_>, dialect: Dialect, context: &'c LedgerContext) -> Self {
        let mut candidates = Self {
            matcher: Matcher::new(&slot.typed),
            found: Vec::new(),
        };
        match slot.expected {
            Expected::DatedKeyword => {
                let supported = DatedKeyword::ALL.iter().filter(|it| it.is_supported_in(dialect));
                let keywords = supported.map(|it| builtin::dated(*it)).chain([builtin::TRANSACTION]);
                candidates.add(0, keywords.map(Candidate::Keyword));
            }
            Expected::UndatedKeyword => {
                let supported = UndatedKeyword::ALL.iter().filter(|it| it.is_supported_in(dialect));
                candidates.add(0, supported.map(|it| Candidate::Keyword(builtin::undated(*it))));
            }
            Expected::Account(day) => candidates.add_accounts(0, context, day),
            Expected::PostingOrMeta { day, meta_first } => {
                let (accounts, metas) = if meta_first { (1, 0) } else { (0, 2) };
                candidates.add_accounts(accounts, context, day);
                candidates.add_meta_keys(metas, context);
            }
            Expected::MetaKey => candidates.add_meta_keys(0, context),
            Expected::Commodity => {
                let is_operating = |it: &&CommoditySymbol| it.name == context.operating_currency;
                let commodities = |operating: bool| {
                    let symbols = context.commodities.iter().filter(move |it| is_operating(it) == operating);
                    symbols.map(move |symbol| Candidate::Commodity {
                        symbol,
                        is_operating: operating,
                    })
                };
                candidates.add(0, commodities(true));
                candidates.add(1, commodities(false));
            }
            Expected::Payee => candidates.add(0, context.payees.iter().map(|it| Candidate::Payee(it))),
            Expected::Tag => candidates.add(0, context.tags.iter().map(|it| Candidate::Tag(it))),
            Expected::Link => candidates.add(0, context.links.iter().map(|it| Candidate::Link(it))),
            Expected::Budget => candidates.add(0, context.budgets.iter().map(|it| Candidate::Budget(it))),
            Expected::Option => candidates.add(0, builtin::OPTIONS.iter().map(|it| Candidate::Option(*it))),
        }
        candidates
    }

    /// Add those of `candidates` that match, behind the groups with a lower number.
    fn add(&mut self, group: u8, candidates: impl Iterator<Item = Candidate<'c>>) {
        for (place, candidate) in candidates.enumerate() {
            if let Some(tier) = candidate.tier(&self.matcher) {
                let exact_rank = u8::from(!self.matcher.is_exact(candidate.name()));
                self.found.push(((exact_rank, group, tier, place), candidate));
            }
        }
    }

    /// The accounts that can be posted to on `day` as the group `group`, and the others as the last group.
    fn add_accounts(&mut self, group: u8, context: &'c LedgerContext, day: Option<CalendarDay>) {
        let accounts = |is_open: bool| {
            let symbols = context.accounts.iter().filter(move |it| it.is_open_on(day) == is_open);
            symbols.map(move |it| Candidate::Account(it, day))
        };
        self.add(group, accounts(true));
        self.add(u8::MAX, accounts(false));
    }

    /// The metadata keys zhang reads, then the ledger's own.
    fn add_meta_keys(&mut self, group: u8, context: &'c LedgerContext) {
        let builtins = builtin::META_KEYS.iter().map(|it| Candidate::MetaKey {
            name: it.name,
            description: Some(it.description),
        });
        let is_builtin = |key: &str| builtin::META_KEYS.iter().any(|it| it.name == key);
        let own = context.meta_keys.iter().filter(|key| !is_builtin(key));
        self.add(group, builtins.chain(own.map(|name| Candidate::MetaKey { name, description: None })));
    }

    /// The best items, and whether there are more.
    pub(super) fn into_items(mut self, slot: &Slot<'_>) -> (Vec<CompletionItem>, bool) {
        self.found.sort_unstable_by_key(|(key, _)| *key);
        let has_more = self.found.len() > MAX_ITEMS;
        let items = self.found.into_iter().take(MAX_ITEMS).map(|(_, it)| it.into_item(slot)).collect();
        (items, has_more)
    }
}

/// Matches names with the typed text, ignoring case.
struct Matcher {
    typed: Vec<char>,
}

impl Matcher {
    fn new(typed: &str) -> Self {
        Self {
            typed: typed.chars().flat_map(char::to_lowercase).collect(),
        }
    }

    /// 0 when `name` starts with the typed text, 1 when a word in it does, 2 when it contains the text; `None`
    /// otherwise.
    fn tier(&self, name: &str) -> Option<u8> {
        if self.starts(name) {
            return Some(0);
        }
        let mut tier = None;
        let mut starts_word = false;
        for (at, c) in name.char_indices() {
            if at > 0 && self.starts(&name[at..]) {
                if starts_word {
                    return Some(1);
                }
                tier = Some(2);
            }
            starts_word = !c.is_alphanumeric();
        }
        tier
    }

    fn starts(&self, name: &str) -> bool {
        let mut chars = name.chars().flat_map(char::to_lowercase);
        self.typed.iter().all(|it| chars.next() == Some(*it))
    }

    /// Whether non-empty typed text matches `name` in full, ignoring case.
    fn is_exact(&self, name: &str) -> bool {
        !self.typed.is_empty() && name.chars().flat_map(char::to_lowercase).eq(self.typed.iter().copied())
    }

    /// Whether `name` has the characters of the typed text in order.
    fn is_subsequence(&self, name: &str) -> bool {
        let mut chars = name.chars().flat_map(char::to_lowercase);
        self.typed.iter().all(|it| chars.any(|c| c == *it))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_matches_by_prefix_word_or_part() {
        let tier = |typed: &str, name: &str| Matcher::new(typed).tier(name);
        assert_eq!(tier("", "Assets:Cash"), Some(0));
        assert_eq!(tier("ass", "Assets:Cash"), Some(0));
        assert_eq!(tier("CA", "Assets:Cash"), Some(1));
        assert_eq!(tier("银行", "Assets:招商银行"), Some(2));
        assert_eq!(tier("as:ca", "Assets:Bank:Cash"), None);
        assert!(Matcher::new("as:ca").is_subsequence("Assets:Bank:Cash"));
        assert!(!Matcher::new("cash:a").is_subsequence("Assets:Cash"));
        assert!(!Matcher::new("").is_exact("USD"));
        assert!(Matcher::new("USD").is_exact("USD"));
        assert!(Matcher::new("usd").is_exact("USD"));
        assert!(!Matcher::new("USD").is_exact("USDT"));
    }
}
