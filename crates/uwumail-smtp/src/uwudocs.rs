//! Filing mail into UwUDocs (docs/jmap-uwudocs.md).

pub use uwudocs_link::{IntakeHead, SendError};
use uwumail_store::{BlobHash, Store, UwuDocsLink};

const NAME_MAX_CHARS: usize = 120;

/// A file name for a whole mail: its subject, without what file systems refuse, and `.eml`.
pub fn mail_filename(subject: &str) -> String {
    let name: String = subject
        .chars()
        .map(|c| if c.is_control() || r#"/\:*?"<>|"#.contains(c) { '_' } else { c })
        .take(NAME_MAX_CHARS)
        .collect();
    let name = name.trim().trim_matches('.');
    format!("{}.eml", if name.is_empty() { "Mail" } else { name })
}

/// Sends one file over the connection and notes how it went (`part` is `mail` or the
/// attachment's part, `blob` the mail's message blob). The head gets the source as JMAP ids:
/// `uwumail:<emailId>` or `uwumail:<emailId>/<blobId>`.
#[allow(clippy::too_many_arguments)]
pub async fn file(
    store: &Store,
    account_id: i64,
    link: &UwuDocsLink,
    email_id: i64,
    blob: &BlobHash,
    part: &str,
    mut head: IntakeHead,
    bytes: &[u8],
) -> Result<(), SendError> {
    // Must match uwumail-jmap's ids::email / ids::part_blob.
    head.source = Some(match part {
        "mail" => format!("uwumail:e{email_id}"),
        part => format!("uwumail:e{email_id}/p{blob}_{part}"),
    });
    let keys = (uwudocs_link::key_from_hex(&link.server_key), uwudocs_link::key_from_hex(&link.intake_key));
    let result = match keys {
        (Some(server_key), Some(intake_key)) => {
            let link =
                uwudocs_link::Link { url: link.url.clone(), server_key, intake_key, token: link.token.clone().into() };
            uwudocs_link::send(&link, head, bytes).await
        }
        _ => Err(SendError::Protocol("gespeicherte Schlüssel ungültig")),
    };
    let noted = result.as_ref().map(|_| ()).map_err(ToString::to_string);
    if let Err(err) = store.note_uwudocs(account_id, email_id, part, noted).await {
        tracing::warn!(account = account_id, %err, "noting a filing in UwUDocs failed");
    }
    result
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
