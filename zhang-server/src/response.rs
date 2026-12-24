use std::collections::{BTreeMap, HashMap};

use axum::response::{IntoResponse, Response};
use axum::Json;
use bigdecimal::BigDecimal;
use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use gotcha::oas::{Referenceable, Responses};
use gotcha::{Responsible, Schematic};
use serde::Serialize;
use uuid::Uuid;
use zhang_ast::amount::{Amount, CalculatedAmount};
use zhang_ast::error::ErrorKind;
use zhang_ast::{AccountType, Currency};
use zhang_core::domains::schemas::{AccountStatus, QueryDomain};
use zhang_core::plugin::PluginType;

use crate::error::ServerError;
use crate::state::ReloadFailure;
use crate::ServerResult;

pub struct Created;

impl Responsible for Created {
    fn response() -> Responses {
        let mut response = Responses {
            default: None,
            data: BTreeMap::default(),
        };
        response.data.insert(
            "204".to_string(),
            Referenceable::Data(gotcha::oas::Response {
                description: "no content".to_string(),
                headers: None,
                content: None,
                links: None,
            }),
        );
        response
    }
}

impl IntoResponse for Created {
    fn into_response(self) -> Response {
        (axum::http::StatusCode::CREATED, "").into_response()
    }
}

#[derive(Serialize, Schematic)]
pub struct ResponseWrapper<T: Serialize + Schematic> {
    pub data: T,
}

impl<T: Serialize + Schematic> ResponseWrapper<T> {
    pub fn json(data: T) -> ServerResult<Self> {
        Ok(Self { data })
    }

    pub fn not_found() -> ServerResult<Self> {
        Err(ServerError::NotFound)
    }
}

impl<T: Serialize + Schematic> IntoResponse for ResponseWrapper<T> {
    fn into_response(self) -> Response {
        (axum::http::StatusCode::OK, Json(self)).into_response()
    }
}

#[derive(Serialize, Schematic)]
pub struct Pageable<T: Serialize + Schematic> {
    pub total_count: u32,
    pub total_page: u32,
    pub page_size: u32,
    pub current_page: u32,
    pub records: Vec<T>,
}

impl<T: Serialize + Schematic> Pageable<T> {
    pub fn new(total_count: u32, page: u32, size: u32, records: Vec<T>) -> Self {
        let total_page = total_count / size + u32::from(!total_count.is_multiple_of(size));
        Self {
            total_count,
            total_page,
            page_size: size,
            current_page: page,
            records,
        }
    }
}

#[derive(Serialize, Schematic)]
pub struct AccountEntity {
    pub name: String,
    pub status: AccountStatus,
    pub alias: Option<String>,
    /// the account's own balance, that of its own postings
    pub amount: CalculatedAmount,
    /// the balance a balance assertion on the account is checked against, per currency: that of the account
    /// and all its sub-accounts
    #[serde(serialize_with = "zhang_shared::decimal::plain::serialize_map")]
    pub balance_with_sub_accounts: HashMap<Currency, BigDecimal>,
    /// the balance of the account and all its sub-accounts, closed ones included, valued in the operating currency as
    /// `amount` is: what the account's page shows as its balance with sub-accounts
    pub amount_with_sub_accounts: CalculatedAmount,
    /// whether the account has sub-accounts, whose balances `balance_with_sub_accounts` includes
    pub has_sub_accounts: bool,
}

// a row of an account's journal, of the postings of a budget and of the top postings of the report: a posting with
// the balance after it, or a balance assertion with the balance it was checked against. Not a doc comment: that
// would add a description to the OpenAPI document
#[derive(Serialize, Schematic)]
pub struct AccountJournalEntity {
    pub datetime: NaiveDateTime,
    pub timestamp: i64,
    /// the account of the posting, in an account's journal the account itself or one of its sub-accounts; the
    /// asserted account for a balance assertion
    pub account: String,
    /// the id of the transaction; for a balance assertion, its id
    pub trx_id: String,
    /// the version of the transaction, as the `version` of its item in `GET /api/journals`: what an update or a
    /// delete of it names in `If-Match`; `null` for a balance assertion and for a transaction a plugin made
    pub trx_version: Nullable<String>,
    pub payee: Option<String>,
    pub narration: Option<String>,
    /// what the row adds to the account; zero for a balance assertion, which changes no balance
    pub inferred_unit: Amount,
    /// the balance after the row, in the row's currency: in an account's journal, the running balance of the account
    /// and its sub-accounts, and for a balance assertion the balance it was checked against
    pub account_after: Amount,
    /// for the row of a balance assertion, as in the journal: the asserted amount; null for a posting
    pub asserted: Option<Amount>,
    /// for the row of a balance assertion: the balance it was checked against, that of the account and
    /// all its sub-accounts; null for a posting
    pub checked_balance: Option<Amount>,
    /// for the row of a balance assertion: the asserted amount minus the checked balance; null for a posting
    pub difference: Option<Amount>,
    /// for the row of a balance assertion: its explicit tolerance (`~`); null for an exact one, and for a posting
    #[serde(serialize_with = "zhang_shared::decimal::plain::serialize_option")]
    pub tolerance: Option<BigDecimal>,
    /// for the row of a balance assertion: whether it held, within its tolerance; null for a posting
    pub passed: Option<bool>,
}

#[derive(Serialize, Schematic, Clone)]
pub struct MetaEntity {
    pub key: String,
    pub value: String,
}
#[derive(Serialize, Schematic)]
#[serde(tag = "type")]
pub enum JournalItemEntity {
    Transaction(JournalTransactionItemEntity),
    BalanceCheck(JournalBalanceCheckItemEntity),
    BalancePad(JournalBalanceItemEntity),
}

