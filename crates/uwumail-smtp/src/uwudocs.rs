//! Filing mail into the connected service (docs/jmap-uwudocs.md).

pub use uwudocs_link::IntakeHead;
use uwudocs_link::SendError;
use uwumail_store::{BlobHash, FilingKind, Store, UwuDocsLink};

use crate::archive;
use crate::egress::AssistClient;

const NAME_MAX_CHARS: usize = 120;

/// Why a file did not get there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileError {
    /// The service has this very file already.
    AlreadyThere,
    /// A German sentence.
    Failed(String),
}

/// `name` without what file systems refuse.
pub(crate) fn safe_name(name: &str) -> String {
    name.chars().map(|c| if c.is_control() || r#"/\:*?"<>|"#.contains(c) { '_' } else { c }).collect()
}

/// A file name for a whole mail: its subject, without what file systems refuse, and `.eml`.
pub fn mail_filename(subject: &str) -> String {
    let name: String = safe_name(subject).chars().take(NAME_MAX_CHARS).collect();
    let name = name.trim().trim_matches('.');
    format!("{}.eml", if name.is_empty() { "Mail" } else { name })
}

/// Sends one file over the connection and notes how it went (`part` is `mail` or the
/// attachment's part, `blob` the mail's message blob). The head gets the source as JMAP ids:
/// `uwumail:<emailId>` or `uwumail:<emailId>/<blobId>`.
#[allow(clippy::too_many_arguments)]
pub async fn file(
    store: &Store,
    http: &AssistClient,
    account_id: i64,
    link: &UwuDocsLink,
    email_id: i64,
    blob: &BlobHash,
    part: &str,
    mut head: IntakeHead,
    bytes: &[u8],
) -> Result<(), FileError> {
    // Must match uwumail-jmap's ids::email / ids::part_blob.
    head.source = Some(match part {
        "mail" => format!("uwumail:e{email_id}"),
        part => format!("uwumail:e{email_id}/p{blob}_{part}"),
    });
    let result = if link.kind == FilingKind::UwuDocs {
        into_uwudocs(http, link, head, bytes).await.map_err(|err| FileError::Failed(err.to_string()))
    } else {
        archive::send(http, link, &head, bytes).await
    };
    let noted = match &result {
        Ok(()) | Err(FileError::AlreadyThere) => Ok(()),
        Err(FileError::Failed(text)) => Err(text.clone()),
    };
    if let Err(err) = store.note_uwudocs(account_id, link.kind, email_id, part, noted).await {
        tracing::warn!(account = account_id, %err, "noting a filing failed");
    }
    result
}

async fn into_uwudocs(
    http: &AssistClient,
    link: &UwuDocsLink,
    head: IntakeHead,
    bytes: &[u8],
) -> Result<(), SendError> {
    let keys = (uwudocs_link::key_from_hex(&link.server_key), uwudocs_link::key_from_hex(&link.intake_key));
    match keys {
        (Some(server_key), Some(intake_key)) => {
            let link =
                uwudocs_link::Link { url: link.url.clone(), server_key, intake_key, token: link.token.clone().into() };
            uwudocs_link::send(&link, head, bytes, |request| http.send(request)).await
        }
        _ => Err(SendError::Protocol("gespeicherte Schlüssel ungültig")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mail_file_names() {
        assert_eq!(mail_filename("Ihre Rechnung RE-1/2"), "Ihre Rechnung RE-1_2.eml");
        assert_eq!(mail_filename("  ..  "), "Mail.eml");
        assert_eq!(mail_filename(&"x".repeat(500)).len(), NAME_MAX_CHARS + 4);
    }
}
