//! What the source editor asks of the ledger.

use axum::extract::State;
use gotcha::api;

use crate::editor_context::EditorContextEntity;
use crate::response::ResponseWrapper;
use crate::routes::query::with_ledger;
use crate::state::SharedLedger;
use crate::ApiResult;

/// The symbols of the whole ledger, across its files, that the source editor completes, describes and jumps to: its
/// accounts, commodities, payees, tags, links, metadata keys and budgets, as of the last load. A client asks again after
/// a `Reload` event.
#[api(group = "editor")]
pub async fn get_editor_context(ledger: State<SharedLedger>) -> ApiResult<EditorContextEntity> {
    ResponseWrapper::json(with_ledger(&ledger, EditorContextEntity::of).await?)
}
