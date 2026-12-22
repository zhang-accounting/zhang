//! Conversions between `zhang-syntax` / `zhang-lsp` domain values and LSP wire types.

use lsp_types::{
    CompletionItem, CompletionItemKind, CompletionList, CompletionOptions, CompletionResponse, CompletionTextEdit, FoldingRange, FoldingRangeKind,
    FoldingRangeProviderCapability, GotoDefinitionResponse, Hover, HoverContents, HoverProviderCapability, LocationLink, MarkupContent, MarkupKind, OneOf,
    Position, PositionEncodingKind, Range, SemanticToken, SemanticTokenType, SemanticTokens, SemanticTokensFullOptions, SemanticTokensLegend,
    SemanticTokensOptions, SemanticTokensResult, SemanticTokensServerCapabilities, ServerCapabilities, SymbolKind as LspSymbolKind, TextDocumentSyncCapability,
    TextDocumentSyncKind, TextDocumentSyncOptions, TextDocumentSyncSaveOptions, TextEdit,
};
use serde::Serialize;
use zhang_lsp::{AccountStatus, AccountSymbol, Builtin, CommoditySymbol, CompletionKind, Document, FoldingKind, HoverContent, LedgerContext, SymbolKind};
use zhang_syntax::keywords::{DatedKeyword, UndatedKeyword};
use zhang_syntax::{FormatOptions, TokenKind};

use crate::lsp::document::OpenDocument;
use crate::lsp::workspace::Workspace;

/// Trigger characters advertised for `textDocument/completion`.
pub(crate) const COMPLETION_TRIGGER_CHARACTERS: [&str; 4] = [":", "#", "^", "\""];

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

/// Compute `textDocument/semanticTokens/full`, splitting any multi-line token so no LSP
/// semantic token ever crosses a newline boundary.
pub(crate) fn semantic_tokens_full(doc: &OpenDocument) -> SemanticTokensResult {
    let raw_tokens = zhang_syntax::tokenize(&doc.text, doc.dialect);
    let mut encoded = Vec::with_capacity(raw_tokens.len());
    let mut prev_line = 0u32;
    let mut prev_start = 0u32;

    for token in raw_tokens {
        if token.start >= token.end {
            continue;
        }
        let start_pos = doc.line_map.utf16_to_position(token.start);
        let end_pos = doc.line_map.utf16_to_position(token.end);
        let token_type = token.kind as u32;

        if start_pos.line == end_pos.line {
            let length = end_pos.character.saturating_sub(start_pos.character);
            push_semantic_segment(
                &mut encoded,
                &mut prev_line,
                &mut prev_start,
                start_pos.line,
                start_pos.character,
                length,
                token_type,
            );
        } else {
            for line in start_pos.line..=end_pos.line {
                let col_start = if line == start_pos.line { start_pos.character } else { 0 };
                let col_end = if line == end_pos.line {
                    end_pos.character
                } else {
                    doc.line_map.line_content_utf16_len(&doc.text, line as usize)
                };
                let length = col_end.saturating_sub(col_start);
                push_semantic_segment(&mut encoded, &mut prev_line, &mut prev_start, line, col_start, length, token_type);
            }
        }
    }

    SemanticTokensResult::Tokens(SemanticTokens {
        result_id: None,
        data: encoded,
    })
}

fn push_semantic_segment(encoded: &mut Vec<SemanticToken>, prev_line: &mut u32, prev_start: &mut u32, line: u32, start: u32, length: u32, token_type: u32) {
    if length == 0 {
        return;
    }
    if line < *prev_line || (line == *prev_line && start < *prev_start) {
        return;
    }
    let delta_line = line - *prev_line;
    let delta_start = if delta_line == 0 { start - *prev_start } else { start };
    encoded.push(SemanticToken {
        delta_line,
        delta_start,
        length,
        token_type,
        token_modifiers_bitset: 0,
    });
    *prev_line = line;
    *prev_start = start;
}

/// Compute minimal line-based [`TextEdit`]s for `textDocument/formatting`.
pub(crate) fn format_document(doc: &OpenDocument, options: FormatOptions) -> Vec<TextEdit> {
    let formatted = zhang_syntax::format(&doc.text, doc.dialect, options);
    minimal_line_edits(doc, &formatted)
}

