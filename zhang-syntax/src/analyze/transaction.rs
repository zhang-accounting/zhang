//! Transaction, posting, cost, price, and arithmetic expression analysis.

use nom::character::complete::{char, one_of, space0};
use nom::combinator::opt;

use super::{Analyzer, ParsedBlock, ParsedCost, ParsedMetaLine, ParsedPosting, ParsedTransaction, ParsedTxnLine};
use crate::blocks::{Block, LogicalLine};
use crate::lex::{account_name_raw, commodity_name_raw, date_raw, indentation_width, meta_key, number_raw, transaction_flag_raw, Dialect};
use crate::tokens::TokenKind;

impl<'a> Analyzer<'a> {
    /// Analyze a transaction block (header + indented body lines) with line-level
    /// recovery so a half-typed posting never suppresses highlighting or creates
    /// cascading errors on subsequent postings or transactions.
    pub(crate) fn parse_transaction(&mut self, block: &Block<'a>, date_slice: &'a str, after_date: &'a str) -> ParsedBlock<'a> {
        let mut rest = after_date;
        let mut has_error = false;

        // Optional flag (`txn`, `*`, `!`, `#`, `&`, `?`, `%`, or ASCII uppercase).
        let flag = if let Ok((after_flag, flag_raw)) = transaction_flag_raw(rest) {
            // A transaction flag must be followed by EOL, whitespace, or comment (not
            // part of an account or bare word like `open`).
            let boundary = after_flag.is_empty() || after_flag.starts_with([' ', '\t']) || self.dialect.comment_prefix(after_flag).is_ok();
            if boundary {
                self.emit_slice(flag_raw, TokenKind::Flag);
                rest = after_flag;
                Some(flag_raw)
            } else {
                None
            }
        } else {
            None
        };

        // Zero, one, or two quoted strings (position-sensitive payee vs narration).
        let mut raw_strings: Vec<&'a str> = Vec::with_capacity(2);
        let mut string_token_indices: Vec<usize> = Vec::with_capacity(2);
        for idx_in_header in 0..2 {
            let need_space = flag.is_some() || idx_in_header > 0;
            let trimmed = rest.trim_start_matches([' ', '\t']);
            if (need_space && trimmed.len() == rest.len()) || !trimmed.starts_with('"') {
                break;
            }
            let idx = self.tokens.len();
            match self.parse_quoted(trimmed, TokenKind::Narration) {
                Ok((after_str, raw)) => {
                    raw_strings.push(raw);
                    string_token_indices.push(idx);
                    rest = after_str;
                }
                Err(()) => {
                    has_error = true;
                    break;
                }
            }
        }

        // Assign semantic Payee vs Narration:
        // - 2 strings: [Payee, Narration]
        // - 1 string + no flag: [Payee]
        // - 1 string + flag: [Narration]
        match (flag.is_some(), string_token_indices.len()) {
            (_, 2) => {
                self.tokens[string_token_indices[0]].kind = TokenKind::Payee;
                self.tokens[string_token_indices[1]].kind = TokenKind::Narration;
            }
            (false, 1) => {
                self.tokens[string_token_indices[0]].kind = TokenKind::Payee;
            }
            (true, 1) => {
                self.tokens[string_token_indices[0]].kind = TokenKind::Narration;
            }
            _ => {}
        }

        if flag.is_none() && raw_strings.is_empty() && !has_error {
            self.push_error_slice(after_date, "expected directive keyword, transaction flag, or payee string");
            has_error = true;
        }

        let (rest, tags_links) = self.parse_tags_and_links(rest);
        let head_comment = if !has_error {
            match self.parse_line_tail(rest) {
                Ok(c) => c,
                Err(()) => {
                    has_error = true;
                    None
                }
            }
        } else {
            self.try_inline_comment(rest)
        };

        if block.lines.len() < 2 {
            if !has_error {
                self.push_error_slice(block.lines[0].text, "transaction must have at least one indented posting or metadata line");
            }
            return ParsedBlock::Invalid;
        }

        let mut body = Vec::with_capacity(block.lines.len() - 1);
        for &line in &block.lines[1..] {
            match self.parse_transaction_line(line) {
                Some(parsed) => body.push(parsed),
                None => has_error = true,
            }
        }

        if has_error {
            return ParsedBlock::Invalid;
        }

        ParsedBlock::Transaction(ParsedTransaction {
            date: date_slice,
            flag,
            strings: raw_strings,
            tags_links,
            head_comment,
            head_eol: block.lines[0].eol,
            body,
        })
    }

    fn parse_transaction_line(&mut self, line: LogicalLine<'a>) -> Option<ParsedTxnLine<'a>> {
        if line.is_blank() {
            return Some(ParsedTxnLine::Blank { eol: line.eol });
        }

        let indent = line.indent();
        let indent_cols = indentation_width(indent);
        let content = &line.text[indent.len()..];

        // 1. Try posting BEFORE comment, matching zhang-core & beancount precedence:
        //    - `* Assets:Cash 10 USD` is a flagged posting in both dialects.
        //    - `# Assets:Cash 10 USD` is a flagged posting in beancount, but a comment in zhang.
        if self.looks_like_posting_start(content) {
            return self.parse_posting(content, indent_cols, line.eol).map(ParsedTxnLine::Posting);
        }

        // 2. Try indented comment line.
        if self.dialect.comment_prefix(content).is_ok() {
            let comment = content.trim_end_matches([' ', '\t']);
            self.emit_slice(comment, TokenKind::Comment);
            return Some(ParsedTxnLine::Comment {
                indent_cols,
                comment,
                eol: line.eol,
            });
        }

        // 3. Try metadata `key: value` line.
        if self.looks_like_meta_start(content) {
            match self.parse_key_value(content) {
                Ok((rest, key, value)) => match self.parse_line_tail(rest) {
                    Ok(comment) => {
                        return Some(ParsedTxnLine::Meta(ParsedMetaLine {
                            indent_cols,
                            key,
                            value,
                            comment,
                            eol: line.eol,
                        }));
                    }
                    Err(()) => return None,
                },
                Err(()) => return None,
            }
        }

        // 4. Malformed indented line inside transaction: diagnose clearly without
        //    corrupting sibling lines.
        if self.dialect == Dialect::Zhang && content.starts_with('*') {
            self.push_error_slice(content, "expected posting account after `*` flag (`*` is not a comment in zhang)");
        } else {
            self.push_error_slice(content, "expected posting, metadata (`key: value`), or comment");
        }
        None
    }

    /// Whether `content` begins with an account name or a dialect-valid posting flag
    /// followed by whitespace and an account name (or account root prefix).
    fn looks_like_posting_start(&self, content: &str) -> bool {
        if account_name_raw(content).is_ok() || starts_with_account_root_attempt(content) {
            return true;
        }
        let mut chars = content.chars();
        let Some(first) = chars.next() else {
            return false;
        };
        if !self.dialect.is_posting_flag_char(first) {
            return false;
        }
        let after_flag = chars.as_str();
        if !after_flag.starts_with([' ', '\t']) {
            return false;
        }
        let after_ws = after_flag.trim_start_matches([' ', '\t']);
        account_name_raw(after_ws).is_ok() || starts_with_account_root_attempt(after_ws)
    }

    fn looks_like_meta_start(&self, content: &str) -> bool {
        if content.starts_with('"') {
            return true;
        }
        if let Ok((after, _)) = meta_key(content) {
            let trimmed = after.trim_start_matches([' ', '\t']);
            return trimmed.starts_with(':');
        }
        false
    }

    fn parse_posting(&mut self, content: &'a str, indent_cols: usize, eol: &'a str) -> Option<ParsedPosting<'a>> {
        let mut rest = content;

        // Optional posting flag (`flag space+`).
        let mut flag = None;
        if account_name_raw(rest).is_err() && !starts_with_account_root_attempt(rest) {
            let mut chars = rest.chars();
            if let Some(ch) = chars.next() {
                if self.dialect.is_posting_flag_char(ch) {
                    let after_flag = chars.as_str();
                    if after_flag.starts_with([' ', '\t']) {
                        let flag_slice = &rest[..ch.len_utf8()];
                        self.emit_slice(flag_slice, TokenKind::Flag);
                        flag = Some(flag_slice);
                        rest = after_flag.trim_start_matches([' ', '\t']);
                    }
                }
            }
        }

        let Some((mut rest, account)) = self.parse_account(rest) else {
            self.push_error_slice(rest, "expected valid account name (e.g. `Assets:Cash`)");
            return None;
        };

        let mut amount = None;
        let mut cost = None;
        let mut price = None;

        // If anything follows `account` besides trailing whitespace or a comment, it must
        // be preceded by whitespace and parse as `[posting_amount] [posting_cost] [posting_price]`.
        let after_ws = rest.trim_start_matches([' ', '\t']);
        if !after_ws.is_empty() && self.dialect.comment_prefix(after_ws).is_err() {
            if after_ws.len() == rest.len() {
                self.push_error_slice(after_ws, "expected whitespace after account name");
                return None;
            }
            rest = after_ws;

            // Optional posting amount (`number_expr space* commodity`), unless starting with `{` or `@`.
            if !rest.starts_with('{') && !rest.starts_with('@') {
                let Ok((after_amt, num_raw, comm_raw)) = self.parse_posting_amount(rest) else {
                    return None;
                };
                amount = Some((num_raw, comm_raw));
                rest = after_amt.trim_start_matches([' ', '\t']);
            }

            // Optional cost spec (`{...}` or `{{...}}`).
            if rest.starts_with('{') {
                let Ok((after_cost, parsed_cost)) = self.parse_posting_cost(rest) else {
                    return None;
                };
                cost = Some(parsed_cost);
                rest = after_cost.trim_start_matches([' ', '\t']);
            }

            // Optional price annotation (`@ ...` or `@@ ...`).
            if rest.starts_with('@') {
                let Ok((after_price, parsed_price)) = self.parse_posting_price(rest) else {
                    return None;
                };
                price = Some(parsed_price);
                rest = after_price;
            }
        }

        let Ok(comment) = self.parse_line_tail(rest) else {
            return None;
        };

        Some(ParsedPosting {
            indent_cols,
            flag,
            account,
            amount,
            cost,
            price,
            comment,
            eol,
        })
    }

    /// Parse `number_expr space* commodity_name`, returning `(rest, raw_number_expr, raw_commodity)`.
    pub(crate) fn parse_posting_amount(&mut self, i: &'a str) -> Result<(&'a str, &'a str, &'a str), ()> {
        let (after_num, num_raw) = self.parse_number_expr(i)?;
        let after_ws = after_num.trim_start_matches([' ', '\t']);
        let Ok((rest, comm)) = commodity_name_raw(after_ws) else {
            let target = if after_ws.is_empty() { num_raw } else { after_ws };
            self.push_error_slice(target, "expected commodity after amount");
            return Err(());
        };
        self.emit_slice(comm, TokenKind::Commodity);
        Ok((rest, num_raw, comm))
    }

    /// Parse and tokenize `posting_cost`: `{ ... }` or `{{ ... }}`.
    fn parse_posting_cost(&mut self, i: &'a str) -> Result<(&'a str, ParsedCost), ()> {
        let (total, open_len) = if i.starts_with("{{") { (true, 2) } else { (false, 1) };
        self.emit_slice(&i[..open_len], TokenKind::Punctuation);
        let mut rest = i[open_len..].trim_start_matches([' ', '\t']);

        let close_tok = if total { "}}" } else { "}" };
        let mut components: Vec<String> = Vec::new();
        let mut has_amount = false;
        let mut has_compound = false;
        let mut leading_comma = false;

        if !rest.starts_with(close_tok) {
            if let Some(after_comma) = rest.strip_prefix(',') {
                // `{, "lot"}` is valid in zhang/beancount.
                self.emit_slice(&rest[..1], TokenKind::Punctuation);
                leading_comma = true;
                rest = after_comma.trim_start_matches([' ', '\t']);
            }
            if !rest.starts_with(close_tok) {
                loop {
                    let (after_comp, comp_text, is_amt, is_compound) = self.parse_cost_component(rest)?;
                    if is_amt {
                        if has_amount {
                            self.push_error_slice(&rest[..rest.len() - after_comp.len()], "duplicate cost amount in cost specification");
                            return Err(());
                        }
                        has_amount = true;
                    }
                    if is_compound {
                        has_compound = true;
                    }
                    components.push(comp_text);
                    rest = after_comp.trim_start_matches([' ', '\t']);
                    if let Some(after_comma) = rest.strip_prefix(',') {
                        self.emit_slice(&rest[..1], TokenKind::Punctuation);
                        rest = after_comma.trim_start_matches([' ', '\t']);
                    } else {
                        break;
                    }
                }
            }
        }

        if !rest.starts_with(close_tok) {
            self.push_error_slice(
                if rest.is_empty() { i } else { rest },
                format!("expected closing `{close_tok}` in cost specification"),
            );
            return Err(());
        }
        self.emit_slice(&rest[..close_tok.len()], TokenKind::Punctuation);
        let after_close = &rest[close_tok.len()..];

        if total && has_compound {
            self.push_error_slice(&i[..i.len() - after_close.len()], "compound cost `#` is not allowed inside `{{ ... }}`");
            return Err(());
        }

        Ok((
            after_close,
            ParsedCost {
                total,
                leading_comma,
                components,
            },
        ))
    }

    fn parse_cost_component(&mut self, i: &'a str) -> Result<(&'a str, String, bool, bool), ()> {
        // 1. Date (must come before number_expr, otherwise `2024-01-15` reads as subtraction).
        if let Ok((after_d, d)) = date_raw(self.dialect, i) {
            let boundary = after_d.is_empty() || after_d.starts_with([' ', '\t', ',', '}']);
            if boundary {
                self.emit_slice(d, TokenKind::Date);
                return Ok((after_d, d.to_owned(), false, false));
            }
        }
        // 2. Quoted label.
        if i.starts_with('"') {
            let (after_q, raw) = self.parse_quoted(i, TokenKind::String)?;
            return Ok((after_q, raw.to_owned(), false, false));
        }
        // 3. Merge-cost marker `*`.
        if let Some(after_star) = i.strip_prefix('*') {
            self.emit_slice(&i[..1], TokenKind::Operator);
            return Ok((after_star, "*".to_owned(), false, false));
        }
        // 4. Cost amount (`number_expr [# number_expr] commodity`).
        let (after_num, num) = self.parse_number_expr(i)?;
        let mut rest = after_num.trim_start_matches([' ', '\t']);
        let mut compound_total = None;
        if let Some(after_hash) = rest.strip_prefix('#') {
            self.emit_slice(&rest[..1], TokenKind::Operator);
            let total_start = after_hash.trim_start_matches([' ', '\t']);
            let (after_total, total_num) = self.parse_number_expr(total_start)?;
            compound_total = Some(total_num);
            rest = after_total.trim_start_matches([' ', '\t']);
        }
        let Ok((after_comm, comm)) = commodity_name_raw(rest) else {
            self.push_error_slice(if rest.is_empty() { num } else { rest }, "expected commodity in cost specification");
            return Err(());
        };
        self.emit_slice(comm, TokenKind::Commodity);
        let formatted = match compound_total {
            Some(total_num) => format!("{num} # {total_num} {comm}"),
            None => format!("{num} {comm}"),
        };
        Ok((after_comm, formatted, true, compound_total.is_some()))
    }

    fn parse_posting_price(&mut self, i: &'a str) -> Result<(&'a str, (&'a str, &'a str, &'a str)), ()> {
        let op_len = if i.starts_with("@@") { 2 } else { 1 };
        let op = &i[..op_len];
        self.emit_slice(op, TokenKind::Operator);
        let amt_start = i[op_len..].trim_start_matches([' ', '\t']);
        let (rest, num, comm) = self.parse_posting_amount(amt_start)?;
        Ok((rest, (op, num, comm)))
    }

    /// Parse and emit tokens for a `number_expr`, returning `(rest, raw_expr_slice)`.
    /// Also detects literal division by zero (e.g. `1 / 0`, `1 / 0.00`).
    pub(crate) fn parse_number_expr(&mut self, i: &'a str) -> Result<(&'a str, &'a str), ()> {
        let rest = self.parse_add_expr(i)?;
        let raw = &i[..i.len() - rest.len()];
        Ok((rest, raw))
    }

    fn parse_add_expr(&mut self, i: &'a str) -> Result<&'a str, ()> {
        let mut rest = self.parse_mul_expr(i)?;
        loop {
            let trimmed = rest.trim_start_matches([' ', '\t']);
            let Ok((after_op, _op)) = one_of::<&str, &str, nom::error::Error<&str>>("+-")(trimmed) else {
                break;
            };
            // Ensure binary `+`/`-` is actually followed by a valid rhs (don't swallow
            // stray tokens outside expression context, unless it's clearly a broken expr).
            self.emit_slice(&trimmed[..1], TokenKind::Operator);
            let rhs_start = after_op.trim_start_matches([' ', '\t']);
            rest = self.parse_mul_expr(rhs_start)?;
        }
        Ok(rest)
    }

    fn parse_mul_expr(&mut self, i: &'a str) -> Result<&'a str, ()> {
        let mut rest = self.parse_atom_expr(i)?;
        loop {
            let trimmed = rest.trim_start_matches([' ', '\t']);
            let Ok((after_op, op)) = one_of::<&str, &str, nom::error::Error<&str>>("*/")(trimmed) else {
                break;
            };
            self.emit_slice(&trimmed[..1], TokenKind::Operator);
            let rhs_start = after_op.trim_start_matches([' ', '\t']);
            let next = self.parse_atom_expr(rhs_start)?;
            if op == '/' {
                let rhs_raw = &rhs_start[..rhs_start.len() - next.len()];
                if is_literal_zero(rhs_raw) {
                    self.push_error_slice(rhs_raw, "division by zero");
                    return Err(());
                }
            }
            rest = next;
        }
        Ok(rest)
    }

    fn parse_atom_expr(&mut self, i: &'a str) -> Result<&'a str, ()> {
        let mut rest = i;
        if let Ok((after_minus, Some(_))) = opt(char::<&str, nom::error::Error<&str>>('-'))(rest) {
            self.emit_slice(&rest[..1], TokenKind::Operator);
            rest = after_minus.trim_start_matches([' ', '\t']);
        }

        if let Some(after_lparen) = rest.strip_prefix('(') {
            self.emit_slice(&rest[..1], TokenKind::Punctuation);
            let inner = after_lparen.trim_start_matches([' ', '\t']);
            let after_inner = self.parse_add_expr(inner)?;
            let close = after_inner.trim_start_matches([' ', '\t']);
            let Some(after_rparen) = close.strip_prefix(')') else {
                self.push_error_slice(if close.is_empty() { rest } else { close }, "expected closing `)` in arithmetic expression");
                return Err(());
            };
            self.emit_slice(&close[..1], TokenKind::Punctuation);
            return Ok(after_rparen);
        }

        if let Ok((after_num, num)) = number_raw(rest) {
            self.emit_slice(num, TokenKind::Number);
            return Ok(after_num);
        }

        let _ = space0::<&str, nom::error::Error<&str>>(rest);
        self.push_error_slice(if rest.is_empty() { i } else { rest }, "expected number or `(`");
        Err(())
    }
}

/// Whether `s` begins with one of the 5 account root keywords (`Assets`, `Liabilities`,
/// `Equity`, `Income`, `Expenses`) followed by `:`, whitespace, or EOL — used to give
/// a targeted account error on half-typed postings like `  Assets:`.
fn starts_with_account_root_attempt(s: &str) -> bool {
    for root in ["Assets", "Liabilities", "Equity", "Income", "Expenses"] {
        if let Some(after) = s.strip_prefix(root) {
            if after.is_empty() || after.starts_with([':', ' ', '\t']) {
                return true;
            }
        }
    }
    false
}

/// Whether a raw operand slice is a literal zero (e.g. `0`, `0.00`, `-0`, `(0)`).
fn is_literal_zero(raw: &str) -> bool {
    let trimmed = raw.trim().trim_start_matches('(').trim_end_matches(')').trim();
    let trimmed = trimmed.strip_prefix('-').unwrap_or(trimmed).trim();
    let mantissa = match trimmed.find(['e', 'E']) {
        Some(idx) => &trimmed[..idx],
        None => trimmed,
    };
    !mantissa.is_empty() && mantissa.bytes().any(|b| b == b'0') && mantissa.bytes().all(|b| matches!(b, b'0' | b'.' | b',' | b'_'))
}
