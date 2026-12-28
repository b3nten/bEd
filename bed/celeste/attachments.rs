//! Images waiting to be sent with a prompt: prepared the same way the Celeste
//! CLI prepares them, from the clipboard or from dropped/picked files.
use celeste_core::{Attachment, Message, UserPart};
use std::path::Path;

/// One prepared attachment in the composer.
#[derive(Clone, PartialEq, Eq)]
pub struct PendingAttachment {
    pub attachment: Attachment,
}

impl PendingAttachment {
    pub fn label(&self) -> String {
        self.attachment
            .name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| "Image".to_owned())
    }

    pub fn media_type(&self) -> &str {
        &self.attachment.media_type
    }

    /// Prepare RGBA pixels from the clipboard (row-major, 8 bits per channel).
    pub fn from_rgba(name: &str, width: u32, height: u32, rgba: Vec<u8>) -> Result<Self, String> {
        celeste_media::image::from_rgba(name, width, height, rgba)
            .map(|attachment| Self { attachment })
            .map_err(|error| error.to_string())
    }

    /// Read and prepare an image file.
    pub fn from_path(path: &Path) -> Result<Self, String> {
        celeste_media::image::open(path)
            .map(|attachment| Self { attachment })
            .map_err(|error| error.to_string())
    }
}

/// Build the user message for `text` and `attachments`, or `None` when there
/// is nothing to send.
pub fn message(text: &str, attachments: &[PendingAttachment]) -> Option<Message> {
    let text = text.trim();
    let mut parts = Vec::new();
    if !text.is_empty() {
        parts.push(UserPart::Text {
            text: text.to_owned(),
        });
    }
    for attachment in attachments {
        parts.push(UserPart::Attachment(attachment.attachment.clone()));
    }
    if parts.is_empty() {
        return None;
    }
    let message = Message::user_parts(parts);
    message.is_user_input().then_some(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_carries_its_text_and_images() {
        let attachment = PendingAttachment {
            attachment: Attachment {
                name: Some("shot.png".into()),
                pages: None,
                media_type: "image/png".into(),
                data: vec![1, 2, 3],
            },
        };
        let built = message("  hello  ", std::slice::from_ref(&attachment)).unwrap();
        assert_eq!(built.text(), "hello");
        let Message::User { parts } = &built else {
            panic!("expected user message");
        };
        assert_eq!(
            parts
                .iter()
                .filter(|part| matches!(part, UserPart::Attachment(_)))
                .count(),
            1
        );
        assert!(message("   ", &[]).is_none());
        assert!(message("", &[attachment]).is_some());
    }
}
