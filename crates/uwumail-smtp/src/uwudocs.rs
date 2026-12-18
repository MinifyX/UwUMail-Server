//! Filing mail into UwUDocs (docs/jmap-uwudocs.md): by hand over JMAP, and the PDFs of receipts
//! by themselves when the person switched that on.

use std::time::Duration;

pub use uwudocs_link::{IntakeHead, SendError};
use uwumail_store::{BlobHash, Store, UwuDocsLink};

/// Waits before the tries of filing a receipt by itself.
const RETRIES: [Duration; 3] = [Duration::ZERO, Duration::from_secs(60), Duration::from_secs(600)];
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

/// A PDF next to the bill that is no receipt (terms, cancellation form, activity report), by its
/// name: the mail's PDFs cannot be read here. A name with a word that begins with bill or receipt always counts.
fn side_paper(name: &str) -> bool {
    let name = name.to_lowercase();
    const RECEIPT: &[&str] = &["rechnung", "invoice", "beleg", "quittung", "receipt", "gutschrift", "credit"];
    const SIDE: &[&str] = &[
        "agb",
        "geschäftsbedingungen",
        "bedingungen",
        "terms",
        "conditions",
        "widerruf",
        "withdrawal",
        "datenschutz",
        "privacy",
        "policy",
        "bericht",
        "report",
        "aktivität",
        "activity",
        "preisliste",
        "produktinformation",
        "newsletter",
    ];
    // At a word's start only: „Abrechnungsaktivitäten“ is no „Rechnung“.
    let receipt = name.split(|c: char| !c.is_alphanumeric()).any(|word| RECEIPT.iter().any(|w| word.starts_with(w)));
    !receipt && SIDE.iter().any(|w| name.contains(w))
}

/// Files a delivered receipt in the background when the account wants that: its PDFs, or the
/// whole mail when it has none. Never in the way of the delivery.
pub(crate) fn file_receipt(
    store: Store,
    account_id: i64,
    email_id: i64,
    received_at: i64,
    subject: String,
    message: Vec<u8>,
) {
    tokio::spawn(async move {
        if let Err(err) = file_receipt_now(&store, account_id, email_id, received_at, &subject, message).await {
            tracing::warn!(account = account_id, email = email_id, %err, "filing a receipt in UwUDocs failed");
        }
    });
}

/// What [`file_receipt`] does, waiting for it.
pub async fn file_receipt_now(
    store: &Store,
    account_id: i64,
    email_id: i64,
    received_at: i64,
    subject: &str,
    message: Vec<u8>,
) -> uwumail_store::Result<()> {
    let Some(link) = store.uwudocs_link(account_id).await? else { return Ok(()) };
    if !link.auto_receipts {
        return Ok(());
    }
    let Some(record) = store.emails_by_ids(account_id, vec![email_id]).await?.pop() else { return Ok(()) };
    let mut documents = store.receipt_documents_of_email(email_id).await?;
    documents.retain(|(_, name)| name.as_deref().is_none_or(|name| !side_paper(name)));
    let files = if documents.is_empty() {
        let head = IntakeHead {
            filename: mail_filename(subject),
            content_type: "message/rfc822".into(),
            created_at: received_at,
            source: None,
        };
        vec![("mail".to_owned(), head, message)]
    } else {
        tokio::task::spawn_blocking(move || {
            let Some(parsed) = uwumail_store::mime_limits::parse_message(&message) else { return Vec::new() };
            documents
                .into_iter()
                .filter_map(|(part, name)| {
                    let bytes = parsed.parts.get(usize::try_from(part).ok()?)?.contents().to_vec();
                    let filename = name.unwrap_or_else(|| "Beleg.pdf".into());
                    let head = IntakeHead {
                        filename,
                        content_type: "application/pdf".into(),
                        created_at: received_at,
                        source: None,
                    };
                    Some((part.to_string(), head, bytes))
                })
                .collect()
        })
        .await
        .map_err(|err| uwumail_store::StoreError::Internal(err.to_string()))?
    };
    for (part, head, bytes) in files {
        if store.uwudocs_sent(email_id, &part).await? {
            continue;
        }
        for wait in RETRIES {
            tokio::time::sleep(wait).await;
            match file(store, account_id, &link, email_id, &record.blob, &part, head.clone(), &bytes).await {
                Err(err) if err.is_temporary() => continue,
                _ => break,
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn side_papers_are_not_filed() {
        for name in [
            "AGB.pdf",
            "Widerrufsformular.pdf",
            "Bericht zu den Abrechnungsaktivitäten.pdf",
            "billing_activity_report.pdf",
            "Datenschutzhinweise.pdf",
        ] {
            assert!(side_paper(name), "{name}");
        }
        for name in ["Rechnung_4711.pdf", "Invoice-2026-12.pdf", "Beleg.pdf", "Rechnungsbericht.pdf", "scan.pdf"] {
            assert!(!side_paper(name), "{name}");
        }
    }

    #[test]
    fn mail_file_names() {
        assert_eq!(mail_filename("Ihre Rechnung RE-1/2"), "Ihre Rechnung RE-1_2.eml");
        assert_eq!(mail_filename("  ..  "), "Mail.eml");
        assert_eq!(mail_filename(&"x".repeat(500)).len(), NAME_MAX_CHARS + 4);
    }
}
