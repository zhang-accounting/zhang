//! In-place transaction editing (`transaction_edit`) and deletion (`transaction_delete`) for
//! router plugins.
//!
//! Both operations require the target transaction's UUID (`id`) and its 64-character lowercase
//! hex source-text SHA-256 (`version`), must be the sole directive in their batch, and reuse the
//! exact validation, optimistic locking, tombstone, bare-meta preservation, and file-mutation
//! helpers of the REST transaction routes.

use serde_json::{json, Map, Value};
use uuid::Uuid;
use zhang_ast::{Directive, SpanInfo, Transaction};
use zhang_core::data_type::text::parser::transaction_has_unexported_text;
use zhang_core::domains::schemas::TransactionInfoDomain;
use zhang_core::ledger::Ledger;
use zhang_core::utils::string_::StringExt;
use zhang_core::ZhangError;

use super::{
    field_errors, invalid, metas_text, text_of, Commit, DeletePlan, HostError, HostErrorKind, Planned, PlannedAction, ReplacePlan, SignedOp, WriteCommitted,
    WriteKind, WritePreviewEntry,
};
use crate::error::ServerError;
use crate::request::CreateTransactionRequest;
use crate::response::TransactionPreviewErrorEntity;
use crate::routes::transaction::{
    editable_file, inherit_omitted_posting_metas, original_transaction, remove_directive_text, time_in_its_place, transaction_from_request, transaction_id,
    written_as_transaction, IDEMPOTENCY_KEY_META,
};
use crate::util::sha256_hex;
use crate::{journals, ReloadSender};

/// Whether `version` is a 64-character lowercase hexadecimal SHA-256 digest.
fn is_version_hex(version: &str) -> bool {
    version.len() == 64 && version.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// Extract and validate the required `id` (UUID) and `version` (64-char lowercase hex) fields.
fn parse_id_and_version(value: &Value) -> Result<(Uuid, String), HostError> {
    let object = value.as_object().ok_or_else(|| invalid("directives[0] is not a JSON object".to_owned()))?;
    let raw_id = object
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("directives[0].id is required and must be a transaction UUID string".to_owned()))?;
    let id = transaction_id(raw_id).map_err(|err| invalid(format!("directives[0].id: {err}")))?;
    let version = object
        .get("version")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("directives[0].version is required and must be a 64-character lowercase hex string".to_owned()))?;
    if !is_version_hex(version) {
        return Err(invalid(format!(
            "directives[0].version ({version:?}) must be a 64-character lowercase hex SHA-256 digest"
        )));
    }
    Ok((id, version.to_owned()))
}

/// Map a server-side transaction error to the plugin ABI's [`HostErrorKind`].
fn map_server_error(error: ServerError) -> HostError {
    match error {
        ServerError::PreconditionFailed(message) | ServerError::Conflict(message) => HostError::new(HostErrorKind::Conflict, message),
        ServerError::CoreError(ZhangError::FileChanged(file)) => HostError::new(
            HostErrorKind::Conflict,
            format!(
                "the file {file} changed since the ledger was loaded, so nothing was written. The transaction may be at \
                 another place in it now, under another id: re-query the ledger and try again"
            ),
        ),
        ServerError::InvalidInput(message) => HostError::new(HostErrorKind::Invalid, message),
        other @ (ServerError::NoSuchTransaction(_) | ServerError::PluginTransaction(_)) => HostError::new(HostErrorKind::Invalid, other.to_string()),
        other => HostError::new(HostErrorKind::Io, other.to_string()),
    }
}

/// Verify that `span` still has `version` and is not blocked by a recent tombstone, returning
/// plugin-appropriate conflict guidance (since plugins always require `version`, they cannot
/// bypass tombstones by omitting `If-Match`).
fn check_plugin_version(span: &TransactionInfoDomain, id: Uuid, version: &str, reload_sender: &ReloadSender) -> Result<(), HostError> {
    let current = journals::transaction_version(&span.span);
    let Some(current) = current.filter(|current| current == version) else {
        return Err(HostError::new(
            HostErrorKind::Conflict,
            format!(
                "the transaction {id} is not the version {version}: it changed since it was read, or another \
                 transaction took its place and its id, so nothing was written. Re-query the ledger and try again"
            ),
        ));
    };
    if reload_sender.tombstones().contains(id, &current) {
        return Err(HostError::new(
            HostErrorKind::Conflict,
            format!(
                "tombstone: a transaction with identical content at {id} was deleted or replaced lately, and another \
                 transaction written alike took its place and its id, so nothing was written. Retrying with the same \
                 id and version will not succeed; edit or delete that twin transaction in the web UI or ledger file directly"
            ),
        ));
    }
    Ok(())
}

