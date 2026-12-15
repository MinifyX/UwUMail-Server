//! What travels inside UwUDocs' `POST /api/sealed`, in both directions: 4-byte big-endian length of
//! a JSON head, the head, then the body bytes. Copied from UwUDocs `crates/uwudocs-core/src/wire.rs`;
//! a change there has to be made here as well.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct RequestHead {
    pub method: String,
    pub path: String,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    /// Unix seconds when it was sealed.
    pub ts: i64,
}

#[derive(Serialize, Deserialize)]
pub struct ResponseHead {
    pub status: u16,
    pub headers: HashMap<String, String>,
}

/// Head of a file for the intake. Framed with the file and sealed to the owner's intake key, so
/// UwUDocs reads name and content only once the owner is logged in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntakeHead {
    pub filename: String,
    pub content_type: String,
    /// Unix seconds; for a mail when it arrived.
    pub created_at: i64,
    /// Where it comes from, e.g. `uwumail:<emailId>/<blobId>`. Left out when unset, so UwUDocs
    /// versions without the field read the head as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

pub fn frame(head: &[u8], body: &[u8]) -> Vec<u8> {
    let len = u32::try_from(head.len()).expect("head under 4 GiB");
    [&len.to_be_bytes()[..], head, body].concat()
}

pub fn unframe(data: &[u8]) -> Option<(&[u8], &[u8])> {
    let len = usize::try_from(u32::from_be_bytes(data.get(..4)?.try_into().ok()?)).ok()?;
    let head = data.get(4..4usize.checked_add(len)?)?;
    Some((head, &data[4 + len..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_roundtrip_and_short_input() {
        let f = frame(b"{}", b"body");
        assert_eq!(unframe(&f), Some((&b"{}"[..], &b"body"[..])));
        assert_eq!(unframe(&f[..5]), None);
        assert_eq!(unframe(&[0xff; 4]), None);
    }

    #[test]
    fn intake_head_without_source_stays_as_before() {
        let old = r#"{"filename":"a.pdf","content_type":"application/pdf","created_at":1}"#;
        let head: IntakeHead = serde_json::from_str(old).unwrap();
        assert_eq!(head.source, None);
        assert_eq!(serde_json::to_string(&head).unwrap(), old);
    }
}