#[derive(Serialize, Schematic)]
pub struct JournalTransactionItemEntity {
    pub id: Uuid,
    pub sequence: i32,
    pub datetime: NaiveDateTime,
    pub payee: String,
    pub narration: Option<String>,
    pub tags: Vec<String>,
    pub links: Vec<String>,
    pub flag: String,
    pub is_balanced: bool,
    pub postings: Vec<JournalTransactionPostingEntity>,
    /// metadata of the transaction, in the order it is written: the keys in the order they first appear, the values of
    /// a repeated key together, after the first of them
    pub metas: Vec<MetaEntity>,
    /// whether an edit through the API, which rewrites the transaction from its directive, drops text of it: a comment
    /// line between its postings, a comment on its header line or after a metadata line. A client warns before such
    /// an edit; `false` for a transaction a plugin made, which cannot be edited at all
    pub edit_drops_text: bool,
    /// the version of the transaction's text, the SHA-256 in hex of its text as the ledger read it: an update or a
    /// delete names it in `If-Match` to be refused (412) when the id names another text by then. Two transactions
    /// written alike have the same version. `null` for a transaction a plugin made, which cannot be edited
    pub version: Nullable<String>,
    /// whether the transaction is written with a time of day: `false` for one written with its date alone, whose
    /// `datetime` is then midnight. An update keeps it so by sending the date alone (`2024-01-02`) as its `datetime`
    pub has_time: bool,
}
#[derive(Serialize, Schematic)]
pub struct JournalTransactionPostingEntity {
    pub account: String,
    pub unit: Option<Amount>,
    pub cost: Option<Amount>,
    pub inferred_unit: Amount,
    pub account_before: Amount,
    pub account_after: Amount,
    /// metadata of the posting: in the order it is written (the values of a repeated key together, after the first)
    /// when the journal lines the posting up with the posting as written, which `written` then holds; sorted by key
    /// when `written` is `null`, for a transaction a plugin made, or whose booked postings do not line up with those
    /// written
    pub metas: Vec<MetaEntity>,
    /// the rest of the posting line as it is written in the ledger file, for a transaction read from one; `null` for
    /// the entry of a balance check and for a transaction a plugin made
    pub written: Option<WrittenPostingEntity>,
}

/// What a posting line has besides its account and units, in the ledger's own syntax: the forms the `flag`, `cost`,
/// `price` and `comment` of an update request take, so that what is read here can be sent back as it is.
#[derive(Serialize, Schematic, Clone)]
pub struct WrittenPostingEntity {
    /// the flag of the posting, written before its account, such as `!`; `null` for a posting without one
    pub flag: Option<String>,
    /// the cost as written, such as `{150 USD}`, `{{1500 USD}}`, `{}` or `{150 USD, 2024-01-15, "lot"}`
    pub cost: Option<String>,
    /// the price as written, `@ 6 USD` or `@@ 60 USD`
    pub price: Option<String>,
    /// the comment at the end of the line, without the `;`
    pub comment: Option<String>,
}

#[derive(Serialize, Schematic)]
pub struct JournalBalanceItemEntity {
    pub id: Uuid,
    pub sequence: i32,
    pub datetime: NaiveDateTime,
    pub payee: String,
    pub narration: Option<String>,
    pub type_: String,
    pub(crate) postings: Vec<JournalTransactionPostingEntity>,
}

/// A balance assertion. It books nothing and changes no balance; a failing one is an `AccountBalanceCheckError`.
#[derive(Serialize, Schematic)]
pub struct JournalBalanceCheckItemEntity {
    pub id: Uuid,
    pub sequence: i32,
    pub datetime: NaiveDateTime,
    /// `Balance Check`
    pub payee: String,
    /// the account
    pub narration: Option<String>,
    pub type_: String,
    /// one entry of the asserted account, not a posting: an assertion books nothing, so `account_before` and
    /// `account_after` are both the checked balance, and `inferred_unit` is zero, as in an account's journal
    pub(crate) postings: Vec<JournalTransactionPostingEntity>,
    /// the asserted amount, as written
    pub asserted: Amount,
    /// the balance it was checked against: that of the account and all its sub-accounts where the assertion stands
    pub checked_balance: Amount,
    /// the asserted amount minus the checked balance
    pub difference: Amount,
    /// the explicit tolerance (`~`) of the assertion; null for an exact one
    #[serde(serialize_with = "zhang_shared::decimal::plain::serialize_option")]
    pub tolerance: Option<BigDecimal>,
    /// whether the checked balance is within the tolerance of the asserted amount
    pub passed: bool,
}

/// The transaction `POST /api/transactions` or `PUT /api/transactions/{transaction_id}` wrote, in the ledger reloaded
/// before the answer.
#[derive(Serialize, Schematic)]
pub struct WrittenTransactionEntity {
    /// The id of the transaction written, in the ledger as reloaded before this answer: `GET /api/journals` lists it
    /// under this id, and `PUT`, `DELETE` and the documents of `/api/transactions/{transaction_id}` take it. Ids are
    /// derived from places, the file and the offset of the text in it: it stays the id of this transaction until its
    /// file changes before it, by a write or an editor, which moves it. An update keeps the id. `null` when the
    /// ledger could not be reloaded after the write (the failure is the `reload_failure` of `/api/info`), or when the
    /// load rejected the transaction written, as one whose missing amount cannot be filled in: it is in the file,
    /// but in no journal
    pub id: Nullable<Uuid>,
    /// the version of the transaction written, as the journal gives it: what an update or a delete of it names in
    /// `If-Match`. `null` when the id is `null`
    pub version: Nullable<String>,
}

/// What `POST /api/transactions` or `PUT /api/transactions/{transaction_id}` would write for a request, found without
/// writing it: `POST /api/transactions/preview` and `POST /api/transactions/{transaction_id}/preview`.
#[derive(Serialize, Schematic)]
pub struct TransactionPreviewEntity {
    /// the transaction as the ledger's format writes it, exactly the text the create or update writes; `null` while a
    /// field is invalid
    pub text: Nullable<String>,
    /// the fields the create or update refuses with a 400, each with its message, in the order they are checked: the
    /// first is what the create or update answers. Nothing else is checked while there is one
    pub field_errors: Vec<TransactionFieldErrorEntity>,
    /// what the transaction is unbalanced by once booked, each posting weighed by its cost or price, rounded at each
    /// commodity's precision, as the ledger checks it: empty when it balances; `null` when booking cannot complete it
    /// (see `errors`) or a field is invalid
    pub unbalanced: Nullable<Vec<Amount>>,
    /// the errors the ledger would report against the transaction once written, as `GET /api/errors` lists them, such
    /// as `UnbalancedTransaction` or `AccountClosed`
    pub errors: Vec<TransactionPreviewErrorEntity>,
}