/// Locate the target transaction and verify it is file-backed, written as a transaction (not a
/// `pad`/`balance` padding entry), and matches `version` without hitting a tombstone.
fn resolve_target(ledger: &Ledger, reload_sender: &ReloadSender, id: Uuid, version: &str) -> Result<(TransactionInfoDomain, String), HostError> {
    let span = ledger
        .transaction_span(&id)
        .ok_or_else(|| map_server_error(ServerError::NoSuchTransaction(id)))?;
    let file = editable_file(ledger, &span).map_err(map_server_error)?;
    written_as_transaction(ledger, &span).map_err(map_server_error)?;
    check_plugin_version(&span, id, version, reload_sender)?;
    Ok((span, file))
}

/// Normalize a `transaction_edit` JSON object into a [`CreateTransactionRequest`], filling any
/// omitted top-level optional fields from `original` while treating explicit JSON `null` as
/// clearing that field. Also records which postings omitted `metas`.
fn decode_edit_payload(value: &Value, original: Option<&Transaction>) -> Result<(CreateTransactionRequest, Vec<bool>), HostError> {
    let mut object: Map<String, Value> = value
        .as_object()
        .cloned()
        .ok_or_else(|| invalid("directives[0] is not a JSON object".to_owned()))?;
    object.remove("kind");
    object.remove("id");
    object.remove("version");

    if let Some(orig) = original {
        match object.get("payee") {
            None => {
                let payee = orig.payee.as_ref().map(|it| it.as_str()).unwrap_or_default();
                object.insert("payee".to_owned(), json!(payee));
            }
            Some(Value::Null) => {
                object.insert("payee".to_owned(), json!(""));
            }
            _ => {}
        }
        if !object.contains_key("narration") {
            let narration = orig.narration.as_ref().map(|it| json!(it.as_str())).unwrap_or(Value::Null);
            object.insert("narration".to_owned(), narration);
        }
        if !object.contains_key("flag") {
            let flag = orig.flag.as_ref().map(|it| json!(it.to_string())).unwrap_or(Value::Null);
            object.insert("flag".to_owned(), flag);
        }
        match object.get("tags") {
            None => {
                let tags: Vec<&str> = orig.tags.iter().map(String::as_str).collect();
                object.insert("tags".to_owned(), json!(tags));
            }
            Some(Value::Null) => {
                object.insert("tags".to_owned(), json!([]));
            }
            _ => {}
        }
        match object.get("links") {
            None => {
                let links: Vec<&str> = orig.links.iter().map(String::as_str).collect();
                object.insert("links".to_owned(), json!(links));
            }
            Some(Value::Null) => {
                object.insert("links".to_owned(), json!([]));
            }
            _ => {}
        }
        match object.get("metas") {
            None => {
                let metas: Vec<Value> = orig
                    .meta
                    .clone()
                    .pairs()
                    .into_iter()
                    .map(|(key, value)| json!({"key": key, "value": value}))
                    .collect();
                object.insert("metas".to_owned(), Value::Array(metas));
            }
            Some(Value::Null) => {
                object.insert("metas".to_owned(), json!([]));
            }
            _ => {}
        }
    }

    let omitted_posting_metas: Vec<bool> = object
        .get("postings")
        .and_then(Value::as_array)
        .map(|postings| {
            postings
                .iter()
                .map(|posting| posting.as_object().is_some_and(|map| !map.contains_key("metas")))
                .collect()
        })
        .unwrap_or_default();

    let payload: CreateTransactionRequest =
        serde_json::from_value(Value::Object(object)).map_err(|e| invalid(format!("directives[0] is not a valid transaction_edit payload: {e}")))?;
    Ok((payload, omitted_posting_metas))
}

/// Ensure an edit preserves any existing `idempotency-key` metadata exactly as written and neither
/// adds a new one nor modifies or strips an existing one.
fn check_edit_idempotency_key(payload: &CreateTransactionRequest, original: Option<&Transaction>) -> Result<(), HostError> {
    let original_keys: Vec<&str> = original
        .map(|txn| txn.meta.get_all(IDEMPOTENCY_KEY_META).iter().map(|it| it.as_str()).collect())
        .unwrap_or_default();
    let submitted_keys: Vec<&str> = payload
        .metas
        .iter()
        .filter(|meta| meta.key == IDEMPOTENCY_KEY_META)
        .map(|meta| meta.value.as_str())
        .collect();
    if submitted_keys != original_keys {
        return Err(invalid(format!(
            "directives[0]: the metadata {IDEMPOTENCY_KEY_META:?} cannot be added, modified, or removed on an edit; \
             preserve the transaction's existing key unchanged"
        )));
    }
    Ok(())
}

