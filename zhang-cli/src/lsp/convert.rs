//! Conversions between `zhang-syntax` / `zhang-lsp` domain values and LSP wire types.
//!
//! Honors negotiated client capabilities (definition links, hierarchical symbols, hover markup),
//! enforces strict single-line completion edits and range-formatting boundaries, and escapes
//! untrusted ledger strings in Markdown hover output.

use std::borrow::Cow;

use lsp_types::{
    CompletionItem, CompletionItemKind, CompletionList, CompletionOptions, CompletionResponse, CompletionTextEdit, FoldingRange, FoldingRangeKind,
    FoldingRangeProviderCapability, GotoDefinitionResponse, Hover, HoverContents, HoverProviderCapability, Location, LocationLink, MarkupContent, MarkupKind,
    OneOf, Position, PositionEncodingKind, Range, SemanticToken, SemanticTokenType, SemanticTokens, SemanticTokensFullOptions, SemanticTokensLegend,
    SemanticTokensOptions, SemanticTokensResult, SemanticTokensServerCapabilities, ServerCapabilities, SymbolKind as LspSymbolKind, TextDocumentSyncCapability,
    TextDocumentSyncKind, TextDocumentSyncOptions, TextDocumentSyncSaveOptions, TextEdit,
};
use serde::Serialize;
use url::Url;
use zhang_lsp::{AccountStatus, AccountSymbol, Builtin, CommoditySymbol, CompletionKind, Document, FoldingKind, HoverContent, LedgerContext, SymbolKind};
use zhang_syntax::keywords::{DatedKeyword, UndatedKeyword};
use zhang_syntax::{FormatOptions, TokenKind};

use crate::lsp::document::{utf16_len, LineSpan, LspLineMap, OpenDocument};
use crate::lsp::workspace::Workspace;

/// Trigger characters advertised for `textDocument/completion`.
pub(crate) const COMPLETION_TRIGGER_CHARACTERS: [&str; 4] = [":", "#", "^", "\""];

/// Negotiated subset of LSP client capabilities affecting response wire shapes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct NegotiatedCapabilities {
    pub(crate) has_definition_link_support: bool,
    pub(crate) has_hierarchical_document_symbol_support: bool,
    pub(crate) is_hover_markdown: bool,
    pub(crate) has_diagnostic_related_info: bool,
}

impl NegotiatedCapabilities {
    /// Compute `textDocument/hover` formatted according to client `contentFormat` preference order.
    pub(crate) fn hover(&self, doc: &OpenDocument, position: Position, context: &LedgerContext) -> Option<Hover> {
        let offset = doc.line_map.position_to_utf16(&doc.text, position);
        let analysis = doc.analysis_text();
        let result = Document::new(&analysis, doc.dialect).hover(offset, context)?;
        let (kind, value) = if self.is_hover_markdown {
            let rendered = match &result.content {
                HoverContent::Account(account) => render_account_hover_markdown(account),
                HoverContent::Commodity(commodity) => render_commodity_hover_markdown(commodity),
                HoverContent::Directive(directive) => render_builtin_hover_markdown("Directive", directive),
                HoverContent::Option(option) => render_builtin_hover_markdown("Option", option),
            };
            (MarkupKind::Markdown, rendered)
        } else {
            let rendered = match &result.content {
                HoverContent::Account(account) => render_account_hover_plain(account),
                HoverContent::Commodity(commodity) => render_commodity_hover_plain(commodity),
                HoverContent::Directive(directive) => render_builtin_hover_plain("Directive", directive),
                HoverContent::Option(option) => render_builtin_hover_plain("Option", option),
            };
            (MarkupKind::PlainText, rendered)
        };

        Some(Hover {
            contents: HoverContents::Markup(MarkupContent { kind, value }),
            range: Some(doc.line_map.utf16_range_to_lsp(&doc.text, result.start, result.end)),
        })
    }