/// A field of a transaction request that cannot be written as given.
#[derive(Serialize, Schematic)]
pub struct TransactionFieldErrorEntity {
    /// the posting it is a field of, counting from 0; `null` for a field of the transaction
    pub posting: Nullable<usize>,
    pub field: TransactionField,
    /// why it cannot be written, for a client to tell in its own words with `value`
    pub kind: InvalidKind,
    /// the value it is about: the account name, the commodity, the amount, cost or price as given, the metadata key, the
    /// tag, the link or the flag
    pub value: String,
    /// what the create or update answers for it with a 400
    pub message: String,
}

/// Why a value of a request cannot be written: a name the ledger would not read back (`invalid_…`), or in a beancount
/// ledger a new name beancount rejects (`beancount_…`), or an amount, cost or price the ledger grammar does not read.
#[derive(Serialize, Schematic, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InvalidKind {
    InvalidAccount,
    BeancountAccount,
    InvalidCommodity,
    BeancountCommodity,
    InvalidAmount,
    InvalidCost,
    InvalidPrice,
    BeancountMetaKey,
    InvalidTag,
    BeancountTag,
    InvalidLink,
    BeancountLink,
    InvalidFlag,
    /// a date that cannot be read (an `open` or `price` of a plugin's write batch)
    InvalidDate,
    /// an `open` of an account that is open already, with other commodities than the request lists (a plugin's write
    /// batch): the account's commodities are not changed through a plugin
    AlreadyOpen,
    /// a `booking_method` the ledger does not book with (an `open` of a plugin's write batch)
    InvalidBookingMethod,
    /// an `open` of an account a `close` closed (a plugin's write batch): a plugin does not reopen a closed account
    AccountClosed,
}

/// A field of a transaction request, in the order they are checked: those of each posting, then the transaction's.
#[derive(Serialize, Schematic, Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum TransactionField {
    Unit,
    Cost,
    Price,
    Account,
    Metas,
    Tags,
    Links,
    Flag,
    /// an `open` or `price` of a plugin's write batch: its `date`
    Date,
    /// an `open` of a plugin's write batch: its `commodities`
    Commodities,
    /// a `price` of a plugin's write batch: its `currency`
    Currency,
    /// a `price` of a plugin's write batch: its `amount`
    Amount,
    /// a `price` of a plugin's write batch: its `quote_currency`
    QuoteCurrency,
}

/// An error the ledger would report against a transaction once written.
#[derive(Serialize, Schematic)]
pub struct TransactionPreviewErrorEntity {
    pub error_type: ErrorKind,
    pub metas: HashMap<String, String>,
}

#[derive(Serialize, Schematic)]
pub struct CommodityListItemEntity {
    pub name: String,
    pub precision: i32,
    pub prefix: Option<String>,
    pub suffix: Option<String>,
    pub rounding: String,
    pub group: Option<String>,

    #[serde(serialize_with = "zhang_shared::decimal::plain::serialize")]
    pub total_amount: BigDecimal,
    pub latest_price_date: Option<NaiveDateTime>,
    #[serde(serialize_with = "zhang_shared::decimal::plain::serialize_option")]
    pub latest_price_amount: Option<BigDecimal>,
    pub latest_price_commodity: Option<String>,
}

#[derive(Serialize, Schematic)]
pub struct CommodityLotEntity {
    pub account: String,
    #[serde(serialize_with = "zhang_shared::decimal::plain::serialize")]
    pub amount: BigDecimal,

    pub cost: Option<Amount>,
    pub price: Option<Amount>,
    pub acquisition_date: Option<NaiveDate>,
    /// the lot's label, from the `{cost, "label"}` it was bought with; left out when the lot has
    /// none, so unlabelled lots serialize as before
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Serialize, Schematic)]
pub struct CommodityPriceEntity {
    pub datetime: NaiveDateTime,
    pub amount: Amount,
}

#[derive(Serialize, Schematic)]
pub struct CommodityDetailEntity {
    pub info: CommodityListItemEntity,
    pub lots: Vec<CommodityLotEntity>,
    pub prices: Vec<CommodityPriceEntity>,
}

#[derive(Serialize, Schematic)]
pub struct FileDetailEntity {
    pub path: String,
    pub content: String,
    /// the fingerprint of the file as served, the SHA-256 of its bytes in hex: a save sends it back as
    /// `expected_sha256`, to be refused when the file changed since it was loaded
    pub sha256: String,
}

#[derive(Serialize, Schematic)]
pub struct StatisticGraphEntity {
    pub from: NaiveDateTime,
    pub to: NaiveDateTime,

    pub balances: HashMap<NaiveDate, CalculatedAmount>,
    pub changes: HashMap<NaiveDate, HashMap<AccountType, CalculatedAmount>>,
}

#[derive(Serialize, Schematic)]
/// the basic info of the server
pub struct BasicInfoEntity {
    /// title of ledger
    pub title: Option<String>,
    /// version of zhang accounting
    pub version: String,
    /// docker build date of zhang accounting
    pub build_date: String,
    /// the ledger's file format, from its main file's extension: `beancount` or `zhang`
    pub format: String,
    /// why the last reload failed, while the ledger served is the one loaded before it; absent once a reload
    /// succeeded (#492)
    pub reload_failure: Option<ReloadFailure>,
    /// why the ledger's folder is not watched for edits made outside the server, while it is not, as an inotify limit
    /// reached: the server checks the ledger's files every few seconds meanwhile; `null` while it is watched
    pub watch_failure: Option<String>,
}

