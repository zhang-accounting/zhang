//! The names a loaded ledger uses: accounts, commodities, payees, tags, links and metadata keys. A write to a beancount
//! ledger checks a name against them ([`crate::validate`]), and the source editor completes them
//! ([`crate::editor_context`]).

use indexmap::IndexSet;
use zhang_ast::{booked_group_units, written_groups, Directive, Meta};
use zhang_core::ledger::Ledger;
use zhang_core::outcome::Detail;

/// The keys of `meta`, a repeated one once for each of its values.
pub(crate) fn meta_keys(meta: &Meta) -> impl Iterator<Item = String> {
    meta.clone().get_flatten().into_iter().map(|(key, _)| key)
}

/// The names a ledger uses, each once. Those of transactions are in the order of their last use, the latest first.
#[derive(Default)]
pub(crate) struct Names {
    /// the accounts an `open` opens
    pub(crate) accounts: IndexSet<String>,
    pub(crate) commodities: IndexSet<String>,
    pub(crate) payees: IndexSet<String>,
    pub(crate) tags: IndexSet<String>,
    pub(crate) links: IndexSet<String>,
    pub(crate) meta_keys: IndexSet<String>,
}

impl Names {
    /// Collect the names in one pass over the ledger's transactions and one over its other directives.
    pub(crate) fn of(ledger: &Ledger) -> Names {
        let mut names = Names::default();
        for (_, transaction) in ledger.transactions().into_iter().rev() {
            names.payees.extend(transaction.payee.iter().map(|payee| payee.as_str().to_owned()));
            names.tags.extend(transaction.tags.iter().cloned());
            names.links.extend(transaction.links.iter().cloned());
            names.meta_keys.extend(meta_keys(&transaction.meta));
            // each posting as written: its units and cost as written, the units booking gave it, its metadata
            for group in written_groups(&transaction.postings) {
                let posting = &group.legs[0];
                let (units, cost) = match group.written {
                    Some(written) => (written.units.as_ref(), written.cost.as_ref()),
                    None => (posting.units.as_ref(), posting.cost.as_ref()),
                };
                let booked = booked_group_units(group.legs);
                let amounts = [units, cost.and_then(|cost| cost.base.as_ref()), booked.as_ref()];
                names.commodities.extend(amounts.into_iter().flatten().map(|amount| amount.commodity.clone()));
                names.meta_keys.extend(meta_keys(&posting.meta));
            }
        }
        names.commodities.extend(ledger.options.commodities().map(|commodity| commodity.name.clone()));
        for directive in &ledger.directives {
            match &directive.data {
                Directive::Open(open) => {
                    names.accounts.insert(open.account.name().to_owned());
                    names.meta_keys.extend(meta_keys(&open.meta));
                }
                Directive::Commodity(commodity) => {
                    names.commodities.insert(commodity.currency.clone());
                    names.meta_keys.extend(meta_keys(&commodity.meta));
                }
                Directive::Price(price) => names.commodities.extend([price.currency.clone(), price.amount.commodity.clone()]),
                _ => {}
            }
        }
        // the commodities of the balance assertions the load checked
        for (directive, outcome) in ledger.directives.iter().zip(&ledger.outcomes) {
            let amount = match &directive.data {
                Directive::BalanceCheck(check) => &check.amount,
                Directive::BalancePad(pad) => &pad.amount,
                _ => continue,
            };
            if matches!(outcome.detail, Detail::Assertion { .. }) {
                names.commodities.insert(amount.commodity.clone());
            }
        }
        names
    }
}