    /// Compute `textDocument/documentSymbol` as nested `DocumentSymbol[]` or flat `SymbolInformation[]`
    /// based on negotiated `hierarchicalDocumentSymbolSupport`.
    pub(crate) fn document_symbols(&self, doc: &OpenDocument, uri: &Url) -> WireDocumentSymbols {
        let analysis = doc.analysis_text();
        let raw = Document::new(&analysis, doc.dialect).document_symbols();
        if self.has_hierarchical_document_symbol_support {
            let nested = raw
                .into_iter()
                .map(|sym| {
                    let range = doc.line_map.utf16_range_to_lsp(&doc.text, sym.start, sym.end);
                    let selection_range = doc.line_map.utf16_range_to_lsp(&doc.text, sym.start, sym.header_end.min(sym.end));
                    let detail = match (sym.date, sym.detail) {
                        (Some(date), Some(detail)) => Some(format!("{date} {detail}")),
                        (Some(date), None) if date != sym.name => Some(date),
                        (_, detail) => detail,
                    };
                    WireDocumentSymbol {
                        name: sym.name,
                        detail,
                        kind: map_symbol_kind(sym.kind),
                        range,
                        selection_range,
                        children: None,
                    }
                })
                .collect();
            WireDocumentSymbols::Nested(nested)
        } else {
            let flat = raw
                .into_iter()
                .map(|sym| {
                    let range = doc.line_map.utf16_range_to_lsp(&doc.text, sym.start, sym.end);
                    WireSymbolInformation {
                        name: sym.name,
                        kind: map_symbol_kind(sym.kind),
                        location: Location::new(uri.clone(), range),
                        container_name: sym.date,
                    }
                })
                .collect();
            WireDocumentSymbols::Flat(flat)
        }
    }
}

/// Build the LSP [`SemanticTokensLegend`] matching [`TokenKind::NAMES`] in index order.
pub(crate) fn semantic_tokens_legend() -> SemanticTokensLegend {
    SemanticTokensLegend {
        token_types: TokenKind::NAMES.iter().map(|&name| SemanticTokenType::new(name)).collect(),
        token_modifiers: Vec::new(),
    }
}

/// Build the server capabilities advertised in the `initialize` response.
pub(crate) fn server_capabilities() -> ServerCapabilities {
    ServerCapabilities {
        position_encoding: Some(PositionEncodingKind::UTF16),
        text_document_sync: Some(TextDocumentSyncCapability::Options(TextDocumentSyncOptions {
            open_close: Some(true),
            change: Some(TextDocumentSyncKind::INCREMENTAL),
            will_save: None,
            will_save_wait_until: None,
            save: Some(TextDocumentSyncSaveOptions::Supported(true)),
        })),
        semantic_tokens_provider: Some(SemanticTokensServerCapabilities::SemanticTokensOptions(SemanticTokensOptions {
            work_done_progress_options: Default::default(),
            legend: semantic_tokens_legend(),
            range: None,
            full: Some(SemanticTokensFullOptions::Bool(true)),
        })),
        document_formatting_provider: Some(OneOf::Left(true)),
        document_range_formatting_provider: Some(OneOf::Left(true)),
        completion_provider: Some(CompletionOptions {
            trigger_characters: Some(COMPLETION_TRIGGER_CHARACTERS.iter().map(|&s| s.to_owned()).collect()),
            ..CompletionOptions::default()
        }),
        hover_provider: Some(HoverProviderCapability::Simple(true)),
        definition_provider: Some(OneOf::Left(true)),
        folding_range_provider: Some(FoldingRangeProviderCapability::Simple(true)),
        document_symbol_provider: Some(OneOf::Left(true)),
        ..ServerCapabilities::default()
    }
}

/// Stateful delta encoder for LSP semantic tokens.
struct SemanticTokenEncoder {
    data: Vec<SemanticToken>,
    prev_line: u32,
    prev_start: u32,
}

impl SemanticTokenEncoder {
    fn with_capacity(cap: usize) -> Self {
        Self {
            data: Vec::with_capacity(cap),
            prev_line: 0,
            prev_start: 0,
        }
    }

    fn push(&mut self, line: u32, start: u32, length: u32, token_type: u32) {
        if length == 0 {
            return;
        }
        if line < self.prev_line || (line == self.prev_line && start < self.prev_start) {
            return;
        }
        let delta_line = line - self.prev_line;
        let delta_start = if delta_line == 0 { start - self.prev_start } else { start };
        self.data.push(SemanticToken {
            delta_line,
            delta_start,
            length,
            token_type,
            token_modifiers_bitset: 0,
        });
        self.prev_line = line;
        self.prev_start = start;
    }

    fn finish(self) -> SemanticTokensResult {
        SemanticTokensResult::Tokens(SemanticTokens {
            result_id: None,
            data: self.data,
        })
    }
}