#[derive(Serialize, Schematic)]
pub struct AccountInfoEntity {
    pub date: NaiveDateTime,
    pub r#type: String,
    pub name: String,
    pub status: AccountStatus,
    pub alias: Option<String>,
    /// the account's own balance, that of its own postings
    pub amount: CalculatedAmount,
    /// the balance of the account and all its sub-accounts, valued like `amount`: the total of the account's page
    pub amount_with_sub_accounts: CalculatedAmount,
    /// the balance a balance assertion on the account is checked against, per currency: that of the account
    /// and all its sub-accounts
    #[serde(serialize_with = "zhang_shared::decimal::plain::serialize_map")]
    pub balance_with_sub_accounts: HashMap<Currency, BigDecimal>,
    /// whether the account has sub-accounts, whose balances `balance_with_sub_accounts` includes
    pub has_sub_accounts: bool,
}

/// a loaded plugin
#[derive(Serialize, Schematic)]
pub struct PluginEntity {
    pub name: String,
    pub version: String,
    /// the types the plugin runs as; a declared type this zhang does not know is left out
    pub plugin_type: Vec<PluginTypeEntity>,
    pub capabilities: PluginCapabilitiesEntity,
    /// where a router plugin serves requests, `/api/plugins/{name}`; null for a plugin that is not a
    /// router, and for a router whose name an earlier router plugin already serves
    pub route: Nullable<String>,
    /// the kinds of directives the plugin declares it writes, `transaction`, `open` or `price`, from its `capabilities`
    /// export; empty for a plugin that writes nothing
    pub writes_requested: Vec<String>,
    /// the kinds of directives its `plugin` directive lets it write, its `allowed_writes` values; it writes the
    /// kinds in both lists
    pub writes_granted: Vec<String>,
}

/// a plugin type this zhang runs
#[derive(Serialize, Schematic)]
pub enum PluginTypeEntity {
    Processor,
    Mapper,
    Router,
    Analyzer,
}

impl PluginTypeEntity {
    /// `None` for a type this zhang does not run
    pub fn from_core(plugin_type: &PluginType) -> Option<PluginTypeEntity> {
        match plugin_type {
            PluginType::Processor => Some(PluginTypeEntity::Processor),
            PluginType::Mapper => Some(PluginTypeEntity::Mapper),
            PluginType::Router => Some(PluginTypeEntity::Router),
            PluginType::Analyzer => Some(PluginTypeEntity::Analyzer),
            PluginType::Unknown => None,
        }
    }
}

/// what a plugin's directive grants it
#[derive(Serialize, Schematic)]
pub struct PluginCapabilitiesEntity {
    /// hosts the plugin may reach over HTTP: what its directive grants within what the server allows
    /// (`ZHANG_PLUGIN_ALLOWED_HOSTS`); empty means no network access
    pub allowed_hosts: Vec<String>,
}

/// A value that is always present in the JSON but may be `null`.
///
/// `Option<T>` makes gotcha mark a field optional (and a `Vec<Option<T>>` field too), while
/// the query API always sends these keys; this keeps them required and nullable in OpenAPI.
#[derive(Serialize, Debug)]
#[serde(transparent)]
pub struct Nullable<T>(pub Option<T>);

impl<T: Schematic> Schematic for Nullable<T> {
    fn name() -> &'static str {
        T::name()
    }

    fn required() -> bool {
        true
    }

    fn nullable() -> Option<bool> {
        Some(true)
    }

    fn type_() -> &'static str {
        T::type_()
    }

    fn doc() -> Option<String> {
        T::doc()
    }

    fn generate_schema() -> gotcha::EnhancedSchema {
        let mut schema = T::generate_schema();
        schema.schema.nullable = Some(true);
        schema.required = true;
        schema
    }
}

/// The body of a failed query (HTTP 400): positions are 1-based and count characters.
#[derive(Serialize, Schematic)]
pub struct QueryErrorEntity {
    pub message: String,
    pub line: Nullable<usize>,
    pub column: Nullable<usize>,
}

impl From<zhang_query::QueryError> for QueryErrorEntity {
    fn from(value: zhang_query::QueryError) -> Self {
        QueryErrorEntity {
            message: value.message,
            line: Nullable(value.line),
            column: Nullable(value.column),
        }
    }
}

/// The header of a paged response that holds the number of rows of all its pages.
pub const TOTAL_COUNT_HEADER: &str = "X-Total-Count";

/// A response that may be a page: the body of [`ResponseWrapper`], and when it is a page, the
/// number of rows of all its pages in the [`TOTAL_COUNT_HEADER`] header.
pub struct Paged<T: Serialize + Schematic> {
    pub data: T,
    pub total: Option<u64>,
}

impl<T: Serialize + Schematic> IntoResponse for Paged<T> {
    fn into_response(self) -> Response {
        let mut response = ResponseWrapper { data: self.data }.into_response();
        if let Some(total) = self.total {
            response.headers_mut().insert(TOTAL_COUNT_HEADER, axum::http::HeaderValue::from(total));
        }
        response
    }
}

impl<T: Serialize + Schematic> Responsible for Paged<T> {
    fn response() -> Responses {
        let mut responses = <ResponseWrapper<T> as Responsible>::response();
        if let Some(Referenceable::Data(ok)) = responses.data.get_mut("200") {
            ok.headers = Some(BTreeMap::from([(
                TOTAL_COUNT_HEADER.to_string(),
                Referenceable::Data(gotcha::oas::Header {
                    description: Some("the number of rows of all the pages; only sent for a page".to_string()),
                    required: Some(false),
                    deprecated: None,
                    allow_empty_value: None,
                    style: None,
                    explode: None,
                    allow_reserved: None,
                    schema: Some(Referenceable::Data(u64::generate_schema().schema)),
                    example: None,
                    examples: None,
                    content: None,
                }),
            )]));
        }
        responses
    }
}

/// the header of an answer that replays what an earlier request with the same `Idempotency-Key` wrote
pub const IDEMPOTENCY_REPLAYED_HEADER: &str = "Idempotency-Replayed";

