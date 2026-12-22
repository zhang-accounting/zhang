//! Directive parsing and highlighting for both zhang and beancount dialects.

use nom::character::complete::{char, space0};
use nom::combinator::recognize;

use super::{Analyzer, DirectivePart, ParsedBlock, ParsedDirective, ParsedMetaLine};
use crate::blocks::Block;
use crate::lex::{account_name_raw, booking_method_raw, commodity_name_raw, meta_key, unquote_string_raw, Dialect};
use crate::string::quoted_string_raw;
use crate::tokens::TokenKind;

impl<'a> Analyzer<'a> {
    /// Attempt to parse an undated top-level directive (`option`, `include`,
    /// `plugin`, `pushtag`, `poptag`, `pushmeta`, `popmeta`).
    pub(crate) fn try_undated_directive(&mut self, block: &Block<'a>) -> Option<ParsedBlock<'a>> {
        let head = block.lines[0];
        let text = head.text;
        let Ok((after_kw, kw)) = unquote_string_raw(text) else {
            return None;
        };
        match kw {
            "option" => Some(self.parse_option(block, kw, after_kw)),
            "include" => Some(self.parse_include(block, kw, after_kw)),
            "plugin" => Some(self.parse_plugin(block, kw, after_kw)),
            "pushtag" | "poptag" => Some(self.parse_push_pop_tag(block, kw, after_kw)),
            "pushmeta" => Some(self.parse_push_meta(block, kw, after_kw)),
            "popmeta" => Some(self.parse_pop_meta(block, kw, after_kw)),
            _ => None,
        }
    }

    /// Attempt to parse a dated directive (`open`, `close`, `balance`, `pad`,
    /// `note`, `document`, `price`, `event`, `query`, `commodity`, `custom`,
    /// `budget`, `budget-add`, `budget-transfer`, `budget-close`).
    pub(crate) fn try_dated_directive(&mut self, block: &Block<'a>, date_slice: &'a str, after_date: &'a str) -> Option<ParsedBlock<'a>> {
        let kw_len = after_date.bytes().take_while(|b| b.is_ascii_lowercase() || *b == b'-').count();
        if kw_len == 0 {
            return None;
        }
        let kw = &after_date[..kw_len];
        let rest = &after_date[kw_len..];
        if !rest.is_empty() && !rest.starts_with([' ', '\t']) {
            return None;
        }

        let is_budget_kw = matches!(kw, "budget" | "budget-add" | "budget-transfer" | "budget-close");
        let is_common_kw = matches!(
            kw,
            "open" | "close" | "note" | "balance" | "pad" | "document" | "price" | "event" | "query" | "commodity" | "custom"
        );
        if !is_common_kw && !is_budget_kw {
            return None;
        }

        self.emit_slice(kw, TokenKind::Directive);
        if is_budget_kw && self.dialect == Dialect::Beancount {
            self.push_error_slice(kw, format!("`{kw}` is only supported in zhang format; use `custom \"{kw}\"` in beancount"));
            return Some(ParsedBlock::Invalid);
        }

        let mut parts = vec![DirectivePart::Word(date_slice), DirectivePart::Word(kw)];
        let tail_res = match kw {
            "open" => self.parse_open_body(rest, &mut parts),
            "close" => self.parse_close_body(rest, &mut parts),
            "note" | "document" => self.parse_note_or_document_body(rest, &mut parts),
            "balance" => self.parse_balance_body(rest, &mut parts),
            "pad" => self.parse_pad_body(rest, &mut parts),
            "price" => self.parse_price_body(rest, &mut parts),
            "event" => self.parse_event_body(rest, &mut parts),
            "query" => self.parse_query_body(rest, &mut parts),
            "commodity" => self.parse_commodity_body(rest, &mut parts),
            "custom" => self.parse_custom_body(rest, &mut parts),
            "budget" => self.parse_budget_body(rest, &mut parts),
            "budget-add" => self.parse_budget_add_body(rest, &mut parts),
            "budget-transfer" => self.parse_budget_transfer_body(rest, &mut parts),
            "budget-close" => self.parse_budget_close_body(rest, &mut parts),
            _ => unreachable!(),
        };

        let Ok(after_body) = tail_res else {
            self.analyze_directive_metas(&block.lines[1..]);
            return Some(ParsedBlock::Invalid);
        };
        let Ok(head_comment) = self.parse_line_tail(after_body) else {
            self.analyze_directive_metas(&block.lines[1..]);
            return Some(ParsedBlock::Invalid);
        };

        let Some(metas) = self.analyze_directive_metas(&block.lines[1..]) else {
            return Some(ParsedBlock::Invalid);
        };

        Some(ParsedBlock::Directive(ParsedDirective {
            head_tokens: parts,
            head_comment,
            head_eol: block.lines[0].eol,
            metas,
        }))
    }

    fn parse_option(&mut self, block: &Block<'a>, kw: &'a str, rest: &'a str) -> ParsedBlock<'a> {
        self.emit_slice(kw, TokenKind::Directive);
        let Ok(rest) = self.require_space(rest, "expected option key") else {
            return ParsedBlock::Invalid;
        };
        let Ok((rest, key)) = self.parse_string(rest, TokenKind::String) else {
            return ParsedBlock::Invalid;
        };
        let Ok(rest) = self.require_space(rest, "expected option value") else {
            return ParsedBlock::Invalid;
        };
        let Ok((rest, val)) = self.parse_string(rest, TokenKind::String) else {
            return ParsedBlock::Invalid;
        };
        let Ok(head_comment) = self.parse_line_tail(rest) else {
            return ParsedBlock::Invalid;
        };
        ParsedBlock::Directive(ParsedDirective {
            head_tokens: vec![DirectivePart::Word(kw), DirectivePart::Word(key), DirectivePart::Word(val)],
            head_comment,
            head_eol: block.lines[0].eol,
            metas: Vec::new(),
        })
    }

    fn parse_include(&mut self, block: &Block<'a>, kw: &'a str, rest: &'a str) -> ParsedBlock<'a> {
        self.emit_slice(kw, TokenKind::Directive);
        let Ok(rest) = self.require_space(rest, "expected quoted include path") else {
            return ParsedBlock::Invalid;
        };
        let Ok((rest, path)) = self.parse_quoted(rest, TokenKind::String) else {
            return ParsedBlock::Invalid;
        };
        let Ok(head_comment) = self.parse_line_tail(rest) else {
            return ParsedBlock::Invalid;
        };
        ParsedBlock::Directive(ParsedDirective {
            head_tokens: vec![DirectivePart::Word(kw), DirectivePart::Word(path)],
            head_comment,
            head_eol: block.lines[0].eol,
            metas: Vec::new(),
        })
    }

    fn parse_plugin(&mut self, block: &Block<'a>, kw: &'a str, rest: &'a str) -> ParsedBlock<'a> {
        self.emit_slice(kw, TokenKind::Directive);
        let Ok(rest) = self.require_space(rest, "expected plugin module name") else {
            self.analyze_directive_metas(&block.lines[1..]);
            return ParsedBlock::Invalid;
        };
        let Ok((mut rest, module)) = self.parse_string(rest, TokenKind::String) else {
            self.analyze_directive_metas(&block.lines[1..]);
            return ParsedBlock::Invalid;
        };
        let mut parts = vec![DirectivePart::Word(kw), DirectivePart::Word(module)];
        while let Some(next_arg) = rest.strip_prefix([' ', '\t']).map(|s| s.trim_start_matches([' ', '\t'])) {
            if next_arg.is_empty() || self.dialect.comment_prefix(next_arg).is_ok() {
                break;
            }
            let Ok((after, val)) = self.parse_string(next_arg, TokenKind::String) else {
                self.analyze_directive_metas(&block.lines[1..]);
                return ParsedBlock::Invalid;
            };
            parts.push(DirectivePart::Word(val));
            rest = after;
        }
        let Ok(head_comment) = self.parse_line_tail(rest) else {
            self.analyze_directive_metas(&block.lines[1..]);
            return ParsedBlock::Invalid;
        };
        let Some(metas) = self.analyze_directive_metas(&block.lines[1..]) else {
            return ParsedBlock::Invalid;
        };
        ParsedBlock::Directive(ParsedDirective {
            head_tokens: parts,
            head_comment,
            head_eol: block.lines[0].eol,
            metas,
        })
    }

    fn parse_push_pop_tag(&mut self, block: &Block<'a>, kw: &'a str, rest: &'a str) -> ParsedBlock<'a> {
        self.emit_slice(kw, TokenKind::Directive);
        if self.dialect == Dialect::Zhang {
            self.push_error_slice(kw, format!("`{kw}` is only supported in beancount format"));
            return ParsedBlock::Invalid;
        }
        let Ok(rest) = self.require_space(rest, "expected `#tag`") else {
            return ParsedBlock::Invalid;
        };
        let tag_res = recognize(nom::sequence::pair(char::<&str, nom::error::Error<&str>>('#'), unquote_string_raw))(rest);
        let Ok((rest, tag_raw)) = tag_res else {
            self.push_error_slice(rest, "expected `#tag`");
            return ParsedBlock::Invalid;
        };
        self.emit_slice(tag_raw, TokenKind::Tag);
        let Ok(head_comment) = self.parse_line_tail(rest) else {
            return ParsedBlock::Invalid;
        };
        ParsedBlock::Directive(ParsedDirective {
            head_tokens: vec![DirectivePart::Word(kw), DirectivePart::Word(tag_raw)],
            head_comment,
            head_eol: block.lines[0].eol,
            metas: Vec::new(),
        })
    }

    fn parse_push_meta(&mut self, block: &Block<'a>, kw: &'a str, rest: &'a str) -> ParsedBlock<'a> {
        self.emit_slice(kw, TokenKind::Directive);
        if self.dialect == Dialect::Zhang {
            self.push_error_slice(kw, "`pushmeta` is only supported in beancount format");
            return ParsedBlock::Invalid;
        }
        let Ok(rest) = self.require_space(rest, "expected metadata key: value") else {
            return ParsedBlock::Invalid;
        };
        let Ok((rest, key, val)) = self.parse_key_value(rest) else {
            return ParsedBlock::Invalid;
        };
        let Ok(head_comment) = self.parse_line_tail(rest) else {
            return ParsedBlock::Invalid;
        };
        ParsedBlock::Directive(ParsedDirective {
            head_tokens: vec![DirectivePart::Word(kw), DirectivePart::ColonAfter(key), DirectivePart::Word(val)],
            head_comment,
            head_eol: block.lines[0].eol,
            metas: Vec::new(),
        })
    }

    fn parse_pop_meta(&mut self, block: &Block<'a>, kw: &'a str, rest: &'a str) -> ParsedBlock<'a> {
        self.emit_slice(kw, TokenKind::Directive);
        if self.dialect == Dialect::Zhang {
            self.push_error_slice(kw, "`popmeta` is only supported in beancount format");
            return ParsedBlock::Invalid;
        }
        let Ok(rest) = self.require_space(rest, "expected metadata key followed by `:`") else {
            return ParsedBlock::Invalid;
        };
        let Ok((rest, key)) = self.parse_string(rest, TokenKind::MetaKey) else {
            return ParsedBlock::Invalid;
        };
        let Ok(rest) = self.parse_colon(rest) else {
            return ParsedBlock::Invalid;
        };
        let Ok(head_comment) = self.parse_line_tail(rest) else {
            return ParsedBlock::Invalid;
        };
        ParsedBlock::Directive(ParsedDirective {
            head_tokens: vec![DirectivePart::Word(kw), DirectivePart::ColonAfter(key)],
            head_comment,
            head_eol: block.lines[0].eol,
            metas: Vec::new(),
        })
    }

    fn parse_open_body(&mut self, rest: &'a str, parts: &mut Vec<DirectivePart<'a>>) -> Result<&'a str, ()> {
        let rest = self.require_space(rest, "expected account name")?;
        let Some((mut rest, acct)) = self.parse_account(rest) else {
            self.push_error_slice(rest, "expected valid account name");
            return Err(());
        };
        parts.push(DirectivePart::Word(acct));

        // Optional comma-separated commodity list.
        if let Some(after_ws) = rest.strip_prefix([' ', '\t']).map(|s| s.trim_start_matches([' ', '\t'])) {
            if let Ok((mut after_c, first_c)) = commodity_name_raw(after_ws) {
                self.emit_slice(first_c, TokenKind::Commodity);
                parts.push(DirectivePart::Word(first_c));
                loop {
                    let ws = after_c.trim_start_matches([' ', '\t']);
                    let Some(after_comma) = ws.strip_prefix(',') else {
                        break;
                    };
                    self.emit_slice(&ws[..1], TokenKind::Punctuation);
                    let next_c = after_comma.trim_start_matches([' ', '\t']);
                    let Ok((after_next, comm)) = commodity_name_raw(next_c) else {
                        self.push_error_slice(next_c, "expected commodity after `,`");
                        return Err(());
                    };
                    self.emit_slice(comm, TokenKind::Commodity);
                    parts.push(DirectivePart::CommaItem(comm));
                    after_c = after_next;
                }
                rest = after_c;
            }
        }

        // Optional beancount booking method string (`"FIFO"`, `"LIFO"`, ...).
        if let Some(after_ws) = rest.strip_prefix([' ', '\t']).map(|s| s.trim_start_matches([' ', '\t'])) {
            if after_ws.starts_with('"') {
                if self.dialect == Dialect::Zhang {
                    self.push_error_slice(after_ws, "booking method on `open` is only supported in beancount format");
                    return Err(());
                }
                if let Ok((after_bm, bm)) = booking_method_raw(after_ws) {
                    let raw_bm = &after_ws[..after_ws.len() - after_bm.len()];
                    let _ = bm;
                    self.emit_slice(raw_bm, TokenKind::String);
                    parts.push(DirectivePart::Word(raw_bm));
                    rest = after_bm;
                } else {
                    self.push_error_slice(after_ws, "invalid booking method (expected STRICT, FIFO, LIFO, AVERAGE, AVERAGE_ONLY, or NONE)");
                    return Err(());
                }
            }
        }

        Ok(rest)
    }

    fn parse_close_body(&mut self, rest: &'a str, parts: &mut Vec<DirectivePart<'a>>) -> Result<&'a str, ()> {
        let rest = self.require_space(rest, "expected account name")?;
        let Some((rest, acct)) = self.parse_account(rest) else {
            self.push_error_slice(rest, "expected valid account name");
            return Err(());
        };
        parts.push(DirectivePart::Word(acct));
        Ok(rest)
    }

    fn parse_note_or_document_body(&mut self, rest: &'a str, parts: &mut Vec<DirectivePart<'a>>) -> Result<&'a str, ()> {
        let rest = self.require_space(rest, "expected account name")?;
        let Some((rest, acct)) = self.parse_account(rest) else {
            self.push_error_slice(rest, "expected valid account name");
            return Err(());
        };
        parts.push(DirectivePart::Word(acct));
        let rest = self.require_space(rest, "expected string argument")?;
        let (rest, text) = self.parse_string(rest, TokenKind::String)?;
        parts.push(DirectivePart::Word(text));
        let (rest, tags_links) = self.parse_tags_and_links(rest);
        for item in tags_links {
            parts.push(DirectivePart::Word(item));
        }
        Ok(rest)
    }

    fn parse_balance_body(&mut self, rest: &'a str, parts: &mut Vec<DirectivePart<'a>>) -> Result<&'a str, ()> {
        let rest = self.require_space(rest, "expected account name")?;
        let Some((rest, acct)) = self.parse_account(rest) else {
            self.push_error_slice(rest, "expected valid account name");
            return Err(());
        };
        parts.push(DirectivePart::Word(acct));
        let rest = self.require_space(rest, "expected balance amount")?;
        let (mut rest, amount_raw) = self.parse_number_expr(rest)?;
        parts.push(DirectivePart::Word(amount_raw));

        // Optional `~ tolerance`.
        if let Some(after_ws) = rest.strip_prefix([' ', '\t']).map(|s| s.trim_start_matches([' ', '\t'])) {
            if let Some(after_tilde) = after_ws.strip_prefix('~') {
                self.emit_slice(&after_ws[..1], TokenKind::Operator);
                parts.push(DirectivePart::Word(&after_ws[..1]));
                let tol_start = after_tilde.trim_start_matches([' ', '\t']);
                let (after_tol, tol_raw) = self.parse_number_expr(tol_start)?;
                parts.push(DirectivePart::Word(tol_raw));
                rest = after_tol;
            }
        }

        let rest = self.require_space(rest, "expected commodity after balance amount")?;
        let Ok((mut rest, comm)) = commodity_name_raw(rest) else {
            self.push_error_slice(rest, "expected commodity name");
            return Err(());
        };
        self.emit_slice(comm, TokenKind::Commodity);
        parts.push(DirectivePart::Word(comm));

        // Optional `with pad <account>` (zhang only).
        if let Some(after_ws) = rest.strip_prefix([' ', '\t']).map(|s| s.trim_start_matches([' ', '\t'])) {
            if let Some(after_with) = after_ws.strip_prefix("with") {
                if after_with.starts_with([' ', '\t']) {
                    if self.dialect == Dialect::Beancount {
                        self.push_error_slice(after_ws, "`with pad` is only supported in zhang format");
                        return Err(());
                    }
                    self.emit_slice(&after_ws[..4], TokenKind::Directive);
                    parts.push(DirectivePart::Word(&after_ws[..4]));
                    let pad_kw_area = after_with.trim_start_matches([' ', '\t']);
                    let Some(after_pad) = pad_kw_area.strip_prefix("pad") else {
                        self.push_error_slice(pad_kw_area, "expected `pad` after `with`");
                        return Err(());
                    };
                    self.emit_slice(&pad_kw_area[..3], TokenKind::Directive);
                    parts.push(DirectivePart::Word(&pad_kw_area[..3]));
                    let acct_start = self.require_space(after_pad, "expected pad account name")?;
                    let Some((after_acct, pad_acct)) = self.parse_account(acct_start) else {
                        self.push_error_slice(acct_start, "expected valid pad account name");
                        return Err(());
                    };
                    parts.push(DirectivePart::Word(pad_acct));
                    rest = after_acct;
                }
            }
        }

        Ok(rest)
    }

    fn parse_pad_body(&mut self, rest: &'a str, parts: &mut Vec<DirectivePart<'a>>) -> Result<&'a str, ()> {
        let rest = self.require_space(rest, "expected target account name")?;
        let Some((rest, acct)) = self.parse_account(rest) else {
            self.push_error_slice(rest, "expected valid account name");
            return Err(());
        };
        parts.push(DirectivePart::Word(acct));
        let rest = self.require_space(rest, "expected source pad account name")?;
        let Some((rest, pad)) = self.parse_account(rest) else {
            self.push_error_slice(rest, "expected valid pad account name");
            return Err(());
        };
        parts.push(DirectivePart::Word(pad));
        Ok(rest)
    }

    fn parse_price_body(&mut self, rest: &'a str, parts: &mut Vec<DirectivePart<'a>>) -> Result<&'a str, ()> {
        let rest = self.require_space(rest, "expected base commodity")?;
        let Ok((rest, base)) = commodity_name_raw(rest) else {
            self.push_error_slice(rest, "expected base commodity name");
            return Err(());
        };
        self.emit_slice(base, TokenKind::Commodity);
        parts.push(DirectivePart::Word(base));
        let rest = self.require_space(rest, "expected price amount")?;
        let (rest, num) = self.parse_number_expr(rest)?;
        parts.push(DirectivePart::Word(num));
        let rest = self.require_space(rest, "expected quote commodity")?;
        let Ok((rest, target)) = commodity_name_raw(rest) else {
            self.push_error_slice(rest, "expected quote commodity name");
            return Err(());
        };
        self.emit_slice(target, TokenKind::Commodity);
        parts.push(DirectivePart::Word(target));
        Ok(rest)
    }

    fn parse_event_body(&mut self, rest: &'a str, parts: &mut Vec<DirectivePart<'a>>) -> Result<&'a str, ()> {
        let rest = self.require_space(rest, "expected event type")?;
        let (rest, kind) = self.parse_string(rest, TokenKind::String)?;
        parts.push(DirectivePart::Word(kind));
        let rest = self.require_space(rest, "expected event description")?;
        let (rest, desc) = self.parse_string(rest, TokenKind::String)?;
        parts.push(DirectivePart::Word(desc));
        Ok(rest)
    }

    fn parse_query_body(&mut self, rest: &'a str, parts: &mut Vec<DirectivePart<'a>>) -> Result<&'a str, ()> {
        let rest = self.require_space(rest, "expected query name")?;
        let (rest, name) = self.parse_string(rest, TokenKind::String)?;
        parts.push(DirectivePart::Word(name));
        let rest = self.require_space(rest, "expected quoted query string")?;
        let (rest, query_str) = self.parse_quoted(rest, TokenKind::String)?;
        parts.push(DirectivePart::Word(query_str));
        Ok(rest)
    }