/// Compute `textDocument/semanticTokens/full`, splitting any multi-line token so no LSP
/// semantic token ever crosses a line terminator.
pub(crate) fn semantic_tokens_full(doc: &OpenDocument) -> SemanticTokensResult {
    let analysis = doc.analysis_text();
    let raw_tokens = zhang_syntax::tokenize(&analysis, doc.dialect);
    let mut encoder = SemanticTokenEncoder::with_capacity(raw_tokens.len());

    for token in raw_tokens {
        if token.start >= token.end {
            continue;
        }
        let start_pos = doc.line_map.utf16_to_position(&doc.text, token.start);
        let end_pos = doc.line_map.utf16_to_position(&doc.text, token.end);
        let token_type = token.kind as u32;

        if start_pos.line == end_pos.line {
            let length = end_pos.character.saturating_sub(start_pos.character);
            encoder.push(start_pos.line, start_pos.character, length, token_type);
        } else {
            for line in start_pos.line..=end_pos.line {
                let col_start = if line == start_pos.line { start_pos.character } else { 0 };
                let col_end = if line == end_pos.line {
                    end_pos.character
                } else {
                    doc.line_map.line_content_utf16_len(line as usize)
                };
                let length = col_end.saturating_sub(col_start);
                encoder.push(line, col_start, length, token_type);
            }
        }
    }

    encoder.finish()
}

/// Compute minimal line-based [`TextEdit`]s for `textDocument/formatting`.
pub(crate) fn format_document(doc: &OpenDocument, options: FormatOptions) -> Vec<TextEdit> {
    let analysis = doc.analysis_text();
    let raw_formatted = zhang_syntax::format(&analysis, doc.dialect, options);
    let formatted = match analysis {
        Cow::Borrowed(_) => raw_formatted,
        Cow::Owned(_) => restore_line_endings(doc, raw_formatted),
    };
    minimal_line_edits(doc, &formatted)
}

/// Compute minimal [`TextEdit`]s for `textDocument/rangeFormatting`, strictly confined
/// within the requested selection `range`.
///
/// The enclosing block still participates in column alignment calculations, but emitted edits
/// never touch lines outside `range` or characters outside partial-column boundary selections.
pub(crate) fn format_document_range(doc: &OpenDocument, range: Range, options: FormatOptions) -> Vec<TextEdit> {
    if range.start >= range.end {
        return Vec::new();
    }
    let orig_lines = doc.line_map.lines();
    if orig_lines.is_empty() {
        return Vec::new();
    }
    let first_line = range.start.line as usize;
    if first_line >= orig_lines.len() {
        return Vec::new();
    }
    let raw_last = if range.end.character == 0 {
        range.end.line.saturating_sub(1) as usize
    } else {
        range.end.line as usize
    };
    let last_line = raw_last.min(orig_lines.len() - 1);
    if first_line > last_line {
        return Vec::new();
    }

    let analysis = doc.analysis_text();
    let raw_formatted = zhang_syntax::format_range(&analysis, doc.dialect, first_line + 1, last_line + 1, options);
    let formatted = match analysis {
        Cow::Borrowed(_) => raw_formatted,
        Cow::Owned(_) => restore_line_endings(doc, raw_formatted),
    };
    if formatted == doc.text.as_ref() {
        return Vec::new();
    }

    let fmt_map = LspLineMap::new(&formatted);
    let fmt_lines = fmt_map.lines();
    if orig_lines.len() != fmt_lines.len() {
        return Vec::new();
    }

    let mut builder = RangeEditBuilder::new(doc, &formatted, fmt_lines);
    for idx in first_line..=last_line {
        builder.visit_line(idx, first_line, last_line, range);
    }
    builder.finish(last_line + 1)
}

/// Accumulates minimal edits inside a selected formatting range without crossing line or column boundaries.
struct RangeEditBuilder<'a> {
    doc: &'a OpenDocument,
    formatted: &'a str,
    fmt_lines: &'a [LineSpan],
    edits: Vec<TextEdit>,
    hunk_start: Option<usize>,
}

impl<'a> RangeEditBuilder<'a> {
    fn new(doc: &'a OpenDocument, formatted: &'a str, fmt_lines: &'a [LineSpan]) -> Self {
        Self {
            doc,
            formatted,
            fmt_lines,
            edits: Vec::new(),
            hunk_start: None,
        }
    }

