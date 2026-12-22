//! Zero-IO language features for zhang and beancount ledgers: context-aware
//! completion, hover, go to definition, folding, and document outline.
//!
//! The crate knows one document and a [`LedgerContext`], the snapshot of the
//! ledger's symbols its host provides; it never reads files. Its types are plain
//! structs without a protocol: the browser editor gets them as JSON through
//! `bindings/editor-wasm`, and a language server can map them to its own types.
//!
//! Every offset is in UTF-16 code units from the start of the document and every
//! line number is 1-based. Any offset is accepted: one inside a surrogate pair or
//! past the end of the document is moved back to the nearest character boundary.

#![forbid(unsafe_code)]

mod builtin;
mod complete;
mod context;
mod document;
mod folding;
mod header;
mod hover;
mod json;
mod outline;

pub use zhang_syntax::Dialect;

pub use crate::builtin::Builtin;
pub use crate::complete::{CompletionItem, CompletionKind, CompletionList};
pub use crate::context::{AccountStatus, AccountSymbol, AmountSymbol, CommoditySymbol, LedgerContext, Location, PriceSymbol};
pub use crate::document::Document;
pub use crate::folding::{FoldingKind, FoldingRange};
pub use crate::hover::{Definition, Hover, HoverContent};
pub use crate::json::{MalformedContext, ToJson};
pub use crate::outline::{DocumentSymbol, SymbolKind};

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn public_types_are_send_and_sync() {
        assert_send_sync::<LedgerContext>();
        assert_send_sync::<Document<'static>>();
        assert_send_sync::<CompletionList>();
        assert_send_sync::<Hover>();
        assert_send_sync::<Definition>();
        assert_send_sync::<FoldingRange>();
        assert_send_sync::<DocumentSymbol>();
    }
}