/// Compute minimal line-based [`TextEdit`]s for `textDocument/rangeFormatting`.
pub(crate) fn format_document_range(doc: &OpenDocument, range: Range, options: FormatOptions) -> Vec<TextEdit> {
    let start_line = (range.start.line as usize).saturating_add(1);
    let end_line = if range.end.character == 0 && range.end.line > range.start.line {
        range.end.line as usize
    } else {
        (range.end.line as usize).saturating_add(1)
    };
    let formatted = zhang_syntax::format_range(&doc.text, doc.dialect, start_line, end_line, options);
    minimal_line_edits(doc, &formatted)
}

/// Compute minimal non-overlapping line-level [`TextEdit`]s transforming `doc.text` into `formatted`.
pub(crate) fn minimal_line_edits(doc: &OpenDocument, formatted: &str) -> Vec<TextEdit> {
    if doc.text == formatted {
        return Vec::new();
    }

    let orig_lines = split_lines_with_offsets(&doc.text);
    let fmt_lines = split_lines_with_offsets(formatted);

    // Lossless formatting preserves line count in the common case: emit one minimal edit per changed hunk.
    if orig_lines.len() == fmt_lines.len() {
        let mut edits = Vec::new();
        let mut idx = 0;
        while idx < orig_lines.len() {
            if orig_lines[idx].text == fmt_lines[idx].text {
                idx += 1;
                continue;
            }
            let hunk_start = idx;
            while idx < orig_lines.len() && orig_lines[idx].text != fmt_lines[idx].text {
                idx += 1;
            }
            let start_byte = orig_lines[hunk_start].start;
            let end_byte = orig_lines[idx - 1].end;
            let new_text = &formatted[fmt_lines[hunk_start].start..fmt_lines[idx - 1].end];
            edits.push(TextEdit {
                range: doc.line_map.byte_range_to_lsp(&doc.text, start_byte, end_byte),
                new_text: new_text.to_owned(),
            });
        }
        return edits;
    }

    // General fallback when line counts differ: trim matching prefix and suffix lines.
    let prefix = orig_lines.iter().zip(&fmt_lines).take_while(|(a, b)| a.text == b.text).count();
    let max_suffix = orig_lines.len().min(fmt_lines.len()).saturating_sub(prefix);
    let suffix = orig_lines
        .iter()
        .rev()
        .zip(fmt_lines.iter().rev())
        .take(max_suffix)
        .take_while(|(a, b)| a.text == b.text)
        .count();

    let orig_end_idx = orig_lines.len() - suffix;
    let fmt_end_idx = fmt_lines.len() - suffix;

    let start_byte = orig_lines.get(prefix).map_or(doc.text.len(), |line| line.start);
    let end_byte = if orig_end_idx == prefix {
        start_byte
    } else {
        orig_lines[orig_end_idx - 1].end
    };

    let fmt_start_byte = fmt_lines.get(prefix).map_or(formatted.len(), |line| line.start);
    let fmt_end_byte = if fmt_end_idx == prefix {
        fmt_start_byte
    } else {
        fmt_lines[fmt_end_idx - 1].end
    };

    vec![TextEdit {
        range: doc.line_map.byte_range_to_lsp(&doc.text, start_byte, end_byte),
        new_text: formatted[fmt_start_byte..fmt_end_byte].to_owned(),
    }]
}

struct LineSlice<'a> {
    start: usize,
    end: usize,
    text: &'a str,
}

fn split_lines_with_offsets(source: &str) -> Vec<LineSlice<'_>> {
    let mut lines = Vec::new();
    let mut offset = 0usize;
    for chunk in source.split_inclusive('\n') {
        let end = offset + chunk.len();
        lines.push(LineSlice {
            start: offset,
            end,
            text: chunk,
        });
        offset = end;
    }
    lines
}

/// Compute `textDocument/completion` with exact replacement ranges and rank-preserving `sort_text`.
pub(crate) fn completion(doc: &OpenDocument, position: Position, context: &LedgerContext) -> Option<CompletionResponse> {
    let offset = doc.line_map.position_to_utf16(&doc.text, position);
    let list = Document::new(&doc.text, doc.dialect).complete(offset, context)?;
    let replace_range = doc.line_map.utf16_range_to_lsp(list.from, list.to);
    let items = list
        .items
        .into_iter()
        .enumerate()
        .map(|(index, item)| CompletionItem {
            label: item.label,
            kind: Some(map_completion_kind(item.kind)),
            detail: item.detail,
            sort_text: Some(format!("{index:06}")),
            text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                range: replace_range,
                new_text: item.insert_text,
            })),
            ..CompletionItem::default()
        })
        .collect();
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