    fn visit_line(&mut self, idx: usize, first_line: usize, last_line: usize, range: Range) {
        let orig_span = self.doc.line_map.lines()[idx];
        let fmt_span = self.fmt_lines[idx];
        let orig_full = &self.doc.text[orig_span.byte_start..orig_span.byte_end];
        let fmt_full = &self.formatted[fmt_span.byte_start..fmt_span.byte_end];

        if orig_full == fmt_full {
            self.flush(idx);
            return;
        }

        let col_start = if idx == first_line { range.start.character } else { 0 };
        let col_end = if idx == last_line && range.end.character > 0 {
            range.end.character
        } else {
            orig_span.content_utf16_len
        };
        let is_full_line = col_start == 0 && col_end >= orig_span.content_utf16_len;

        if is_full_line {
            if self.hunk_start.is_none() {
                self.hunk_start = Some(idx);
            }
        } else {
            self.flush(idx);
            let orig_content = &self.doc.text[orig_span.byte_start..orig_span.content_end];
            let fmt_content = &self.formatted[fmt_span.byte_start..fmt_span.content_end];
            let diff = PartialLineDiff {
                line: idx as u32,
                orig: orig_content,
                fmt: fmt_content,
                allowed_start: col_start,
                allowed_end: col_end.min(orig_span.content_utf16_len),
            };
            self.edits.extend(diff.compute());
        }
    }

    fn flush(&mut self, hunk_end: usize) {
        let Some(start_idx) = self.hunk_start.take() else {
            return;
        };
        if start_idx >= hunk_end {
            return;
        }
        let orig_lines = self.doc.line_map.lines();
        let last = hunk_end - 1;
        let start_pos = Position::new(start_idx as u32, 0);
        let end_pos = Position::new(last as u32, orig_lines[last].content_utf16_len);
        let new_text = &self.formatted[self.fmt_lines[start_idx].byte_start..self.fmt_lines[last].content_end];
        self.edits.push(TextEdit {
            range: Range::new(start_pos, end_pos),
            new_text: new_text.to_owned(),
        });
    }

    fn finish(mut self, end_exclusive: usize) -> Vec<TextEdit> {
        self.flush(end_exclusive);
        self.edits
    }
}

/// Line-level horizontal whitespace diff bounded to a UTF-16 column range.
struct PartialLineDiff<'a> {
    line: u32,
    orig: &'a str,
    fmt: &'a str,
    allowed_start: u32,
    allowed_end: u32,
}

impl PartialLineDiff<'_> {
    fn compute(&self) -> Vec<TextEdit> {
        if self.allowed_start >= self.allowed_end {
            return Vec::new();
        }
        let orig_tokens = non_ws_token_spans(self.orig);
        let fmt_tokens = non_ws_token_spans(self.fmt);
        if orig_tokens.len() != fmt_tokens.len() {
            return Vec::new();
        }
        for (&(os, oe), &(fs, fe)) in orig_tokens.iter().zip(&fmt_tokens) {
            if self.orig[os..oe] != self.fmt[fs..fe] {
                return Vec::new();
            }
        }

        let mut edits = Vec::new();
        let mut orig_prev = 0usize;
        let mut fmt_prev = 0usize;
        for idx in 0..=orig_tokens.len() {
            let orig_next = orig_tokens.get(idx).map_or(self.orig.len(), |&(s, _)| s);
            let fmt_next = fmt_tokens.get(idx).map_or(self.fmt.len(), |&(s, _)| s);
            let orig_gap = &self.orig[orig_prev..orig_next];
            let fmt_gap = &self.fmt[fmt_prev..fmt_next];
            if orig_gap != fmt_gap {
                let start_col = utf16_len(&self.orig[..orig_prev]);
                let end_col = start_col.saturating_add(utf16_len(orig_gap));
                if start_col >= self.allowed_start && end_col <= self.allowed_end {
                    edits.push(TextEdit {
                        range: Range::new(Position::new(self.line, start_col), Position::new(self.line, end_col)),
                        new_text: fmt_gap.to_owned(),
                    });
                }
            }
            if let (Some(&(_, oe)), Some(&(_, fe))) = (orig_tokens.get(idx), fmt_tokens.get(idx)) {
                orig_prev = oe;
                fmt_prev = fe;
            }
        }
        edits
    }
}

fn restore_line_endings(doc: &OpenDocument, formatted: String) -> String {
    let orig_lines = doc.line_map.lines();
    let fmt_map = LspLineMap::new(&formatted);
    let fmt_lines = fmt_map.lines();
    if orig_lines.len() == fmt_lines.len() {
        let mut out = String::with_capacity(formatted.len());
        for (orig_span, fmt_span) in orig_lines.iter().zip(fmt_lines) {
            out.push_str(&formatted[fmt_span.byte_start..fmt_span.content_end]);
            out.push_str(&doc.text[orig_span.content_end..orig_span.byte_end]);
        }
        return out;
    }
    let default_eol = orig_lines
        .first()
        .map(|span| &doc.text[span.content_end..span.byte_end])
        .filter(|eol| !eol.is_empty())
        .unwrap_or("\r");
    let mut out = String::with_capacity(formatted.len());
    for (idx, fmt_span) in fmt_lines.iter().enumerate() {
        out.push_str(&formatted[fmt_span.byte_start..fmt_span.content_end]);
        if idx + 1 < fmt_lines.len() {
            out.push_str(default_eol);
        }
    }
    out
}

