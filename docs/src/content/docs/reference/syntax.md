---
title: Ledger Syntax
description: File-level syntax of Zhang and Beancount ledgers—encoding, dialects, comments, dates, strings, numbers, indentation, identifiers, and a directive quick index.
---

This page documents the lexical and file-level syntax shared across Zhang ledger files. Individual directives are detailed under [Directives](/reference/directives/options/), and Beancount migration specifics are covered in [Coming from Beancount](/getting-started/from-beancount/).

## File encoding and dialects

- **UTF-8 text**: ledger files must be valid UTF-8. Non-UTF-8 files fail to load (`InvalidUtf8`) and cannot be opened in the web editor. Both LF (`\n`) and CRLF (`\r\n`) line endings are accepted.
- **Byte order mark (BOM)**: a leading UTF-8 BOM (`U+FEFF`) is stripped transparently on load and preserved when saving through the web editor or `PUT /api/files/{file_path}`.
- **Dialect selection**: Zhang determines the ledger dialect **once** from the extension of the main file passed to `--endpoint` (default `main.zhang`):

| Main file extension | Dialect | Reported by `GET /api/info` |
| --- | --- | --- |
| `.zhang` | Zhang | `zhang` |
| `.bean`, `.beancount`, `.bc` | Beancount | `beancount` |

Any other extension (or a main file with no extension) fails to load with `UnknownLedgerFormat`. Every file loaded through `include` inherits the main file's dialect regardless of its own filename extension.

## Comments

Comments can appear on their own top-level lines (with optional leading spaces or tabs) or as trailing inline comments at the end of directives, postings, and metadata lines.

| Prefix | `.zhang` dialect | Beancount dialect | Notes |
| --- | --- | --- | --- |
| `;` | Yes | Yes | Standard Beancount/Zhang comment prefix. |
| `#` | Yes | Yes | In `.zhang`, `#` is always a comment at line start or after whitespace in a posting line; inside a header or `note`/`document`, `#tag` is a tag. |
| `//` | Yes | Yes | C-style line comment. |
| `*` | **No** | Yes | In `.zhang`, `*` is **never** a comment—it is only a flag, so a top-level `* Heading` line is a parse error. In Beancount files, `*` starts a comment (supporting Org-mode headings). |

```zhang
; Top-level comment
# Also a comment
// Also a comment

2026-01-15 open Assets:Bank:Checking CNY  ; Trailing inline comment
```

Inside a Beancount transaction, a posting flag followed by whitespace (`* Assets:Cash -10 USD` or `# Assets:Cash -10 USD`) is parsed as a posting before comments, while an indented `*Note` without a space remains a comment. In `.zhang`, `#` is never a posting flag.

## Dates and times

Dates use Gregorian calendar validation (including leap years). The year must be 4 digits; month and day accept 1 or 2 digits (`2026-01-05` is canonical, `2026-1-5` also parses).

| Form | Example | `.zhang` dialect | Beancount dialect |
| --- | --- | --- | --- |
| Date only | `2026-01-15` | Yes | Yes |
| Date and hour:minute | `2026-01-15 09:30` | Yes | No (use `time` metadata) |
| Date and time | `2026-01-15 09:30:45` | Yes | No (use `time` metadata) |

- In `.zhang` files, date-time forms are accepted on directives, transactions, and lot cost specs (`{150 USD, 2026-01-15 09:30}`).
- In Beancount files, directive dates and lot cost dates are date-only. Time of day can be stored in `time: "09:30:00"` metadata, which Zhang lifts onto the directive—except on `balance`, `pad`, and `close`, where `time` stays plain metadata (for example, Beancount `balance` assertions are always evaluated at the start of their date; see [Balance and Pad](/reference/directives/balance/)).
- Timestamps are interpreted in the ledger's timezone: [`option "timezone"`](/reference/directives/options/#timezone) → `TZ` environment variable → system timezone → `UTC`.

## Strings and escaping

Strings are enclosed in double quotes (`"..."`). Both dialects share the same string decoder:

- **Standard JSON escapes**: `\"`, `\\`, `\/`, `\b`, `\f`, `\n`, `\r`, `\t`, and `\uXXXX` (four hex digits, including UTF-16 surrogate pairs).
- **Legacy escapes still decoded**: `\$` (`$`), `` \` `` (`` ` ``), `\a` (BEL), `\v` (VT), `\e` (ESC), and `\u{H}` (1 to 6 hex digits).
- **Unknown escapes**: any other `\X` sequence (for example `\d+` in a regular expression) is kept verbatim as `\X`. Note that Python Beancount drops the backslash instead.
- **Errors**: a malformed `\u` escape (non-hex digits, empty `\u{}`, more than 6 hex digits, values above `10FFFF`, or a lone surrogate) or an unterminated string (such as `"abc\"`, where `\"` escapes the quote) is a parse error.
- **Export formatting**: when Zhang writes directives back to a `.zhang` file, it escapes `"` and `\`, writes `\n`/`\t`/`\r`, and encodes other control, bidi, and invisible characters as `\uXXXX`. When exporting to a Beancount file, Zhang writes only escapes Python Beancount decodes (`\"`, `\\`, `\n`, `\t`, `\r`, `\b`, `\f`).

### Bare (unquoted) values

Unquoted values are accepted in metadata lines—for example bare words (`USD`, `TRUE`, `2026-01-15`), account names (`Assets:Bank`), amounts (`10 USD`), and numeric expressions (`1,000`, `(1 + 2) * 3`). Bare words and account names stop at whitespace or any of `" : ( ) ,`; because `;` is part of their character set, always leave whitespace before a trailing `;` comment (writing `currency: USD; note` parses the value as `USD;`, whereas only numbers and amounts stop directly before `;`). While the parser also accepts unquoted single-word strings in a few directive slots (such as `option` or `document`), double-quoting strings is recommended for readability and Beancount compatibility.

## Numbers and arithmetic expressions

Wherever a numeric amount is expected (postings, prices, balances, costs, and bare numeric metadata), Zhang accepts decimal literals and inline arithmetic expressions:

- **Grouping separators**: commas (`,`) and underscores (`_`) may appear after the first digit of the integer part (`1,234,567.89`, `1_000_000`).
- **Scientific notation**: `e` or `E` with an optional `+`/`-` sign (`1e-4`, `2.5E6`).
- **Arithmetic expressions**: unary `-`, binary `+`, `-`, `*`, `/`, and parentheses `(...)`. Multiplication and division bind tighter than addition and subtraction, and operators associate left-to-right.

```zhang
2026-01-15 * "Shared dinner"
  Expenses:Food:Dining   (128.50 + 18.00) / 3 CNY
  Assets:Bank:Checking
```

### Precision and range limits