/// The body of [`ResponseWrapper`], and when it replays what an earlier request with the same `Idempotency-Key` wrote,
/// the [`IDEMPOTENCY_REPLAYED_HEADER`] header, `true`.
pub struct Replayable<T: Serialize + Schematic> {
    pub data: T,
    pub replayed: bool,
}

impl<T: Serialize + Schematic> IntoResponse for Replayable<T> {
    fn into_response(self) -> Response {
        let mut response = ResponseWrapper { data: self.data }.into_response();
        if self.replayed {
            response
                .headers_mut()
                .insert(IDEMPOTENCY_REPLAYED_HEADER, axum::http::HeaderValue::from_static("true"));
        }
        response
    }
}

impl<T: Serialize + Schematic> Responsible for Replayable<T> {
    fn response() -> Responses {
        let mut responses = <ResponseWrapper<T> as Responsible>::response();
        if let Some(Referenceable::Data(ok)) = responses.data.get_mut("200") {
            ok.headers = Some(BTreeMap::from([(
                IDEMPOTENCY_REPLAYED_HEADER.to_string(),
                Referenceable::Data(gotcha::oas::Header {
                    description: Some(
                        "`true` when the answer is the transaction an earlier request with the same `Idempotency-Key` wrote, \
                         and nothing was written; absent otherwise"
                            .to_string(),
                    ),
                    required: Some(false),
                    deprecated: None,
                    allow_empty_value: None,
                    style: None,
                    explode: None,
                    allow_reserved: None,
                    schema: Some(Referenceable::Data(String::generate_schema().schema)),
                    example: None,
                    examples: None,
                    content: None,
                }),
            )]));
        }
        responses
    }
}

/// The result of a query endpoint: documents the HTTP 400 [`QueryErrorEntity`] next to the
/// `200` body in OpenAPI.
pub struct QueryApiResult<T: Serialize + Schematic>(pub ServerResult<ResponseWrapper<T>>);

impl<T: Serialize + Schematic> IntoResponse for QueryApiResult<T> {
    fn into_response(self) -> Response {
        match self.0 {
            Ok(data) => data.into_response(),
            Err(error) => error.into_response(),
        }
    }
}

impl<T: Serialize + Schematic> Responsible for QueryApiResult<T> {
    fn response() -> Responses {
        let mut responses = <ResponseWrapper<T> as Responsible>::response();
        responses.data.insert("400".to_string(), query_error_response());
        responses
    }
}

/// The OpenAPI description of the HTTP 400 [`QueryErrorEntity`] of the query endpoints.
fn query_error_response() -> Referenceable<gotcha::oas::Response> {
    Referenceable::Data(gotcha::oas::Response {
        description: "the query cannot be parsed, compiled or run".to_string(),
        headers: None,
        content: Some(BTreeMap::from([(
            "application/json".to_string(),
            gotcha::oas::MediaType {
                schema: Some(Referenceable::Data(QueryErrorEntity::generate_schema().schema)),
                example: None,
                examples: None,
                encoding: None,
            },
        )])),
        links: None,
    })
}

/// The media type of `POST /api/query/csv`.
pub const QUERY_CSV_CONTENT_TYPE: &str = "text/csv; charset=utf-8";
/// The `Content-Disposition` of `POST /api/query/csv`: download as `query.csv`.
pub const QUERY_CSV_CONTENT_DISPOSITION: &str = "attachment; filename=\"query.csv\"";

/// The result of `POST /api/query/csv`: the numberified CSV text, or the HTTP 400
/// [`QueryErrorEntity`] of a failed query.
pub struct QueryCsvResult(pub ServerResult<String>);

impl IntoResponse for QueryCsvResult {
    fn into_response(self) -> Response {
        match self.0 {
            Ok(csv) => (
                [
                    (axum::http::header::CONTENT_TYPE, QUERY_CSV_CONTENT_TYPE),
                    (axum::http::header::CONTENT_DISPOSITION, QUERY_CSV_CONTENT_DISPOSITION),
                ],
                csv,
            )
                .into_response(),
            Err(error) => error.into_response(),
        }
    }
}

impl Responsible for QueryCsvResult {
    fn response() -> Responses {
        let header = |description: &str, example: &str| {
            Referenceable::Data(gotcha::oas::Header {
                description: Some(description.to_string()),
                required: Some(true),
                deprecated: None,
                allow_empty_value: None,
                style: None,
                explode: None,
                allow_reserved: None,
                schema: Some(Referenceable::Data(String::generate_schema().schema)),
                example: Some(serde_json::Value::String(example.to_string())),
                examples: None,
                content: None,
            })
        };
        let ok = gotcha::oas::Response {
            description: "the result as RFC 4180 CSV with a header row; amount, position and inventory columns are split into one \
                          numeric column per currency, named like `balance (USD)`"
                .to_string(),
            headers: Some(BTreeMap::from([(
                "Content-Disposition".to_string(),
                header("download as query.csv", QUERY_CSV_CONTENT_DISPOSITION),
            )])),
            content: Some(BTreeMap::from([(
                QUERY_CSV_CONTENT_TYPE.to_string(),
                gotcha::oas::MediaType {
                    schema: Some(Referenceable::Data(String::generate_schema().schema)),
                    example: None,
                    examples: None,
                    encoding: None,
                },
            )])),
            links: None,
        };
        Responses {
            default: None,
            data: BTreeMap::from([("200".to_string(), Referenceable::Data(ok)), ("400".to_string(), query_error_response())]),
        }
    }
}

/// The static type of a query result column.
#[derive(Serialize, Schematic, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum QueryColumnType {
    Null,
    Bool,
    Int,
    Decimal,
    Str,
    Date,
    Set,
    Amount,
    Position,
    Inventory,
    Interval,
    Metas,
}