fn non_ws_token_spans(line: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut start: Option<usize> = None;
    for (idx, ch) in line.char_indices() {
        if ch.is_whitespace() {
            if let Some(s) = start.take() {
                spans.push((s, idx));
            }
        } else if start.is_none() {
            start = Some(idx);
        }
    }
    if let Some(s) = start {
        spans.push((s, line.len()));
    }
    spans
}

/// Compute minimal non-overlapping line-level [`TextEdit`]s transforming `doc.text` into `formatted`.
pub(crate) fn minimal_line_edits(doc: &OpenDocument, formatted: &str) -> Vec<TextEdit> {
    if doc.text.as_ref() == formatted {
        return Vec::new();
    }

    let orig_lines = doc.line_map.lines();
    let fmt_map = LspLineMap::new(formatted);
    let fmt_lines = fmt_map.lines();

    if orig_lines.len() == fmt_lines.len() {
        let mut edits = Vec::new();
        let mut idx = 0;
        while idx < orig_lines.len() {
            let orig_chunk = &doc.text[orig_lines[idx].byte_start..orig_lines[idx].byte_end];
            let fmt_chunk = &formatted[fmt_lines[idx].byte_start..fmt_lines[idx].byte_end];
            if orig_chunk == fmt_chunk {
                idx += 1;
                continue;
            }
            let hunk_start = idx;
            while idx < orig_lines.len()
                && doc.text[orig_lines[idx].byte_start..orig_lines[idx].byte_end] != formatted[fmt_lines[idx].byte_start..fmt_lines[idx].byte_end]
            {
                idx += 1;
            }
            let last = idx - 1;
            let start_pos = Position::new(hunk_start as u32, 0);
            let end_pos = Position::new(last as u32, orig_lines[last].content_utf16_len);
            let new_text = &formatted[fmt_lines[hunk_start].byte_start..fmt_lines[last].content_end];
            edits.push(TextEdit {
                range: Range::new(start_pos, end_pos),
                new_text: new_text.to_owned(),
            });
        }
        return edits;
    }

    // General fallback when line counts differ: trim matching prefix and suffix lines.
    let prefix = orig_lines
        .iter()
        .zip(fmt_lines)
        .take_while(|(a, b)| doc.text[a.byte_start..a.byte_end] == formatted[b.byte_start..b.byte_end])
        .count();
    let max_suffix = orig_lines.len().min(fmt_lines.len()).saturating_sub(prefix);
    let suffix = orig_lines
        .iter()
        .rev()
        .zip(fmt_lines.iter().rev())
        .take(max_suffix)
        .take_while(|(a, b)| doc.text[a.byte_start..a.byte_end] == formatted[b.byte_start..b.byte_end])
        .count();

    let orig_end_idx = orig_lines.len() - suffix;
    let fmt_end_idx = fmt_lines.len() - suffix;

    let start_byte = orig_lines.get(prefix).map_or(doc.text.len(), |line| line.byte_start);
    let end_byte = if orig_end_idx == prefix {
        start_byte
    } else {
        orig_lines[orig_end_idx - 1].byte_end
    };

    let fmt_start_byte = fmt_lines.get(prefix).map_or(formatted.len(), |line| line.byte_start);
    let fmt_end_byte = if fmt_end_idx == prefix {
        fmt_start_byte
    } else {
        fmt_lines[fmt_end_idx - 1].byte_end
    };

    vec![TextEdit {
        range: doc.line_map.byte_range_to_lsp(&doc.text, start_byte, end_byte),
        new_text: formatted[fmt_start_byte..fmt_end_byte].to_owned(),
    }]
}