/// Plan a single `transaction_edit` directive: validate target, optimistic lock, fields, dry-run
/// in place against the ledger, and build the signed replacement operation.
pub(super) fn plan_edit(ledger: &Ledger, reload_sender: &ReloadSender, value: &Value) -> Result<Planned, HostError> {
    let (id, version) = parse_id_and_version(value)?;
    let (span, file) = resolve_target(ledger, reload_sender, id, &version)?;
    let original = original_transaction(ledger, &span);
    let (mut payload, omitted_posting_metas) = decode_edit_payload(value, original)?;
    if let Some(orig) = original {
        inherit_omitted_posting_metas(&mut payload, &omitted_posting_metas, ledger, orig);
    }
    check_edit_idempotency_key(&payload, original)?;

    let original_text = span.span.content.clone();
    let edit_drops_text = transaction_has_unexported_text(&original_text);
    let id_str = id.to_string();
    let make_entry = |text, field_errors, unbalanced, errors| WritePreviewEntry {
        index: 0,
        kind: WriteKind::TransactionEdit.name().to_owned(),
        file: file.clone(),
        text,
        field_errors,
        unbalanced,
        errors,
        already_open: None,
        id: Some(id_str.clone()),
        original_text: Some(original_text.clone()),
        edit_drops_text: Some(edit_drops_text),
    };

    let transaction = match transaction_from_request(payload, ledger, original) {
        Ok(transaction) => transaction,
        Err(errors) => {
            let (field_errors, problem) = field_errors(0, errors);
            return Ok(Planned {
                file: file.clone(),
                entries: vec![make_entry(None, field_errors, None, vec![])],
                action: PlannedAction::Append { directives: vec![] },
                signed_ops: vec![],
                problem,
            });
        }
    };

    let exported = time_in_its_place(Directive::Transaction(transaction.clone()), &original_text, ledger);
    let mut text_len = 0;
    let new_text = text_of(ledger, exported, &mut text_len)?;
    let check = ledger
        .check_transaction_with(transaction, Some(&span.span), &[])
        .map_err(|e| HostError::new(HostErrorKind::Io, format!("the ledger could not check the transaction: {e}")))?;
    let problem = check
        .errors
        .first()
        .map(|(kind, metas)| format!("directives[0]: the ledger would report {kind} ({})", metas_text(metas)));
    let errors = check
        .errors
        .into_iter()
        .map(|(error_type, metas)| serde_json::to_value(TransactionPreviewErrorEntity { error_type, metas }).expect("an error serializes"))
        .collect();
    let unbalanced = check.unbalanced.map(|amounts| serde_json::to_value(amounts).expect("amounts serialize"));
    let entry = make_entry(Some(new_text.clone()), vec![], unbalanced, errors);
    let signed_op = SignedOp::Replace {
        id,
        version: version.clone(),
        path: file.clone(),
        span_start: span.span_start,
        span_end: span.span_end,
        old_text: original_text.into_bytes(),
        new_text: new_text.as_bytes().to_vec(),
    };
    Ok(Planned {
        file: file.clone(),
        entries: vec![entry],
        action: PlannedAction::Replace(ReplacePlan {
            id,
            old_version: version,
            path: file,
            span,
            new_text,
        }),
        signed_ops: vec![signed_op],
        problem,
    })
}

/// Plan a single `transaction_delete` directive: validate target and optimistic lock, and build
/// the signed delete operation.
pub(super) fn plan_delete(ledger: &Ledger, reload_sender: &ReloadSender, value: &Value) -> Result<Planned, HostError> {
    let (id, version) = parse_id_and_version(value)?;
    let (span, file) = resolve_target(ledger, reload_sender, id, &version)?;
    let original_text = span.span.content.clone();
    let entry = WritePreviewEntry {
        index: 0,
        kind: WriteKind::TransactionDelete.name().to_owned(),
        file: file.clone(),
        text: None,
        field_errors: vec![],
        unbalanced: None,
        errors: vec![],
        already_open: None,
        id: Some(id.to_string()),
        original_text: Some(original_text.clone()),
        edit_drops_text: None,
    };
    let signed_op = SignedOp::Delete {
        id,
        version: version.clone(),
        path: file.clone(),
        span_start: span.span_start,
        span_end: span.span_end,
        old_text: original_text.into_bytes(),
    };
    Ok(Planned {
        file: file.clone(),
        entries: vec![entry],
        action: PlannedAction::Delete(DeletePlan {
            id,
            old_version: version,
            path: file,
            span,
        }),
        signed_ops: vec![signed_op],
        problem: None,
    })
}

