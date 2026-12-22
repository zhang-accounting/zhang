//! Language features for the browser editor: completion, hover, go to definition,
//! folding, and outline.
//!
//! The features read the symbols of the whole ledger from a snapshot, the `data` of
//! `GET /api/editor/context`, which [`set_context`] keeps for the calls after it: a
//! Web Worker serves one ledger. Results are JSON, `null` when there is nothing at
//! the position. Every offset is in UTF-16 code units, and any offset is accepted.

use std::cell::RefCell;

use wasm_bindgen::prelude::*;
use zhang_lsp::{Document, LedgerContext, ToJson};

use crate::parse_dialect;

thread_local! {
    static CONTEXT: RefCell<LedgerContext> = RefCell::new(LedgerContext::default());
}

/// Replace the snapshot of the ledger's symbols with `context_json`; `"{}"` forgets it.
///
/// Throws when `context_json` is not a snapshot, and keeps the one before.
#[wasm_bindgen]
pub fn set_context(context_json: &str) -> Result<(), JsError> {
    CONTEXT.set(LedgerContext::from_json(context_json)?);
    Ok(())
}

/// The completions at `offset`:
/// `{"from":2,"to":8,"items":[{"label":"Assets:Bank","kind":"account","detail":null,"insert_text":"Assets:Bank"}],"is_incomplete":false}`.
///
/// `insert_text` replaces the text between `from` and `to`; the items are ranked best first and match the text between
/// `from` and `offset`. `kind` is `keyword`, `account`, `commodity`, `payee`, `tag`, `link`, `meta_key`, `option` or
/// `budget`.
#[wasm_bindgen]
pub fn complete(source: &str, dialect: &str, offset: u32) -> String {
    let document = Document::new(source, parse_dialect(dialect));
    CONTEXT.with_borrow(|context| document.complete(offset, context).to_json())
}

/// What is known about the symbol at `offset`: `{"start":2,"end":13,"content":{"kind":"account","name":"Assets:Bank",...}}`.
///
/// The `content` of an `account` has `status`, `open_date`, `close_date`, `alias`, `currencies` and `balances`; of a
/// `commodity`, `precision` and `latest_price`; of a `directive` or an `option`, `syntax` and `description`.
#[wasm_bindgen]
pub fn hover(source: &str, dialect: &str, offset: u32) -> String {
    let document = Document::new(source, parse_dialect(dialect));
    CONTEXT.with_borrow(|context| document.hover(offset, context).to_json())
}

/// Where the account or commodity at `offset` is defined: `{"start":2,"end":13,"file":"data/accounts.zhang","line":12}`,
/// with the file by its path within the ledger and the 1-based line, as `/edit?file=...&line=...` takes them.
#[wasm_bindgen]
pub fn definition(source: &str, dialect: &str, offset: u32) -> String {
    let document = Document::new(source, parse_dialect(dialect));
    CONTEXT.with_borrow(|context| document.definition(offset, context).to_json())
}

/// The ranges to fold, by their first line: `[{"start":10,"end":42,"start_line":1,"end_line":3,"kind":"transaction"}]`,
/// each from the end of its first line to the end of its last. `kind` is `transaction`, `metadata` or `comment`.
#[wasm_bindgen]
pub fn folding_ranges(source: &str, dialect: &str) -> String {
    Document::new(source, parse_dialect(dialect)).folding_ranges().to_json()
}

/// The outline of the document:
/// `[{"kind":"open","name":"Assets:Bank","detail":"CNY","date":"2026-01-01","start":0,"end":31,"header_end":31,"start_line":1,"end_line":1}]`.
///
/// `kind` is `transaction` or the keyword of the directive.
#[wasm_bindgen]
pub fn document_symbols(source: &str, dialect: &str) -> String {
    Document::new(source, parse_dialect(dialect)).document_symbols().to_json()
}