/// Compute `textDocument/completion`, enforcing the LSP 3.17 single-line `textEdit` constraint
/// (every `TextEdit.range` stays on `position.line` and contains `position`).
pub(crate) fn completion(doc: &OpenDocument, position: Position, context: &LedgerContext) -> Option<CompletionResponse> {
    let offset = doc.line_map.position_to_utf16(&doc.text, position);
    let analysis = doc.analysis_text();
    let list = Document::new(&analysis, doc.dialect).complete(offset, context)?;

    let start_pos = doc.line_map.utf16_to_position(&doc.text, list.from);
    let end_pos = doc.line_map.utf16_to_position(&doc.text, list.to.max(list.from));

    // Reject ranges that do not contain the cursor line (e.g. cursor at col 0 before a UTF-8 BOM).
    if start_pos.line > position.line || end_pos.line != position.line {
        return None;
    }

    let (replace_range, required_prefix) = if start_pos.line == position.line {
        if position.character < start_pos.character || position.character > end_pos.character {
            return None;
        }
        (Range::new(start_pos, end_pos), None)
    } else {
        // Multi-line token (e.g. multi-line payee): only candidates sharing the exact prefix on
        // preceding lines can be losslessly edited on `position.line` alone.
        let from_byte = doc.line_map.position_to_byte(&doc.text, start_pos);
        let line_start_byte = doc.line_map.line(position.line as usize)?.byte_start;
        if from_byte > line_start_byte || position.character > end_pos.character {
            return None;
        }
        let prefix = &doc.text[from_byte..line_start_byte];
        (Range::new(Position::new(position.line, 0), end_pos), Some(prefix))
    };

    let mut items = Vec::with_capacity(list.items.len());
    for (index, item) in list.items.into_iter().enumerate() {
        let new_text = match required_prefix {
            None => item.insert_text,
            Some(prefix) => match item.insert_text.strip_prefix(prefix) {
                Some(suffix) => suffix.to_owned(),
                None => continue,
            },
        };
        items.push(CompletionItem {
            label: item.label,
            kind: Some(map_completion_kind(item.kind)),
            detail: item.detail,
            sort_text: Some(format!("{index:06}")),
            text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                range: replace_range,
                new_text,
            })),
            ..CompletionItem::default()
        });
    }

    if items.is_empty() {
        return None;
    }

    Some(CompletionResponse::List(CompletionList {
        is_incomplete: list.is_incomplete,
        items,
    }))
}

fn map_completion_kind(kind: CompletionKind) -> CompletionItemKind {
    match kind {
        CompletionKind::Keyword => CompletionItemKind::KEYWORD,
        CompletionKind::Account => CompletionItemKind::CLASS,
        CompletionKind::Commodity => CompletionItemKind::UNIT,
        CompletionKind::Payee => CompletionItemKind::TEXT,
        CompletionKind::Tag => CompletionItemKind::ENUM_MEMBER,
        CompletionKind::Link => CompletionItemKind::REFERENCE,
        CompletionKind::MetaKey => CompletionItemKind::PROPERTY,
        CompletionKind::Option => CompletionItemKind::CONSTANT,
        CompletionKind::Budget => CompletionItemKind::MODULE,
    }
}

fn render_account_hover_markdown(account: &AccountSymbol) -> String {
    let mut lines = Vec::new();
    match &account.alias {
        Some(alias) if !alias.is_empty() => {
            lines.push(format!("**Account** {} ({})", inline_code(&account.name), escape_markdown(alias)));
        }
        _ => lines.push(format!("**Account** {}", inline_code(&account.name))),
    }

    let status = match account.status {
        AccountStatus::Open => "Open",
        AccountStatus::Close => "Closed",
    };
    let mut lifecycle = format!("- Status: **{status}**");
    if let Some(open_date) = &account.open_date {
        lifecycle.push_str(&format!(" (opened {}", inline_code(open_date)));
        if let Some(close_date) = &account.close_date {
            lifecycle.push_str(&format!(", closed {}", inline_code(close_date)));
        }
        lifecycle.push(')');
    }
    lines.push(lifecycle);

    if !account.currencies.is_empty() {
        let formatted = account.currencies.iter().map(|c| inline_code(c)).collect::<Vec<_>>().join(", ");
        lines.push(format!("- Currencies: {formatted}"));
    }

    if !account.balances.is_empty() {
        let formatted = account
            .balances
            .iter()
            .map(|amount| inline_code(&format!("{} {}", amount.number, amount.commodity)))
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!("- Balances: {formatted}"));
    }

    lines.join("\n")
}

fn render_account_hover_plain(account: &AccountSymbol) -> String {
    let mut lines = Vec::new();
    match &account.alias {
        Some(alias) if !alias.is_empty() => lines.push(format!("Account {} ({})", account.name, normalize_single_line(alias))),
        _ => lines.push(format!("Account {}", account.name)),
    }
    let status = match account.status {
        AccountStatus::Open => "Open",
        AccountStatus::Close => "Closed",
    };
    let mut lifecycle = format!("Status: {status}");
    if let Some(open_date) = &account.open_date {
        lifecycle.push_str(&format!(" (opened {open_date}"));
        if let Some(close_date) = &account.close_date {
            lifecycle.push_str(&format!(", closed {close_date}"));
        }
        lifecycle.push(')');
    }
    lines.push(lifecycle);
    if !account.currencies.is_empty() {
        lines.push(format!("Currencies: {}", account.currencies.join(", ")));
    }
    if !account.balances.is_empty() {
        let formatted = account
            .balances
            .iter()
            .map(|amount| format!("{} {}", amount.number, amount.commodity))
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!("Balances: {formatted}"));
    }
    lines.join("\n")
}