impl From<zhang_query::DataType> for QueryColumnType {
    fn from(value: zhang_query::DataType) -> Self {
        use zhang_query::DataType;
        match value {
            DataType::Null => QueryColumnType::Null,
            DataType::Bool => QueryColumnType::Bool,
            DataType::Int => QueryColumnType::Int,
            DataType::Decimal => QueryColumnType::Decimal,
            DataType::Str => QueryColumnType::Str,
            DataType::Date => QueryColumnType::Date,
            DataType::Set => QueryColumnType::Set,
            DataType::Amount => QueryColumnType::Amount,
            DataType::Position => QueryColumnType::Position,
            DataType::Inventory => QueryColumnType::Inventory,
            DataType::Interval => QueryColumnType::Interval,
            DataType::Metas => QueryColumnType::Metas,
        }
    }
}

#[derive(Serialize, Schematic)]
pub struct QueryColumnEntity {
    pub name: String,
    #[serde(rename = "type")]
    pub column_type: QueryColumnType,
}

/// An amount with an exact decimal number, e.g. `{"number": "-12.50", "currency": "USD"}`.
#[derive(Serialize, Schematic)]
pub struct QueryAmountEntity {
    pub number: String,
    pub currency: String,
}

/// The cost lot of a position: per-unit cost, acquisition date and label.
#[derive(Serialize, Schematic)]
pub struct QueryCostEntity {
    pub number: String,
    pub currency: String,
    pub date: Nullable<String>,
    pub label: Nullable<String>,
}

#[derive(Serialize, Schematic)]
pub struct QueryPositionEntity {
    pub units: QueryAmountEntity,
    pub cost: Nullable<QueryCostEntity>,
}

/// Positions sorted by units currency, then cost.
#[derive(Serialize, Schematic)]
pub struct QueryInventoryEntity {
    pub positions: Vec<QueryPositionEntity>,
}

/// One metadata entry of a `metas` cell.
#[derive(Serialize, Schematic)]
pub struct QueryMetaEntity {
    pub key: String,
    pub value: String,
}

/// One result cell. Booleans and integers are JSON booleans and numbers; decimals, strings,
/// dates (`YYYY-MM-DD`) and intervals (`1 year 2 months`) are strings; sets are sorted string
/// arrays; metadata (`metas`) is an array of `{"key", "value"}` objects in order.
///
/// Integers are 64-bit and sent as JSON numbers; JavaScript parses numbers as doubles, so
/// an integer outside ±2^53 (unusual for counts and date parts) loses precision there.
#[derive(Serialize, Schematic)]
#[serde(untagged)]
pub enum QueryCell {
    Bool(bool),
    Int(i64),
    Text(String),
    Set(Vec<String>),
    Amount(QueryAmountEntity),
    Position(QueryPositionEntity),
    Inventory(QueryInventoryEntity),
    Metas(Vec<QueryMetaEntity>),
}

impl From<&zhang_query::Amount> for QueryAmountEntity {
    fn from(value: &zhang_query::Amount) -> Self {
        QueryAmountEntity {
            number: zhang_query::decimal::to_plain_string(&value.number),
            currency: value.commodity.clone(),
        }
    }
}

impl From<&zhang_query::Position> for QueryPositionEntity {
    fn from(value: &zhang_query::Position) -> Self {
        QueryPositionEntity {
            units: (&value.units).into(),
            cost: Nullable(value.cost.as_ref().map(|cost| QueryCostEntity {
                number: zhang_query::decimal::to_plain_string(&cost.number),
                currency: cost.currency.clone(),
                date: Nullable(cost.date.map(|date| date.format("%Y-%m-%d").to_string())),
                label: Nullable(cost.label.clone()),
            })),
        }
    }
}

impl QueryCell {
    pub fn encode(value: &zhang_query::Value) -> Nullable<QueryCell> {
        use zhang_query::Value;
        Nullable(Some(match value {
            Value::Null => return Nullable(None),
            Value::Bool(it) => QueryCell::Bool(*it),
            Value::Int(it) => QueryCell::Int(*it),
            Value::Decimal(it) => QueryCell::Text(zhang_query::decimal::to_plain_string(it)),
            Value::Str(it) => QueryCell::Text(it.clone()),
            Value::Date(it) => QueryCell::Text(it.format("%Y-%m-%d").to_string()),
            Value::Set(it) => QueryCell::Set(it.iter().cloned().collect()),
            Value::Amount(it) => QueryCell::Amount(it.into()),
            Value::Position(it) => QueryCell::Position(it.into()),
            Value::Inventory(it) => QueryCell::Inventory(QueryInventoryEntity {
                positions: it.positions().map(|position| (&position).into()).collect(),
            }),
            Value::Interval(it) => QueryCell::Text(it.to_string()),
            Value::Metas(it) => QueryCell::Metas(
                it.iter()
                    .map(|(key, value)| QueryMetaEntity {
                        key: key.clone(),
                        value: value.clone(),
                    })
                    .collect(),
            ),
        }))
    }
}

/// The result of `POST /api/query`; any cell may be `null`.
#[derive(Serialize, Schematic)]
pub struct QueryResultEntity {
    pub columns: Vec<QueryColumnEntity>,
    pub rows: Vec<Vec<Nullable<QueryCell>>>,
    /// the number of rows before `LIMIT` and `OFFSET`; only when the request sets `count_total`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
}

impl From<zhang_query::ColumnInfo> for QueryColumnEntity {
    fn from(column: zhang_query::ColumnInfo) -> Self {
        QueryColumnEntity {
            name: column.name,
            column_type: column.ty.into(),
        }
    }
}

impl From<zhang_query::QueryResult> for QueryResultEntity {
    fn from(value: zhang_query::QueryResult) -> Self {
        QueryResultEntity {
            total: value.total,
            columns: value.columns.into_iter().map(QueryColumnEntity::from).collect(),
            rows: value.rows.iter().map(|row| row.iter().map(QueryCell::encode).collect()).collect(),
        }
    }
}

