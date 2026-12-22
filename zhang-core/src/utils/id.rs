use std::str::FromStr;

use sha256::digest;
use uuid::Uuid;
use zhang_ast::SpanInfo;

const DEFAULT_PATH: &str = "default_path";

/// The version of the transaction whose directive is at `span`: the lowercase SHA-256 hex digest of
/// its source text as loaded from its file, used for optimistic locking on edits and deletes.
/// `None` for a transaction in no file of the ledger (such as one created by a plugin).
pub fn transaction_version(span: &SpanInfo) -> Option<String> {
    (span.filename.is_some() && !span.content.is_empty()).then(|| digest(span.content.as_bytes()))
}

pub trait FromSpan {
    fn from_span(span: &SpanInfo) -> Uuid;
    fn from_txn_posting(txn_id: &Uuid, idx: usize) -> Uuid;
    /// the `n`-th id derived from `id` for another directive at the same place, in a space of its own: it is no
    /// posting id ([`FromSpan::from_txn_posting`]) of a transaction with `id`
    fn derived(id: &Uuid, n: usize) -> Uuid;
    /// the id of the `n`-th error (counting from 0) of the kind `kind` reported at `span`, in a space of its own: it
    /// is no id of a directive
    fn of_error(span: &SpanInfo, kind: &str, n: usize) -> Uuid;
}

impl FromSpan for Uuid {
    fn from_span(span: &SpanInfo) -> Uuid {
        let file = span.filename.as_ref().and_then(|buf| buf.to_str()).unwrap_or(DEFAULT_PATH);
        let string = digest(format!("{}-{}", file, span.start));
        Uuid::from_str(&string[0..32]).expect("invalid uuid")
    }

    fn from_txn_posting(txn_id: &Uuid, idx: usize) -> Uuid {
        let string = digest(format!("{}-{}", txn_id, idx));
        Uuid::from_str(&string[0..32]).expect("invalid uuid")
    }

    fn derived(id: &Uuid, n: usize) -> Uuid {
        let string = digest(format!("{}#{}", id, n));
        Uuid::from_str(&string[0..32]).expect("invalid uuid")
    }

    fn of_error(span: &SpanInfo, kind: &str, n: usize) -> Uuid {
        let file = span.filename.as_ref().and_then(|buf| buf.to_str()).unwrap_or(DEFAULT_PATH);
        let string = digest(format!("error:{}-{}:{}#{}", file, span.start, kind, n));
        Uuid::from_str(&string[0..32]).expect("invalid uuid")
    }
}

#[cfg(test)]
mod test {
    use std::path::PathBuf;

    use uuid::Uuid;
    use zhang_ast::SpanInfo;

    use super::transaction_version;
    use crate::utils::id::FromSpan;

    #[test]
    fn should_compute_transaction_version_only_for_file_spans_with_content() {
        let empty_file = SpanInfo {
            start: 0,
            end: 5,
            content: "hello".to_owned(),
            filename: None,
            ..SpanInfo::default()
        };
        assert_eq!(transaction_version(&empty_file), None);

        let empty_content = SpanInfo {
            start: 0,
            end: 0,
            content: String::new(),
            filename: Some(PathBuf::from("main.zhang")),
            ..SpanInfo::default()
        };
        assert_eq!(transaction_version(&empty_content), None);

        let valid = SpanInfo {
            start: 0,
            end: 5,
            content: "hello".to_owned(),
            filename: Some(PathBuf::from("main.zhang")),
            ..SpanInfo::default()
        };
        let version = transaction_version(&valid).unwrap();
        assert_eq!(version, "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824");
    }

    #[test]
    fn should_generate_uuid_given_empty_file_name() {
        let empty_span = SpanInfo {
            start: 10,
            end: 0,
            content: "".to_string(),
            filename: None,
            ..SpanInfo::default()
        };
        assert_eq!(Uuid::from_span(&empty_span), Uuid::from_span(&empty_span))
    }

    #[test]
    fn should_generate_uuid_given_file_name() {
        let span = SpanInfo {
            start: 10,
            end: 0,
            content: "".to_string(),
            filename: Some(PathBuf::from("a.abc")),
            ..SpanInfo::default()
        };
        assert_eq!(Uuid::from_span(&span), Uuid::from_span(&span));

        assert_eq!(
            Uuid::from_span(&SpanInfo {
                start: 10,
                end: 0,
                content: "".to_string(),
                filename: Some(PathBuf::from("a.abc")),
                ..SpanInfo::default()
            }),
            Uuid::from_span(&SpanInfo {
                start: 10,
                end: 0,
                content: "".to_string(),
                filename: Some(PathBuf::from("a.abc")),
                ..SpanInfo::default()
            })
        );
    }

    #[test]
    fn should_generate_diff_uuid_given_diff_span() {
        assert_ne!(
            Uuid::from_span(&SpanInfo {
                start: 10,
                end: 0,
                content: "".to_string(),
                filename: Some(PathBuf::from("a.abc")),
                ..SpanInfo::default()
            }),
            Uuid::from_span(&SpanInfo {
                start: 10,
                end: 0,
                content: "".to_string(),
                filename: None,
                ..SpanInfo::default()
            })
        );
        assert_ne!(
            Uuid::from_span(&SpanInfo {
                start: 10,
                end: 0,
                content: "".to_string(),
                filename: Some(PathBuf::from("a.abc")),
                ..SpanInfo::default()
            }),
            Uuid::from_span(&SpanInfo {
                start: 10,
                end: 0,
                content: "".to_string(),
                filename: Some(PathBuf::from("a.ab")),
                ..SpanInfo::default()
            })
        );

        assert_ne!(
            Uuid::from_span(&SpanInfo {
                start: 9,
                end: 0,
                content: "".to_string(),
                filename: Some(PathBuf::from("a.abc")),
                ..SpanInfo::default()
            }),
            Uuid::from_span(&SpanInfo {
                start: 10,
                end: 0,
                content: "".to_string(),
                filename: Some(PathBuf::from("a.abc")),
                ..SpanInfo::default()
            })
        );

        assert_ne!(
            Uuid::from_span(&SpanInfo {
                start: 9,
                end: 0,
                content: "".to_string(),
                filename: None,
                ..SpanInfo::default()
            }),
            Uuid::from_span(&SpanInfo {
                start: 10,
                end: 0,
                content: "".to_string(),
                filename: None,
                ..SpanInfo::default()
            })
        );
    }
}