fn render_commodity_hover_markdown(commodity: &CommoditySymbol) -> String {
    let mut lines = vec![format!("**Commodity** {}", inline_code(&commodity.name))];
    if let Some(precision) = commodity.precision {
        lines.push(format!("- Precision: `{precision}`"));
    }
    if let Some(price) = &commodity.latest_price {
        let quote = format!("1 {} = {} {}", commodity.name, price.number, price.commodity);
        lines.push(format!("- Latest price: {} ({})", inline_code(&quote), inline_code(&price.date)));
    }
    lines.join("\n")
}

fn render_commodity_hover_plain(commodity: &CommoditySymbol) -> String {
    let mut lines = vec![format!("Commodity {}", commodity.name)];
    if let Some(precision) = commodity.precision {
        lines.push(format!("Precision: {precision}"));
    }
    if let Some(price) = &commodity.latest_price {
        lines.push(format!(
            "Latest price: 1 {} = {} {} ({})",
            commodity.name, price.number, price.commodity, price.date
        ));
    }
    lines.join("\n")
}

fn render_builtin_hover_markdown(label: &str, builtin: &Builtin) -> String {
    let fence = code_fence(builtin.syntax);
    format!(
        "**{label}** {}\n\n{fence}zhang\n{}\n{fence}\n\n{}",
        inline_code(builtin.name),
        builtin.syntax,
        escape_markdown(builtin.description)
    )
}

fn render_builtin_hover_plain(label: &str, builtin: &Builtin) -> String {
    format!("{label} {}\n{}\n{}", builtin.name, builtin.syntax, builtin.description)
}

/// Escape Markdown metacharacters in untrusted text and collapse line breaks to single spaces.
fn escape_markdown(text: &str) -> String {
    let single = normalize_single_line(text);
    let mut out = String::with_capacity(single.len() + 8);
    for ch in single.chars() {
        if matches!(ch, '\\' | '*' | '_' | '[' | ']' | '(' | ')' | '`' | '<' | '>' | '#' | '~' | '|') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Format an inline Markdown code span choosing a backtick delimiter longer than any backtick run in `text`.
fn inline_code(text: &str) -> String {
    let single = normalize_single_line(text);
    let max_run = longest_backtick_run(&single);
    let ticks: String = std::iter::repeat_n('`', max_run + 1).collect();
    let needs_pad = single.starts_with('`') || single.ends_with('`') || single.starts_with(' ') || single.ends_with(' ');
    if needs_pad {
        format!("{ticks} {single} {ticks}")
    } else {
        format!("{ticks}{single}{ticks}")
    }
}

fn code_fence(code: &str) -> String {
    let max_run = longest_backtick_run(code).max(2);
    std::iter::repeat_n('`', max_run + 1).collect()
}

fn longest_backtick_run(text: &str) -> usize {
    let mut max_run = 0usize;
    let mut cur = 0usize;
    for ch in text.chars() {
        if ch == '`' {
            cur += 1;
            max_run = max_run.max(cur);
        } else {
            cur = 0;
        }
    }
    max_run
}

fn normalize_single_line(text: &str) -> String {
    text.replace("\r\n", " ").replace(['\r', '\n'], " ")
}

/// Outcome of looking up a definition target file among currently open buffers.
pub(crate) enum OpenTarget {
    /// Target file is open and still contains the requested line.
    OpenValid(Url, Range),
    /// Target file is open, but the cached definition line no longer exists in the buffer.
    OpenStale,
    /// Target file is not open in the editor; resolve via workspace disk path.
    NotOpen,
}

/// Context needed to answer `textDocument/definition` according to negotiated capabilities.
pub(crate) struct DefinitionRequest<'a> {
    pub(crate) doc: &'a OpenDocument,
    pub(crate) position: Position,
    pub(crate) context: &'a LedgerContext,
    pub(crate) workspace: &'a Workspace,
    pub(crate) caps: NegotiatedCapabilities,
}

impl DefinitionRequest<'_> {
    /// Resolve `textDocument/definition` returning `LocationLink` or `Location` based on `linkSupport`.
    pub(crate) fn resolve(self, lookup_open_target: impl Fn(&str, u32) -> OpenTarget) -> Option<GotoDefinitionResponse> {
        let offset = self.doc.line_map.position_to_utf16(&self.doc.text, self.position);
        let analysis = self.doc.analysis_text();
        let def = Document::new(&analysis, self.doc.dialect).definition(offset, self.context)?;
        let target_line = def.line.saturating_sub(1);

        let (target_uri, target_range) = match lookup_open_target(&def.file, target_line) {
            OpenTarget::OpenValid(open_uri, range) => (open_uri, range),
            OpenTarget::OpenStale => return None,
            OpenTarget::NotOpen => {
                let target_uri = self.workspace.resolve_ledger_file_to_uri(&def.file)?;
                (target_uri, Range::new(Position::new(target_line, 0), Position::new(target_line, 0)))
            }
        };

        if self.caps.has_definition_link_support {
            let origin_selection_range = Some(self.doc.line_map.utf16_range_to_lsp(&self.doc.text, def.start, def.end));
            Some(GotoDefinitionResponse::Link(vec![LocationLink {
                origin_selection_range,
                target_uri,
                target_range,
                target_selection_range: target_range,
            }]))
        } else {
            Some(GotoDefinitionResponse::Scalar(Location::new(target_uri, target_range)))
        }
    }
}

