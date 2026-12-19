//! What the browser extension sends (`NativeMessagingServer::ReceiverThread::
//! handleMessage` in `singletons/NativeMessaging.cpp`).
//!
//! Every message is a JSON object with an `action`:
//!
//! - `select`: a Twitch tab was opened or focused. `name` is the channel,
//!   `attach` (or `attach_fullscreen`) asks for a split over the page's chat,
//!   `winId` names the browser window and `size` says where the chat is.
//! - `detach`: the browser window `winId` no longer shows a Twitch chat.
//! - `sync`: the Twitch channels open in the browser (`twitchChannels`).

use serde_json::Value;

/// Where the extension wants the split, as `AttachedWindow::GetArgs`.
/// The numbers are the page's CSS pixels; `-1` means "not sent".
#[derive(Debug, Clone, PartialEq)]
pub struct Geometry {
    /// The chat's left edge in the page (`size.x`), sent by extension
    /// versions 1.3 and later.
    pub x: f64,
    /// The page's `devicePixelRatio` (`size.pixelRatio`), from 1.4 on.
    pub pixel_ratio: f64,
    pub width: i32,
    pub height: i32,
    /// The stream is fullscreen (`attach_fullscreen`).
    pub fullscreen: bool,
}

impl Geometry {
    /// A width or height of 0 hides the split (the chat is collapsed).
    pub fn hidden(&self) -> bool {
        self.width == 0 || self.height == 0
    }
}

/// `handleSelect`.
#[derive(Debug, Clone, PartialEq)]
pub struct Select {
    /// The channel, lowercase as the extension sends it; may be empty.
    pub channel: String,
    /// Put a split over the page's chat.
    pub attach: bool,
    /// The browser window's id (`winId`).
    pub win_id: Option<String>,
    pub geometry: Geometry,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    Select(Select),
    /// `handleDetach`.
    Detach {
        win_id: String,
    },
    /// `handleSync`: the channels open in the browser.
    Sync {
        channels: Vec<String>,
    },
}

/// Reads one message, or `None` for one we don't handle (C++ logs and
/// ignores those: unknown actions, non-Twitch channels, a select without a
/// `winId` on Windows).
pub fn parse(bytes: &[u8]) -> Option<Message> {
    let root: Value = serde_json::from_slice(bytes).ok()?;
    let text = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).map(str::to_owned);
    match root.get("action").and_then(Value::as_str)? {
        "select" => {
            if root.get("type").and_then(Value::as_str) != Some("twitch") {
                tracing::debug!("browser extension: unknown channel type");
                return None;
            }
            let flag = |key: &str| root.get(key).and_then(Value::as_bool).unwrap_or(false);
            let size = root.get("size").cloned().unwrap_or(Value::Null);
            let number = |key: &str| size.get(key).and_then(Value::as_f64);
            let fullscreen = flag("attach_fullscreen");
            Some(Message::Select(Select {
                channel: text(&root, "name").unwrap_or_default(),
                attach: flag("attach") || fullscreen,
                win_id: text(&root, "winId"),
                geometry: Geometry {
                    x: number("x").unwrap_or(-1.0),
                    pixel_ratio: number("pixelRatio").unwrap_or(-1.0),
                    width: number("width").map_or(-1, |w| w as i32),
                    height: number("height").map_or(-1, |h| h as i32),
                    fullscreen,
                },
            }))
        }
        "detach" => Some(Message::Detach {
            win_id: text(&root, "winId")?,
        }),
        "sync" => Some(Message::Sync {
            channels: root
                .get("twitchChannels")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .filter(|c| !c.is_empty())
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
        }),
        other => {
            tracing::debug!("browser extension: unknown action {other}");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_with_size() {
        let msg = br#"{"action":"select","type":"twitch","name":"forsen","attach":true,
            "winId":"12","size":{"x":1200.5,"pixelRatio":1.25,"width":340,"height":700}}"#;
        let Some(Message::Select(select)) = parse(msg) else {
            panic!("not a select");
        };
        assert_eq!(select.channel, "forsen");
        assert!(select.attach);
        assert_eq!(select.win_id.as_deref(), Some("12"));
        assert_eq!(
            select.geometry,
            Geometry {
                x: 1200.5,
                pixel_ratio: 1.25,
                width: 340,
                height: 700,
                fullscreen: false,
            }
        );
        assert!(!select.geometry.hidden());
    }

    #[test]
    fn select_old_extension_and_fullscreen() {
        let msg = br#"{"action":"select","type":"twitch","name":"a","attach_fullscreen":true,"winId":"1"}"#;
        let Some(Message::Select(select)) = parse(msg) else {
            panic!("not a select");
        };
        assert!(select.attach);
        assert!(select.geometry.fullscreen);
        assert_eq!(select.geometry.x, -1.0);
        assert_eq!(select.geometry.width, -1);
    }

    #[test]
    fn collapsed_chat_hides() {
        let msg = br#"{"action":"select","type":"twitch","name":"a","attach":true,"winId":"1","size":{"width":0,"height":500}}"#;
        let Some(Message::Select(select)) = parse(msg) else {
            panic!("not a select");
        };
        assert!(select.geometry.hidden());
    }

    #[test]
    fn other_messages() {
        assert_eq!(
            parse(br#"{"action":"detach","winId":"7"}"#),
            Some(Message::Detach {
                win_id: "7".to_owned()
            })
        );
        assert_eq!(
            parse(br#"{"action":"sync","twitchChannels":["a","","b"]}"#),
            Some(Message::Sync {
                channels: vec!["a".to_owned(), "b".to_owned()]
            })
        );
        assert_eq!(parse(br#"{"action":"select","type":"youtube"}"#), None);
        assert_eq!(parse(br#"{"action":"detach"}"#), None);
        assert_eq!(parse(br#"{"action":"dance"}"#), None);
        assert_eq!(parse(b"not json"), None);
    }
}