/// A built-in query (`GET /api/query/builtins`): the named BQL behind a figure of the app.
#[derive(Serialize, Schematic)]
pub struct BuiltinQueryEntity {
    /// unique, dotted and lower case, e.g. `report.summary`
    pub name: String,
    pub description: String,
    /// the query, with its parameters written `:name`
    pub bql: String,
    /// every parameter of the query, in the order it declares them
    pub params: Vec<BuiltinQueryParamEntity>,
    /// the columns of its rows, in order, as `POST /api/query/builtins/{name}` returns them
    pub columns: Vec<QueryColumnEntity>,
}

#[derive(Serialize, Schematic)]
pub struct BuiltinQueryParamEntity {
    /// the name, `from` for `:from`
    pub name: String,
    #[serde(rename = "type")]
    pub param_type: QueryColumnType,
}

impl From<&crate::builtin::Registered> for BuiltinQueryEntity {
    fn from(value: &crate::builtin::Registered) -> Self {
        let query = &value.query;
        BuiltinQueryEntity {
            name: query.name.clone(),
            description: query.description.clone(),
            bql: query.bql.clone(),
            params: query
                .params
                .iter()
                .map(|(name, ty)| BuiltinQueryParamEntity {
                    name: name.clone(),
                    param_type: (*ty).into(),
                })
                .collect(),
            // every registered query compiles against its catalog (the tests check zhang's, the catalog its providers'),
            // so the columns are always known
            columns: value
                .compiled()
                .map(|query| query.columns())
                .unwrap_or_default()
                .into_iter()
                .map(QueryColumnEntity::from)
                .collect(),
        }
    }
}

/// A built-in query written out (`POST /api/query/builtins/{name}/text`).
#[derive(Serialize, Schematic)]
pub struct BuiltinQueryTextEntity {
    /// the BQL with every parameter written in as a literal: it runs on the Query page
    /// (`/explore`) to the same result as the query with the parameters bound
    pub query: String,
}

#[derive(Serialize, Schematic)]
pub struct QuerySchemaColumnEntity {
    pub name: String,
    #[serde(rename = "type")]
    pub column_type: QueryColumnType,
    pub description: String,
    /// the provider of the column, such as `zhang:budget` for the `budgets` column of `postings`; `null` for a column
    /// of zhang's core
    pub provided_by: Nullable<String>,
}

#[derive(Serialize, Schematic)]
pub struct QuerySchemaFunctionEntity {
    pub name: String,
    /// e.g. `root(str, int) -> str`
    pub signature: String,
    pub description: String,
    /// whether this is an aggregate function (`sum`, `count`, ...)
    pub aggregate: bool,
}

/// A table a query can read with `FROM #name` (`GET /api/query/schema`).
#[derive(Serialize, Schematic)]
pub struct QuerySchemaTableEntity {
    /// the table name, without `#`
    pub name: String,
    pub description: String,
    pub columns: Vec<QuerySchemaColumnEntity>,
    /// the provider of the table, such as `zhang:budget` for `#budgets`; `null` for a table of zhang's core
    pub provided_by: Nullable<String>,
}

/// The queryable tables, columns and functions of `POST /api/query`.
#[derive(Serialize, Schematic)]
pub struct QuerySchemaEntity {
    /// the columns of the `postings` table, the default table
    pub columns: Vec<QuerySchemaColumnEntity>,
    pub functions: Vec<QuerySchemaFunctionEntity>,
    /// every table, `postings` first
    pub tables: Vec<QuerySchemaTableEntity>,
    /// every word the query parser reads as a keyword, lower case, for an editor to highlight
    pub keywords: Vec<String>,
}

impl From<zhang_query::ColumnDoc> for QuerySchemaColumnEntity {
    fn from(column: zhang_query::ColumnDoc) -> Self {
        QuerySchemaColumnEntity {
            name: column.name,
            column_type: column.ty.into(),
            description: column.description,
            provided_by: Nullable(column.provided_by),
        }
    }
}

impl From<zhang_query::Schema> for QuerySchemaEntity {
    fn from(value: zhang_query::Schema) -> Self {
        QuerySchemaEntity {
            columns: value.columns.into_iter().map(QuerySchemaColumnEntity::from).collect(),
            keywords: value.keywords.into_iter().map(str::to_owned).collect(),
            tables: value
                .tables
                .into_iter()
                .map(|table| QuerySchemaTableEntity {
                    name: table.name,
                    description: table.description,
                    columns: table.columns.into_iter().map(QuerySchemaColumnEntity::from).collect(),
                    provided_by: Nullable(table.provided_by),
                })
                .collect(),
            functions: value
                .functions
                .into_iter()
                .map(|function| QuerySchemaFunctionEntity {
                    name: function.name.to_owned(),
                    signature: function.signature,
                    description: function.description.to_owned(),
                    aggregate: function.aggregate,
                })
                .collect(),
        }
    }
}

/// A named query saved in the ledger by a `query` directive (`GET /api/query/saved`).
#[derive(Serialize, Schematic)]
pub struct SavedQueryEntity {
    pub name: String,
    /// the query text, verbatim
    pub query: String,
    /// the directive's date, `YYYY-MM-DD`
    pub date: NaiveDate,
    /// whether the query compiles with the current engine; saved queries are never
    /// validated at load time, so one written for a future feature is simply `false`
    pub valid: bool,
    /// why the query does not compile (with its position when known), `null` when valid
    pub error: Nullable<String>,
}

impl SavedQueryEntity {
    /// The query `value`, saved in a ledger whose tables are those of `catalog` ([`zhang_query::Catalog::of_ledger`]),
    /// which it is checked against.
    pub fn of(value: QueryDomain, catalog: &zhang_query::Catalog) -> Self {
        let error = zhang_query::Query::compile_in(catalog, &value.query, &zhang_query::ParamTypes::default())
            .err()
            .map(|error| error.to_string());
        SavedQueryEntity {
            name: value.name,
            query: value.query,
            date: value.date,
            valid: error.is_none(),
            error: Nullable(error),
        }
    }
}

#[derive(Serialize, Schematic)]
pub struct AuthMethodsEntity {
    /// username and password, `ZHANG_AUTH`
    pub password: bool,
    /// passkeys, `ZHANG_PASSKEY`
    pub passkey: bool,
}