/// Compute `textDocument/foldingRange` with 0-based line numbers.
pub(crate) fn folding_ranges(doc: &OpenDocument) -> Vec<FoldingRange> {
    let analysis = doc.analysis_text();
    Document::new(&analysis, doc.dialect)
        .folding_ranges()
        .into_iter()
        .map(|range| FoldingRange {
            start_line: range.start_line.saturating_sub(1),
            start_character: None,
            end_line: range.end_line.saturating_sub(1),
            end_character: None,
            kind: Some(match range.kind {
                FoldingKind::Comment => FoldingRangeKind::Comment,
                FoldingKind::Transaction | FoldingKind::Metadata => FoldingRangeKind::Region,
            }),
            collapsed_text: None,
        })
        .collect()
}

/// LSP 3.17 nested `DocumentSymbol` wire payload (avoids the deprecated `deprecated` field on `lsp_types::DocumentSymbol`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireDocumentSymbol {
    pub(crate) name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) detail: Option<String>,
    pub(crate) kind: LspSymbolKind,
    pub(crate) range: Range,
    pub(crate) selection_range: Range,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) children: Option<Vec<WireDocumentSymbol>>,
}

/// LSP 3.17 flat `SymbolInformation` wire payload (avoids the deprecated `deprecated` field on `lsp_types::SymbolInformation`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireSymbolInformation {
    pub(crate) name: String,
    pub(crate) kind: LspSymbolKind,
    pub(crate) location: Location,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) container_name: Option<String>,
}

/// Wire payload for `textDocument/documentSymbol` matching negotiated `hierarchicalDocumentSymbolSupport`.
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub(crate) enum WireDocumentSymbols {
    Nested(Vec<WireDocumentSymbol>),
    Flat(Vec<WireSymbolInformation>),
}

fn map_symbol_kind(kind: SymbolKind) -> LspSymbolKind {
    match kind {
        SymbolKind::Transaction => LspSymbolKind::EVENT,
        SymbolKind::Dated(DatedKeyword::Open | DatedKeyword::Close) => LspSymbolKind::CLASS,
        SymbolKind::Dated(DatedKeyword::Commodity) => LspSymbolKind::ENUM,
        SymbolKind::Dated(DatedKeyword::Balance | DatedKeyword::Pad) => LspSymbolKind::PROPERTY,
        SymbolKind::Dated(DatedKeyword::Price) => LspSymbolKind::NUMBER,
        SymbolKind::Dated(DatedKeyword::Budget | DatedKeyword::BudgetAdd | DatedKeyword::BudgetTransfer | DatedKeyword::BudgetClose) => LspSymbolKind::PACKAGE,
        SymbolKind::Dated(_) => LspSymbolKind::KEY,
        SymbolKind::Undated(UndatedKeyword::Option) => LspSymbolKind::CONSTANT,
        SymbolKind::Undated(UndatedKeyword::Include) => LspSymbolKind::FILE,
        SymbolKind::Undated(UndatedKeyword::Plugin) => LspSymbolKind::MODULE,
        SymbolKind::Undated(_) => LspSymbolKind::KEY,
    }
}