    fn parse_commodity_body(&mut self, rest: &'a str, parts: &mut Vec<DirectivePart<'a>>) -> Result<&'a str, ()> {
        let rest = self.require_space(rest, "expected commodity name")?;
        let Ok((rest, comm)) = commodity_name_raw(rest) else {
            self.push_error_slice(rest, "expected valid commodity name");
            return Err(());
        };
        self.emit_slice(comm, TokenKind::Commodity);
        parts.push(DirectivePart::Word(comm));
        Ok(rest)
    }

    fn parse_custom_body(&mut self, rest: &'a str, parts: &mut Vec<DirectivePart<'a>>) -> Result<&'a str, ()> {
        let rest = self.require_space(rest, "expected custom directive type")?;
        let (mut rest, custom_type) = self.parse_string(rest, TokenKind::String)?;
        parts.push(DirectivePart::Word(custom_type));

        // Beancount supports `custom "budget-add" "Food" 1000 CNY` (including arithmetic
        // expressions like `(100 + 50) CNY`). Try budget-specific forms first in beancount.
        if self.dialect == Dialect::Beancount {
            let plain_type = custom_type.trim_matches('"');
            if matches!(plain_type, "budget" | "budget-add" | "budget-transfer" | "budget-close") {
                let cp = self.token_checkpoint();
                let parts_cp = parts.len();
                let diag_cp = self.diagnostics.len();
                if let Ok(after_budget) = self.try_beancount_custom_budget(plain_type, rest, parts) {
                    let rem = after_budget.trim_start_matches([' ', '\t']);
                    if rem.is_empty() || self.dialect.comment_prefix(rem).is_ok() {
                        return Ok(after_budget);
                    }
                }
                // Roll back and fall through to generic `custom` values (e.g., Fava custom budget).
                self.rollback_tokens(cp);
                parts.truncate(parts_cp);
                self.diagnostics.truncate(diag_cp);
            }
        }

        let mut value_count = 0usize;
        while let Some(next_val) = rest.strip_prefix([' ', '\t']).map(|s| s.trim_start_matches([' ', '\t'])) {
            if next_val.is_empty() || self.dialect.comment_prefix(next_val).is_ok() {
                break;
            }
            if let Ok((after_acct, acct)) = account_name_raw(next_val) {
                self.emit_account(acct);
                parts.push(DirectivePart::Word(acct));
                rest = after_acct;
            } else {
                let (after_str, val) = self.parse_string(next_val, TokenKind::String)?;
                parts.push(DirectivePart::Word(val));
                rest = after_str;
            }
            value_count += 1;
        }
        if value_count == 0 {
            self.push_error_slice(
                if rest.is_empty() { custom_type } else { rest },
                "expected at least one value in `custom` directive",
            );
            return Err(());
        }
        Ok(rest)
    }

    fn try_beancount_custom_budget(&mut self, kind: &str, rest: &'a str, parts: &mut Vec<DirectivePart<'a>>) -> Result<&'a str, ()> {
        let rest = self.require_space(rest, "expected budget name")?;
        let (rest, name) = self.parse_string(rest, TokenKind::String)?;
        parts.push(DirectivePart::Word(name));
        match kind {
            "budget" => {
                let rest = self.require_space(rest, "expected budget commodity")?;
                if rest.starts_with('"') {
                    let (after, raw) = self.parse_quoted(rest, TokenKind::Commodity)?;
                    let inner = &raw[1..raw.len() - 1];
                    if matches!(commodity_name_raw(inner), Ok(("", _))) {
                        parts.push(DirectivePart::Word(raw));
                        Ok(after)
                    } else {
                        Err(())
                    }
                } else if let Ok((after, comm)) = commodity_name_raw(rest) {
                    self.emit_slice(comm, TokenKind::Commodity);
                    parts.push(DirectivePart::Word(comm));
                    Ok(after)
                } else {
                    Err(())
                }
            }
            "budget-add" => {
                let rest = self.require_space(rest, "expected amount")?;
                let (rest, num, comm) = self.parse_posting_amount(rest)?;
                parts.push(DirectivePart::Word(num));
                parts.push(DirectivePart::Word(comm));
                Ok(rest)
            }
            "budget-transfer" => {
                let rest = self.require_space(rest, "expected target budget name")?;
                let (rest, to) = self.parse_string(rest, TokenKind::String)?;
                parts.push(DirectivePart::Word(to));
                let rest = self.require_space(rest, "expected amount")?;
                let (rest, num, comm) = self.parse_posting_amount(rest)?;
                parts.push(DirectivePart::Word(num));
                parts.push(DirectivePart::Word(comm));
                Ok(rest)
            }
            "budget-close" => Ok(rest),
            _ => Err(()),
        }
    }

    fn parse_budget_body(&mut self, rest: &'a str, parts: &mut Vec<DirectivePart<'a>>) -> Result<&'a str, ()> {
        let rest = self.require_space(rest, "expected budget name")?;
        let Ok((rest, name)) = unquote_string_raw(rest) else {
            self.push_error_slice(rest, "expected budget name");
            return Err(());
        };
        self.emit_slice(name, TokenKind::String);
        parts.push(DirectivePart::Word(name));
        let rest = self.require_space(rest, "expected commodity name")?;
        let Ok((rest, comm)) = commodity_name_raw(rest) else {
            self.push_error_slice(rest, "expected commodity name");
            return Err(());
        };
        self.emit_slice(comm, TokenKind::Commodity);
        parts.push(DirectivePart::Word(comm));
        Ok(rest)
    }

    fn parse_budget_add_body(&mut self, rest: &'a str, parts: &mut Vec<DirectivePart<'a>>) -> Result<&'a str, ()> {
        let rest = self.require_space(rest, "expected budget name")?;
        let Ok((rest, name)) = unquote_string_raw(rest) else {
            self.push_error_slice(rest, "expected budget name");
            return Err(());
        };
        self.emit_slice(name, TokenKind::String);
        parts.push(DirectivePart::Word(name));
        let rest = self.require_space(rest, "expected budget amount")?;
        let (rest, num, comm) = self.parse_posting_amount(rest)?;
        parts.push(DirectivePart::Word(num));
        parts.push(DirectivePart::Word(comm));
        Ok(rest)
    }

    fn parse_budget_transfer_body(&mut self, rest: &'a str, parts: &mut Vec<DirectivePart<'a>>) -> Result<&'a str, ()> {
        let rest = self.require_space(rest, "expected source budget name")?;
        let Ok((rest, from)) = unquote_string_raw(rest) else {
            self.push_error_slice(rest, "expected source budget name");
            return Err(());
        };
        self.emit_slice(from, TokenKind::String);
        parts.push(DirectivePart::Word(from));
        let rest = self.require_space(rest, "expected target budget name")?;
        let Ok((rest, to)) = unquote_string_raw(rest) else {
            self.push_error_slice(rest, "expected target budget name");
            return Err(());
        };
        self.emit_slice(to, TokenKind::String);
        parts.push(DirectivePart::Word(to));
        let rest = self.require_space(rest, "expected transfer amount")?;
        let (rest, num, comm) = self.parse_posting_amount(rest)?;
        parts.push(DirectivePart::Word(num));
        parts.push(DirectivePart::Word(comm));
        Ok(rest)
    }

    fn parse_budget_close_body(&mut self, rest: &'a str, parts: &mut Vec<DirectivePart<'a>>) -> Result<&'a str, ()> {
        let rest = self.require_space(rest, "expected budget name")?;
        let Ok((rest, name)) = unquote_string_raw(rest) else {
            self.push_error_slice(rest, "expected budget name");
            return Err(());
        };
        self.emit_slice(name, TokenKind::String);
        parts.push(DirectivePart::Word(name));
        Ok(rest)
    }

    /// Analyze indented `key: value` metadata lines attached to a metable directive.
    /// Returns `None` if any metadata line had a syntax error (while still analyzing
    /// every remaining metadata line for recovery).
    pub(crate) fn analyze_directive_metas(&mut self, lines: &[crate::blocks::LogicalLine<'a>]) -> Option<Vec<ParsedMetaLine<'a>>> {
        let mut metas = Vec::with_capacity(lines.len());
        let mut ok = true;
        for line in lines {
            let indent = line.indent();
            let content = &line.text[indent.len()..];
            match self.parse_key_value(content) {
                Ok((rest, key, value)) => match self.parse_line_tail(rest) {
                    Ok(comment) => metas.push(ParsedMetaLine {
                        indent_cols: crate::lex::indentation_width(indent),
                        key,
                        value,
                        comment,
                        eol: line.eol,
                    }),
                    Err(()) => ok = false,
                },
                Err(()) => ok = false,
            }
        }
        ok.then_some(metas)
    }

    /// Parse `(meta_key | quote_string) space* ":" space* meta_value`.
    pub(crate) fn parse_key_value(&mut self, i: &'a str) -> Result<(&'a str, &'a str, &'a str), ()> {
        let (after_key, key_raw) = if i.starts_with('"') {
            self.parse_quoted(i, TokenKind::MetaKey)?
        } else if let Ok((after, k)) = meta_key(i) {
            self.emit_slice(k, TokenKind::MetaKey);
            (after, k)
        } else {
            self.push_error_slice(i, "expected metadata key");
            return Err(());
        };

        let after_colon = self.parse_colon(after_key)?;
        let val_start = after_colon.trim_start_matches([' ', '\t']);
        if val_start.is_empty() {
            self.push_error_slice(key_raw, "expected metadata value after `:`");
            return Err(());
        }

        let (rest, val_raw) = self.parse_meta_value(val_start)?;
        Ok((rest, key_raw, val_raw))
    }

    fn parse_meta_value(&mut self, i: &'a str) -> Result<(&'a str, &'a str), ()> {
        if i.starts_with('"') {
            return self.parse_quoted(i, TokenKind::String);
        }

        // Bare metadata value: account, posting_amount, number_expr (when followed by
        // EOF / whitespace / `;`), or bare word (`unquote_string_raw`).
        let is_bare_end = |s: &str| s.is_empty() || s.starts_with([' ', '\t', '\r', '\n', ';']);

        if let Ok((after, acct)) = account_name_raw(i) {
            if is_bare_end(after) {
                self.emit_account(acct);
                return Ok((after, acct));
            }
        }

        // Speculatively try posting_amount (`10 USD`), then number_expr (`1,000`, `(1+2)*3`).
        let cp = self.token_checkpoint();
        let diag_cp = self.diagnostics.len();
        if let Ok((after, num, comm)) = self.parse_posting_amount(i) {
            if is_bare_end(after) {
                let raw = &i[..i.len() - after.len()];
                let _ = (num, comm);
                return Ok((after, raw));
            }
        }
        self.rollback_tokens(cp);
        self.diagnostics.truncate(diag_cp);

        if let Ok((after, num_raw)) = self.parse_number_expr(i) {
            if is_bare_end(after) {
                return Ok((after, num_raw));
            }
        }
        self.rollback_tokens(cp);
        self.diagnostics.truncate(diag_cp);

        // If the value contains a division-by-zero error inside an expression that ends cleanly,
        // re-run to keep that diagnostic; otherwise read as bare word.
        if let Ok((after, word)) = unquote_string_raw(i) {
            self.emit_slice(word, TokenKind::String);
            return Ok((after, word));
        }

        // Check if it was a malformed quoted string.
        if quoted_string_raw(i).is_err() {
            self.push_error_slice(i, "expected metadata value");
        }
        let _ = space0::<&str, nom::error::Error<&str>>(i);
        Err(())
    }
}