impl ReplacePlan {
    /// Commit a verified in-place transaction replacement, checking that the file has not changed on
    /// disk, voiding prior preview tokens and requesting an asynchronous reload even if the file
    /// changed or saving failed (so non-local backends without file watchers refresh their
    /// snapshot), and updating tombstones on success while clearing `new_version` (preventing false
    /// conflicts on `A -> B -> A` round-trips).
    pub(super) fn commit(self, ledger: &Ledger, reload_sender: &ReloadSender) -> Result<Commit, HostError> {
        let written: Result<(), HostError> = (|| {
            let mut content = ledger
                .data_source
                .get_unchanged(self.path.clone(), std::slice::from_ref(&self.span.span))
                .map_err(|err| map_server_error(ServerError::from(err)))?;
            content
                .text
                .replace_by_span(&SpanInfo::simple(self.span.span_start, self.span.span_end), &self.new_text);
            ledger
                .data_source
                .save(ledger, self.path.clone(), &content.into_bytes())
                .map_err(|err| HostError::new(HostErrorKind::Io, format!("the ledger's file {} could not be written: {err}", self.path)))?;
            Ok(())
        })();

        // Always advance generation and request a reload, even when `get_unchanged` detected an
        // external change or `save` failed mid-flight, matching `Append` and REST `wrote()`.
        let generation = reload_sender.next_generation();
        reload_sender.mark_written();
        written?;

        let new_trimmed = self.new_text.trim_end_matches(['\n', '\r']);
        let new_version = sha256_hex(new_trimmed.as_bytes());
        if self.span.span.content != new_trimmed {
            let mut tombstones = reload_sender.tombstones();
            tombstones.add(self.id, self.old_version);
            // Plugin commits reload asynchronously (without REST's synchronous `answered()`), so remove
            // `new_version` immediately to avoid false tombstone conflicts if a later edit reverts A -> B -> A.
            tombstones.remove(self.id, &new_version);
        }
        Ok(Commit {
            committed: WriteCommitted {
                file: self.path.clone(),
                bytes: self.new_text.len(),
                entries: 1,
                generation,
                id: Some(self.id.to_string()),
                version: Some(new_version),
            },
            files: vec![self.path],
        })
    }
}

impl DeletePlan {
    /// Commit a verified in-place transaction deletion, checking that the file has not changed on
    /// disk, voiding prior preview tokens and requesting an asynchronous reload even on failure,
    /// and recording the deleted `(id, old_version)` tombstone on success.
    pub(super) fn commit(self, ledger: &Ledger, reload_sender: &ReloadSender) -> Result<Commit, HostError> {
        let written: Result<usize, HostError> = (|| {
            let mut content = ledger
                .data_source
                .get_unchanged(self.path.clone(), std::slice::from_ref(&self.span.span))
                .map_err(|err| map_server_error(ServerError::from(err)))?;
            let before_len = content.text.len();
            remove_directive_text(&mut content.text, self.span.span_start, self.span.span_end);
            let removed_bytes = before_len.saturating_sub(content.text.len());
            ledger
                .data_source
                .save(ledger, self.path.clone(), &content.into_bytes())
                .map_err(|err| HostError::new(HostErrorKind::Io, format!("the ledger's file {} could not be written: {err}", self.path)))?;
            Ok(removed_bytes)
        })();

        // Always advance generation and request a reload, even when `get_unchanged` detected an
        // external change or `save` failed mid-flight.
        let generation = reload_sender.next_generation();
        reload_sender.mark_written();
        let removed_bytes = written?;

        reload_sender.tombstones().add(self.id, self.old_version);
        Ok(Commit {
            committed: WriteCommitted {
                file: self.path.clone(),
                bytes: removed_bytes,
                entries: 1,
                generation,
                id: Some(self.id.to_string()),
                version: None,
            },
            files: vec![self.path],
        })
    }
}