#[derive(Serialize, Schematic)]
pub struct AuthStatusEntity {
    /// whether any authentication method is enabled
    pub enabled: bool,
    /// whether the caller can use the API (always true when authentication is disabled)
    pub authenticated: bool,
    pub methods: AuthMethodsEntity,
    /// whether at least one passkey is registered
    pub passkey_registered: bool,
    /// who the caller is signed in as
    pub user: Option<String>,
    /// title of ledger
    pub title: Option<String>,
    /// whether the server supports the login handoff of the mobile app (`POST /api/auth/app/code` and
    /// `POST /api/auth/app/exchange`)
    pub app_login: bool,
    /// whether the app login handoff supports PKCE (RFC 7636, `S256`) and `state`: the login page passes
    /// `code_challenge`, `code_challenge_method` and `state` on to `POST /api/auth/app/code`, the redirect
    /// echoes `state`, and `POST /api/auth/app/exchange` checks `code_verifier`
    pub app_login_pkce: bool,
    /// the url schemes the app login handoff may return to: `zhang-app` and those of `ZHANG_APP_RETURN_SCHEMES`
    pub app_return_schemes: Vec<String>,
}

#[derive(Serialize, Schematic)]
pub struct AppCodeEntity {
    /// the one-time code, valid for 60 seconds
    pub code: String,
    /// the app url with the code appended to its query
    pub redirect: String,
}

#[derive(Serialize, Schematic)]
pub struct AppTokenEntity {
    /// the session token, to send as `Authorization: Bearer <token>`
    pub token: String,
    /// when the session ends
    pub expires_at: DateTime<Utc>,
    /// who the session belongs to
    pub user: String,
}

#[derive(Serialize, Schematic)]
pub struct PasskeyChallengeEntity {
    /// identifies the ceremony when finishing it
    pub state_id: String,
    /// the options to pass to `navigator.credentials.create` / `navigator.credentials.get`
    pub options: serde_json::Value,
}

#[derive(Serialize, Schematic)]
pub struct PasskeyEntity {
    pub id: String,
    pub name: String,
    pub created_at: DateTime<Utc>,
}

#[cfg(test)]
mod query_test {
    use std::str::FromStr;

    use bigdecimal::BigDecimal;
    use chrono::NaiveDate;
    use serde_json::json;
    use zhang_query::{Amount, ColumnInfo, Cost, DataType, Interval, Inventory, Position, QueryResult, Value};

    use crate::response::QueryResultEntity;

    fn amount(number: &str, currency: &str) -> Amount {
        Amount::new(BigDecimal::from_str(number).unwrap(), currency)
    }

    #[test]
    fn query_results_follow_the_api_cell_encoding() {
        let date = NaiveDate::from_ymd_opt(2024, 1, 31).unwrap();
        let lot = Position::new(
            amount("10", "AAPL"),
            Some(Cost {
                number: BigDecimal::from_str("150.00").unwrap(),
                currency: "USD".to_owned(),
                date: Some(date),
                label: None,
            }),
        );
        let mut inventory = Inventory::new();
        inventory.add_position(&lot);
        inventory.add_amount(&amount("-12.50", "EUR"));
        let columns = [
            ("b", DataType::Bool),
            ("i", DataType::Int),
            ("d", DataType::Decimal),
            ("s", DataType::Str),
            ("date", DataType::Date),
            ("tags", DataType::Set),
            ("a", DataType::Amount),
            ("p", DataType::Position),
            ("inv", DataType::Inventory),
            ("n", DataType::Null),
            ("every", DataType::Interval),
            ("metas", DataType::Metas),
        ];
        let result = QueryResult {
            columns: columns
                .iter()
                .map(|(name, ty)| ColumnInfo {
                    name: (*name).to_owned(),
                    ty: *ty,
                })
                .collect(),
            rows: vec![vec![
                Value::Bool(true),
                Value::Int(42),
                Value::Decimal(BigDecimal::from_str("-12.50").unwrap()),
                Value::from("午餐"),
                Value::Date(date),
                Value::Set(["b".to_owned(), "a".to_owned()].into_iter().collect()),
                Value::Amount(amount("1E+3", "USD")),
                Value::Position(lot),
                Value::Inventory(inventory),
                Value::Null,
                Value::Interval(Interval::new(14, -3)),
                Value::Metas(vec![("invoice".to_owned(), "a.pdf".to_owned()), ("invoice".to_owned(), "b.pdf".to_owned())]),
            ]],
            total: None,
        };
        let encoded = serde_json::to_value(QueryResultEntity::from(result)).unwrap();
        assert_eq!(
            encoded,
            json!({
                "columns": [
                    {"name": "b", "type": "bool"}, {"name": "i", "type": "int"}, {"name": "d", "type": "decimal"},
                    {"name": "s", "type": "str"}, {"name": "date", "type": "date"}, {"name": "tags", "type": "set"},
                    {"name": "a", "type": "amount"}, {"name": "p", "type": "position"}, {"name": "inv", "type": "inventory"},
                    {"name": "n", "type": "null"}, {"name": "every", "type": "interval"}, {"name": "metas", "type": "metas"}
                ],
                "rows": [[
                    true, 42, "-12.50", "午餐", "2024-01-31", ["a", "b"],
                    {"number": "1000", "currency": "USD"},
                    {"units": {"number": "10", "currency": "AAPL"}, "cost": {"number": "150.00", "currency": "USD", "date": "2024-01-31", "label": null}},
                    {"positions": [
                        {"units": {"number": "10", "currency": "AAPL"}, "cost": {"number": "150.00", "currency": "USD", "date": "2024-01-31", "label": null}},
                        {"units": {"number": "-12.50", "currency": "EUR"}, "cost": null}
                    ]},
                    null,
                    "1 year 2 months -3 days",
                    [{"key": "invoice", "value": "a.pdf"}, {"key": "invoice", "value": "b.pdf"}]
                ]]
            })
        );
    }
}