- **Exact decimal arithmetic**: addition, subtraction, and multiplication are exact; division rounds half-even to **28 significant digits** (matching Python's default decimal context used by Beancount). For example, `1 / 3` evaluates to `0.3333333333333333333333333333`.
- **Bounds**: every numeric literal and expression operand is limited to at most **999,999** digits and an exponent within **±999,999**. Exceeding this limit (`number out of range`) or dividing by zero (`division by zero`) produces a parse error at the offending operand.
- **Plain notation output**: when Zhang exports numbers (to ledger files, the HTTP API, or plugin payloads), it writes them in plain decimal notation with their scale preserved—never scientific notation.

## Indentation, metadata, tags, and links

### Indentation and tabs

Indentation is measured in columns: each space counts as 1 column, and each tab (`\t`) advances to the next multiple of **4 columns**.

### Directive and transaction metadata

Indented `key: value` lines attach metadata to a directive:

- **Keys**: either an unquoted word (containing no whitespace or `" : ( ) ,`, and not starting with `;`, `#`, `//`, or `*`) or a double-quoted string (`"invoice-no": "INV-42"`).
- **Order and duplicates**: metadata preserves insertion order and allows repeated keys (such as multiple `document:` or `budget:` entries).
- **Non-transaction directives**: any dated directive (`open`, `close`, `balance`, `pad`, `commodity`, `price`, `note`, `document`, `event`, `query`, `custom`, `budget*`) and `plugin` may be followed by indented metadata lines.
- **Inside a transaction**:
  - In `.zhang` files, a metadata line belongs to the **preceding posting** only if its indentation width is **strictly greater** than that posting's indentation width; otherwise—before the first posting, or at the same or smaller indentation as a posting—it belongs to the **transaction**.
  - In Beancount files (`.bean`, `.beancount`, `.bc`), metadata before the first posting belongs to the transaction, and every metadata line after a posting belongs to that preceding posting regardless of indentation (except a valid `time` entry lifted onto the directive). See [Which lines belong to a posting](/reference/directives/transaction/#which-lines-belong-to-a-posting).

```zhang
2026-01-15 * "Coffee Shop" "Morning latte" #travel ^trip-2026
  receipt: "R-1001"           ; Transaction metadata
  Expenses:Food:Coffee  32 CNY
    note: "oat milk"          ; Posting metadata (indented deeper than the posting)
  Assets:Bank:Checking
  source: "manual"            ; Transaction metadata (same indentation as the posting)
```

### Tags and links

`#tag` and `^link` tokens may appear on transaction headers as well as `note` and `document` directives. Each name is an unquoted word (terminated by whitespace or `" : ( ) ,`).

## Identifiers

### Account names

An account name consists of one of the five case-sensitive roots followed by one or more colon-separated segments:

```text
(Assets | Liabilities | Equity | Income | Expenses) (":" <segment>)+
```

- At least one segment after the root is required (`Assets` alone is invalid).
- In `.zhang`, a segment may contain any character except whitespace and `" : ( ) ,`—including Unicode and CJK characters (for example, `Assets:银行:活期`).
- For Beancount compatibility when using Python Beancount alongside Zhang, stick to ASCII letters, digits, and `-` starting with an uppercase letter or digit in each segment (see [Account](/reference/directives/account/) and [Coming from Beancount](/getting-started/from-beancount/)).

### Commodity names

A commodity (currency or ticker) name must start with an ASCII letter (`A`–`Z`, `a`–`z`), followed by zero or more ASCII letters, digits, `.`, `_`, `-`, or `'`:

```text
[A-Za-z][A-Za-z0-9._'-]*
```

Examples: `CNY`, `USD`, `AAPL`, `BRK.B`, `VOO_USD`. Uppercase names are standard and required for strict Python Beancount compatibility. See [Commodity](/reference/directives/commodity/).

## Directive quick index

### Undated directives

| Directive | Dialects | Summary | Reference |
| --- | --- | --- | --- |
| `option` | Zhang, Beancount | Set ledger options (`operating_currency`, `timezone`, `features.plugin`, etc.). | [Options](/reference/directives/options/) |
| `include` | Zhang, Beancount | Include another file or wildcard pattern (`*`) relative to the current file. | [Include](/reference/directives/include/) |
| `plugin` | Zhang, Beancount | Declare a local, bundled (`zhang:*`), or SHA-256 pinned remote HTTPS plugin. | [Plugin](/reference/directives/plugin/) |
| `pushtag` / `poptag` | Beancount only | Push or pop a default `#tag` applied to subsequent transactions. | [Transaction (Beancount compatibility)](/reference/directives/transaction/#beancount-compatibility) |
| `pushmeta` / `popmeta` | Beancount only | Push or pop default metadata applied to subsequent directives. | [Transaction (Beancount compatibility)](/reference/directives/transaction/#beancount-compatibility) |

### Dated directives

| Directive | Dialects | Summary | Reference |
| --- | --- | --- | --- |
| Transaction (`*`, `!`, `txn`, …) | Zhang, Beancount | Record a multi-leg accounting entry with postings, costs, prices, tags, and links. | [Transaction](/reference/directives/transaction/) |
| `open` / `close` | Zhang, Beancount | Open an account (with optional allowed commodities and booking method) or close it. | [Account](/reference/directives/account/) |
| `commodity` | Zhang, Beancount | Declare a commodity with precision, rounding, prefix/suffix, and group metadata. | [Commodity](/reference/directives/commodity/) |
| `balance` / `pad` | Zhang, Beancount | Assert an account balance (optional `~` tolerance; `with pad` in Zhang) or pad it. | [Balance and Pad](/reference/directives/balance/) |
| `price` | Zhang, Beancount | Record an exchange rate or market quote for a commodity. | [Price](/reference/directives/price/) |
| `note` / `event` | Zhang, Beancount | Attach a dated note to an account or record a named ledger event. | [Note and Event](/reference/directives/note-and-event/) |
| `document` | Zhang, Beancount | Link a receipt or attachment file to an account. | [Document](/reference/directives/document/) |
| `query` | Zhang, Beancount | Save a named BQL query inside the ledger for the web UI and API. | [Query](/reference/directives/query/) |
| `custom` | Zhang, Beancount | Store arbitrary dated records or time-varying plugin configuration. | [Custom](/reference/directives/custom/) |
| `budget`, `budget-add`, `budget-transfer`, `budget-close` | Zhang (`custom "budget*"` in Beancount) | Define envelopes, assign funds, transfer between budgets, and close a budget. | [Budget](/reference/directives/budget/) |

## Related

- [Options](/reference/directives/options/) — every built-in `option` key and default.
- [Error Codes](/reference/error-codes/) — parse-time load failures and accounting error kinds.
- [Coming from Beancount](/getting-started/from-beancount/) — full comparison of Zhang and Beancount behavior.
