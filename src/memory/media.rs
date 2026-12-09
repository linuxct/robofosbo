use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::telegram::{Error, Media, Message, SentMessage, Sticker, Telegram};

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum SavedContent {
    Text {
        text: String,
    },
    Attachment {
        media: MediaKind,
        file_id: String,
        caption: Option<String>,
    },
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum MediaKind {
    Sticker,
    Animation,
    Video,
    Photo,
    VideoNote,
    Audio,
    Voice,
    Document,
}

impl MediaKind {
    fn endpoint(self) -> (&'static str, &'static str) {
        match self {
            Self::Sticker => ("sendSticker", "sticker"),
            Self::Animation => ("sendAnimation", "animation"),
            Self::Video => ("sendVideo", "video"),
            Self::Photo => ("sendPhoto", "photo"),
            Self::VideoNote => ("sendVideoNote", "video_note"),
            Self::Audio => ("sendAudio", "audio"),
            Self::Voice => ("sendVoice", "voice"),
            Self::Document => ("sendDocument", "document"),
        }
    }
}

impl SavedContent {
    pub(super) fn text(text: &str) -> Option<Self> {
        (!text.trim().is_empty() && text.encode_utf16().count() <= 4096).then(|| Self::Text {
            text: text.to_owned(),
        })
    }

    pub(super) fn attachment(
        media: &Media,
        sticker: Option<&Sticker>,
        caption: Option<&str>,
    ) -> Option<Self> {
        // Telegram also sends a document for an animation. Prefer its native kind.
        let (kind, file_id) = if let Some(id) = sticker.and_then(|s| s.file_id.as_deref()) {
            (MediaKind::Sticker, id)
        } else {
            [
                (MediaKind::Animation, media.animation.as_ref()),
                (MediaKind::Video, media.video.as_ref()),
                (MediaKind::Photo, media.photo.last()),
                (MediaKind::VideoNote, media.video_note.as_ref()),
                (MediaKind::Audio, media.audio.as_ref()),
                (MediaKind::Voice, media.voice.as_ref()),
                (MediaKind::Document, media.document.as_ref()),
            ]
            .into_iter()
            .find_map(|(kind, file)| file.map(|file| (kind, file.file_id.as_str())))?
        };
        Some(Self::Attachment {
            media: kind,
            file_id: file_id.to_owned(),
            caption: caption.map(str::to_owned),
        })
    }

    pub(super) fn into_preview(self) -> String {
        match self {
            Self::Text { text }
            | Self::Attachment {
                caption: Some(text),
                ..
            } => text,
            Self::Attachment {
                media,
                caption: None,
                ..
            } => match media {
                MediaKind::Sticker => "Sticker",
                MediaKind::Animation => "GIF",
                MediaKind::Video => "Video",
                MediaKind::Photo => "Photo",
                MediaKind::VideoNote => "Video note",
                MediaKind::Audio => "Audio",
                MediaKind::Voice => "Voice message",
                MediaKind::Document => "Document",
            }
            .into(),
        }
    }

    pub(super) async fn replay(
        &self,
        telegram: &Telegram,
        m: &Message,
    ) -> Result<SentMessage, Error> {
        let mut body = m.payload(Some(m.message_id));
        let method = match self {
            Self::Text { text } => {
                body["text"] = json!(text);
                body["link_preview_options"] = json!({"is_disabled": true});
                "sendMessage"
            }
            Self::Attachment {
                media,
                file_id,
                caption,
            } => {
                let (method, field) = media.endpoint();
                body[field] = json!(file_id);
                if let Some(caption) = caption {
                    body["caption"] = json!(caption);
                }
                method
            }
        };
        telegram.send_result(method, &body).await
    }
}