/// Compute `textDocument/hover` rendered as Markdown with the symbol's range.
pub(crate) fn hover(doc: &OpenDocument, position: Position, context: &LedgerContext) -> Option<Hover> {
    let offset = doc.line_map.position_to_utf16(&doc.text, position);
    let result = Document::new(&doc.text, doc.dialect).hover(offset, context)?;
    let markdown = match &result.content {
        HoverContent::Account(account) => render_account_hover(account),
        HoverContent::Commodity(commodity) => render_commodity_hover(commodity),
        HoverContent::Directive(directive) => render_builtin_hover("Directive", directive),
        HoverContent::Option(option) => render_builtin_hover("Option", option),
    };
    Some(Hover {
        contents: HoverContents::Markup(MarkupContent {
            kind: MarkupKind::Markdown,
            value: markdown,
        }),
        range: Some(doc.line_map.utf16_range_to_lsp(result.start, result.end)),
    })
}

fn render_account_hover(account: &AccountSymbol) -> String {
    let mut lines = Vec::new();
    match &account.alias {
        Some(alias) if !alias.is_empty() => lines.push(format!("**Account** `{}` ({alias})", account.name)),
        _ => lines.push(format!("**Account** `{}`", account.name)),
    }

    let status = match account.status {
        AccountStatus::Open => "Open",
        AccountStatus::Close => "Closed",
    };
    let mut lifecycle = format!("- Status: **{status}**");
    if let Some(open_date) = &account.open_date {
        lifecycle.push_str(&format!(" (opened `{open_date}`"));
        if let Some(close_date) = &account.close_date {
            lifecycle.push_str(&format!(", closed `{close_date}`"));
        }
        lifecycle.push(')');
    }
    lines.push(lifecycle);

    if !account.currencies.is_empty() {
        lines.push(format!("- Currencies: `{}`", account.currencies.join("`, `")));
    }

    if !account.balances.is_empty() {
        let formatted = account
            .balances
            .iter()
            .map(|amount| format!("`{} {}`", amount.number, amount.commodity))
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(format!("- Balances: {formatted}"));
    }

    lines.join("\n")
}

fn render_commodity_hover(commodity: &CommoditySymbol) -> String {
    let mut lines = vec![format!("**Commodity** `{}`", commodity.name)];
    if let Some(precision) = commodity.precision {
        lines.push(format!("- Precision: `{precision}`"));
    }
    if let Some(price) = &commodity.latest_price {
        lines.push(format!(
            "- Latest price: `1 {} = {} {}` (`{}`)",
            commodity.name, price.number, price.commodity, price.date
        ));
    }
    lines.join("\n")
}

fn render_builtin_hover(label: &str, builtin: &Builtin) -> String {
    format!("**{label}** `{}`\n\n```zhang\n{}\n```\n\n{}", builtin.name, builtin.syntax, builtin.description)
}

/// Compute `textDocument/definition` as an LSP [`GotoDefinitionResponse::Link`].
pub(crate) fn definition(
    doc: &OpenDocument, position: Position, context: &LedgerContext, workspace: &Workspace, target_line_range: impl Fn(&url::Url, u32) -> Option<Range>,
) -> Option<GotoDefinitionResponse> {
    let offset = doc.line_map.position_to_utf16(&doc.text, position);
    let def = Document::new(&doc.text, doc.dialect).definition(offset, context)?;
    let target_uri = workspace.resolve_ledger_file_to_uri(&def.file)?;
    let target_line = def.line.saturating_sub(1);
    let target_range = target_line_range(&target_uri, target_line).unwrap_or_else(|| Range::new(Position::new(target_line, 0), Position::new(target_line, 0)));
    let origin_selection_range = Some(doc.line_map.utf16_range_to_lsp(def.start, def.end));

    Some(GotoDefinitionResponse::Link(vec![LocationLink {
        origin_selection_range,
        target_uri,
        target_range,
        target_selection_range: target_range,
    }]))
}

/// Compute `textDocument/foldingRange` with 0-based line numbers.
pub(crate) fn folding_ranges(doc: &OpenDocument) -> Vec<FoldingRange> {
    Document::new(&doc.text, doc.dialect)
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

/// Compute `textDocument/documentSymbol` as a nested `DocumentSymbol[]` response.
pub(crate) fn document_symbols(doc: &OpenDocument) -> Vec<WireDocumentSymbol> {
    Document::new(&doc.text, doc.dialect)
        .document_symbols()
        .into_iter()
        .map(|sym| {
            let range = doc.line_map.utf16_range_to_lsp(sym.start, sym.end);
            let selection_range = doc.line_map.utf16_range_to_lsp(sym.start, sym.header_end.min(sym.end));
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
        .collect()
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
