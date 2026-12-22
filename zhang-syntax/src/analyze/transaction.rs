//! Transaction, posting, cost, price, and arithmetic expression analysis.

use nom::character::complete::{char, one_of};
use nom::combinator::opt;

use super::{Analyzer, ParsedBlock, ParsedCost, ParsedMetaLine, ParsedPosting, ParsedTransaction, ParsedTxnLine, Reported};
use crate::blocks::{Block, LogicalLine};
use crate::lex::{account_name_raw, commodity_name_raw, date_raw, indentation_width, meta_key, number_raw, transaction_flag_raw, Dialect};
use crate::tokens::TokenKind;

/// Maximum parenthesized nesting depth in arithmetic expressions to prevent stack overflow.
const MAX_EXPR_DEPTH: usize = 64;

impl<'a> Analyzer<'a> {
    /// Analyze a transaction block (header + indented body lines) with line-level
    /// recovery so a half-typed posting never suppresses highlighting or creates
    /// cascading errors on subsequent postings or transactions.
    pub(crate) fn parse_transaction(&mut self, block: &Block<'a>, date_slice: &'a str, after_date: &'a str) -> ParsedBlock<'a> {
        let (flag, raw_strings, rest, mut has_error) = self.parse_transaction_header_fields(after_date);

        let (rest, tags_links) = self.parse_tags_and_links(rest);
        let head_comment = if !has_error {
            match self.parse_line_tail(rest) {
                Ok(c) => c,
                Err(Reported) => {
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

        let (body, body_ok) = self.analyze_transaction_body(&block.lines[1..]);
        if has_error || !body_ok {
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

    fn parse_transaction_header_fields(&mut self, after_date: &'a str) -> (Option<&'a str>, Vec<&'a str>, &'a str, bool) {
        let mut rest = after_date;
        let mut has_error = false;

        let flag = if let Ok((after_flag, flag_raw)) = transaction_flag_raw(rest) {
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
                Err(Reported) => {
                    has_error = true;
                    break;
                }
            }
        }

        match (flag.is_some(), string_token_indices.len()) {
            (_, 2) => {
                self.tokens[string_token_indices[0]].kind = TokenKind::Payee;
                self.tokens[string_token_indices[1]].kind = TokenKind::Narration;
            }
            (false, 1) => self.tokens[string_token_indices[0]].kind = TokenKind::Payee,
            (true, 1) => self.tokens[string_token_indices[0]].kind = TokenKind::Narration,
            _ => {}
        }

        if flag.is_none() && raw_strings.is_empty() && !has_error {
            self.push_error_slice(after_date, "expected directive keyword, transaction flag, or payee string");
            has_error = true;
        }

        (flag, raw_strings, rest, has_error)
    }

    /// Analyze every indented body line of a transaction block independently,
    /// returning `(parsed_lines, all_valid)`.
    pub(crate) fn analyze_transaction_body(&mut self, lines: &[LogicalLine<'a>]) -> (Vec<ParsedTxnLine<'a>>, bool) {
        let mut body = Vec::with_capacity(lines.len());
        let mut all_ok = true;
        for &line in lines {
            match self.parse_transaction_line(line) {
                Some(parsed) => body.push(parsed),
                None => all_ok = false,
            }
        }
        (body, all_ok)
    }

    fn parse_transaction_line(&mut self, line: LogicalLine<'a>) -> Option<ParsedTxnLine<'a>> {
        if line.is_blank() {
            return Some(ParsedTxnLine::Blank { eol: line.eol });
        }

        let indent = line.indent();
        let indent_cols = indentation_width(indent);
        let content = &line.text[indent.len()..];

        // Match backend precedence exactly:
        // 1. A real posting (valid account name, or dialect-valid posting flag + space + valid account name).
        if self.starts_with_valid_posting(content) {
            return self.parse_posting(content, indent_cols, line.eol).map(ParsedTxnLine::Posting);
        }

        // 2. Metadata (`key: value`), e.g. `Income: 5` where `Income:` is not an account.
        if self.looks_like_meta_with_value(content) {
            return match self.parse_key_value(content) {
                Ok((rest, key, value)) => match self.parse_line_tail(rest) {
                    Ok(comment) => Some(ParsedTxnLine::Meta(ParsedMetaLine {
                        indent_cols,
                        key,
                        value,
                        comment,
                        eol: line.eol,
                    })),
                    Err(Reported) => None,
                },
                Err(Reported) => None,
            };
        }

        // 3. Indented comment line (including beancount `# Expenses for lunch` and `* Income tax refund`).
        if self.dialect.comment_prefix(content).is_ok() {
            let comment = content.trim_end_matches([' ', '\t']);
            self.emit_slice(comment, TokenKind::Comment);
            return Some(ParsedTxnLine::Comment {
                indent_cols,
                comment,
                eol: line.eol,
            });
        }

        // 4. Targeted diagnostics for half-typed postings, metadata, or stray lines.
        self.diagnose_invalid_transaction_line(content);
        None
    }

    fn starts_with_valid_posting(&self, content: &str) -> bool {
        if account_name_raw(content).is_ok() {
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
        after_flag.starts_with([' ', '\t']) && account_name_raw(after_flag.trim_start_matches([' ', '\t'])).is_ok()
    }

    fn looks_like_meta_with_value(&self, content: &str) -> bool {
        if content.starts_with('"') {
            return true;
        }
        let Ok((after, key)) = meta_key(content) else {
            return false;
        };
        let trimmed = after.trim_start_matches([' ', '\t']);
        let Some(after_colon) = trimmed.strip_prefix(':') else {
            return false;
        };
        // A bare account root followed only by `:` (`Assets:`) is a half-typed posting,
        // whereas `Income: 5` has a value after `:` and is valid metadata.
        !(is_account_root(key) && after_colon.trim_start_matches([' ', '\t']).is_empty())
    }

    fn diagnose_invalid_transaction_line(&mut self, content: &'a str) {
        if starts_with_account_root_attempt(content) {
            self.push_error_slice(content, "expected valid account name (e.g. `Assets:Cash`)");
        } else if self.dialect == Dialect::Zhang && content.starts_with('*') {
            self.push_error_slice(content, "expected posting account after `*` flag (`*` is not a comment in zhang)");
        } else if let Ok((after, _)) = meta_key(content) {
            if after.trim_start_matches([' ', '\t']).starts_with(':') {
                let _ = self.parse_key_value(content);
            } else {
                self.push_error_slice(content, "expected posting, metadata (`key: value`), or comment");
            }
        } else {
            self.push_error_slice(content, "expected posting, metadata (`key: value`), or comment");
        }
    }

    fn parse_posting(&mut self, content: &'a str, indent_cols: usize, eol: &'a str) -> Option<ParsedPosting<'a>> {
        let (rest, flag) = self.consume_posting_flag(content);
        let Some((rest, account)) = self.parse_account(rest) else {
            self.push_error_slice(rest, "expected valid account name (e.g. `Assets:Cash`)");
            return None;
        };

        let Ok((rest, amount, cost, price)) = self.parse_posting_unit(rest) else {
            return None;
        };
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

    fn consume_posting_flag(&mut self, content: &'a str) -> (&'a str, Option<&'a str>) {
        if account_name_raw(content).is_ok() {
            return (content, None);
        }
        let mut chars = content.chars();
        if let Some(ch) = chars.next() {
            if self.dialect.is_posting_flag_char(ch) {
                let after_flag = chars.as_str();
                if after_flag.starts_with([' ', '\t']) {
                    let flag_slice = &content[..ch.len_utf8()];
                    self.emit_slice(flag_slice, TokenKind::Flag);
                    return (after_flag.trim_start_matches([' ', '\t']), Some(flag_slice));
                }
            }
        }
        (content, None)
    }

    #[allow(clippy::type_complexity)] // Internal parsed tuple of (rest, amount, cost, price).
    fn parse_posting_unit(
        &mut self, mut rest: &'a str,
    ) -> Result<(&'a str, Option<(&'a str, &'a str)>, Option<ParsedCost>, Option<(&'a str, &'a str, &'a str)>), Reported> {
        let mut amount = None;
        let mut cost = None;
        let mut price = None;

        let after_ws = rest.trim_start_matches([' ', '\t']);
        if !after_ws.is_empty() && self.dialect.comment_prefix(after_ws).is_err() {
            if after_ws.len() == rest.len() {
                self.push_error_slice(after_ws, "expected whitespace after account name");
                return Err(Reported);
            }
            rest = after_ws;

            if !rest.starts_with('{') && !rest.starts_with('@') {
                let (after_amt, num_raw, comm_raw) = self.parse_posting_amount(rest)?;
                amount = Some((num_raw, comm_raw));
                rest = after_amt.trim_start_matches([' ', '\t']);
            }

            if rest.starts_with('{') {
                let (after_cost, parsed_cost) = self.parse_posting_cost(rest)?;
                cost = Some(parsed_cost);
                rest = after_cost.trim_start_matches([' ', '\t']);
            }

            if rest.starts_with('@') {
                let (after_price, parsed_price) = self.parse_posting_price(rest)?;
                price = Some(parsed_price);
                rest = after_price;
            }
        }

        Ok((rest, amount, cost, price))
    }

    /// Parse `number_expr space* commodity_name`, returning `(rest, raw_number_expr, raw_commodity)`.
    pub(crate) fn parse_posting_amount(&mut self, i: &'a str) -> Result<(&'a str, &'a str, &'a str), Reported> {
        let (after_num, num_raw) = self.parse_number_expr(i)?;
        let after_ws = after_num.trim_start_matches([' ', '\t']);
        let Ok((rest, comm)) = commodity_name_raw(after_ws) else {
            let target = if after_ws.is_empty() { num_raw } else { after_ws };
            self.push_error_slice(target, "expected commodity after amount");
            return Err(Reported);
        };
        self.emit_slice(comm, TokenKind::Commodity);
        Ok((rest, num_raw, comm))
    }

    /// Parse and tokenize `posting_cost`: `{ ... }` or `{{ ... }}`.
    fn parse_posting_cost(&mut self, i: &'a str) -> Result<(&'a str, ParsedCost), Reported> {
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
                // `{, "lot"}` is valid, but `{,}` with no following component is rejected by the backend.
                let comma_slice = &rest[..1];
                self.emit_slice(comma_slice, TokenKind::Punctuation);
                leading_comma = true;
                rest = after_comma.trim_start_matches([' ', '\t']);
                if rest.starts_with(close_tok) {
                    self.push_error_slice(comma_slice, "expected cost component after `,`");
                    return Err(Reported);
                }
            }
            loop {
                let (after_comp, comp_text, is_amt, is_compound) = self.parse_cost_component(rest)?;
                if is_amt {
                    if has_amount {
                        self.push_error_slice(&rest[..rest.len() - after_comp.len()], "duplicate cost amount in cost specification");
                        return Err(Reported);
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

        if !rest.starts_with(close_tok) {
            self.push_error_slice(
                if rest.is_empty() { i } else { rest },
                format!("expected closing `{close_tok}` in cost specification"),
            );
            return Err(Reported);
        }
        self.emit_slice(&rest[..close_tok.len()], TokenKind::Punctuation);
        let after_close = &rest[close_tok.len()..];

        if total && has_compound {
            self.push_error_slice(&i[..i.len() - after_close.len()], "compound cost `#` is not allowed inside `{{ ... }}`");
            return Err(Reported);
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

    fn parse_cost_component(&mut self, i: &'a str) -> Result<(&'a str, String, bool, bool), Reported> {
        if let Ok((after_d, d)) = date_raw(self.dialect, i) {
            let boundary = after_d.is_empty() || after_d.starts_with([' ', '\t', ',', '}']);
            if boundary {
                self.emit_slice(d, TokenKind::Date);
                return Ok((after_d, d.to_owned(), false, false));
            }
        }
        if i.starts_with('"') {
            let (after_q, raw) = self.parse_quoted(i, TokenKind::String)?;
            return Ok((after_q, raw.to_owned(), false, false));
        }
        if let Some(after_star) = i.strip_prefix('*') {
            self.emit_slice(&i[..1], TokenKind::Operator);
            return Ok((after_star, "*".to_owned(), false, false));
        }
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
            return Err(Reported);
        };
        self.emit_slice(comm, TokenKind::Commodity);
        let formatted = match compound_total {
            Some(total_num) => format!("{num} # {total_num} {comm}"),
            None => format!("{num} {comm}"),
        };
        Ok((after_comm, formatted, true, compound_total.is_some()))
    }

    fn parse_posting_price(&mut self, i: &'a str) -> Result<(&'a str, (&'a str, &'a str, &'a str)), Reported> {
        let op_len = if i.starts_with("@@") { 2 } else { 1 };
        let op = &i[..op_len];
        self.emit_slice(op, TokenKind::Operator);
        let amt_start = i[op_len..].trim_start_matches([' ', '\t']);
        let (rest, num, comm) = self.parse_posting_amount(amt_start)?;
        Ok((rest, (op, num, comm)))
    }

    /// Parse and emit tokens for a `number_expr`, returning `(rest, raw_expr_slice)`.
    /// Detects literal division by zero and guards against excessive nesting depth.
    pub(crate) fn parse_number_expr(&mut self, i: &'a str) -> Result<(&'a str, &'a str), Reported> {
        let rest = self.parse_add_expr(i, 0)?;
        let raw = &i[..i.len() - rest.len()];
        Ok((rest, raw))
    }

    fn parse_add_expr(&mut self, i: &'a str, depth: usize) -> Result<&'a str, Reported> {
        let mut rest = self.parse_mul_expr(i, depth)?;
        loop {
            let trimmed = rest.trim_start_matches([' ', '\t']);
            let Ok((after_op, _)) = one_of::<&str, &str, nom::error::Error<&str>>("+-")(trimmed) else {
                break;
            };
            self.emit_slice(&trimmed[..1], TokenKind::Operator);
            let rhs_start = after_op.trim_start_matches([' ', '\t']);
            rest = self.parse_mul_expr(rhs_start, depth)?;
        }
        Ok(rest)
    }

    fn parse_mul_expr(&mut self, i: &'a str, depth: usize) -> Result<&'a str, Reported> {
        let mut rest = self.parse_atom_expr(i, depth)?;
        loop {
            let trimmed = rest.trim_start_matches([' ', '\t']);
            let Ok((after_op, op)) = one_of::<&str, &str, nom::error::Error<&str>>("*/")(trimmed) else {
                break;
            };
            self.emit_slice(&trimmed[..1], TokenKind::Operator);
            let rhs_start = after_op.trim_start_matches([' ', '\t']);
            let next = self.parse_atom_expr(rhs_start, depth)?;
            if op == '/' {
                let rhs_raw = &rhs_start[..rhs_start.len() - next.len()];
                if is_literal_zero(rhs_raw) {
                    self.push_error_slice(rhs_raw, "division by zero");
                    return Err(Reported);
                }
            }
            rest = next;
        }
        Ok(rest)
    }

    fn parse_atom_expr(&mut self, i: &'a str, depth: usize) -> Result<&'a str, Reported> {
        let mut rest = i;
        if let Ok((after_minus, Some(_))) = opt(char::<&str, nom::error::Error<&str>>('-'))(rest) {
            self.emit_slice(&rest[..1], TokenKind::Operator);
            rest = after_minus.trim_start_matches([' ', '\t']);
        }

        if let Some(after_lparen) = rest.strip_prefix('(') {
            if depth >= MAX_EXPR_DEPTH {
                self.push_error_slice(&rest[..1], "arithmetic expression nesting limit exceeded");
                return Err(Reported);
            }
            self.emit_slice(&rest[..1], TokenKind::Punctuation);
            let inner = after_lparen.trim_start_matches([' ', '\t']);
            let after_inner = self.parse_add_expr(inner, depth + 1)?;
            let close = after_inner.trim_start_matches([' ', '\t']);
            let Some(after_rparen) = close.strip_prefix(')') else {
                self.push_error_slice(if close.is_empty() { rest } else { close }, "expected closing `)` in arithmetic expression");
                return Err(Reported);
            };
            self.emit_slice(&close[..1], TokenKind::Punctuation);
            return Ok(after_rparen);
        }

        if let Ok((after_num, num)) = number_raw(rest) {
            self.emit_slice(num, TokenKind::Number);
            return Ok(after_num);
        }

        self.push_error_slice(if rest.is_empty() { i } else { rest }, "expected number or `(`");
        Err(Reported)
    }
}

fn is_account_root(word: &str) -> bool {
    matches!(word, "Assets" | "Liabilities" | "Equity" | "Income" | "Expenses")
}

/// Whether `s` begins with one of the 5 account root keywords followed by `:`,
/// whitespace, or EOL — used only for targeted diagnostics after valid posting,
/// metadata, and comment checks have failed.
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
